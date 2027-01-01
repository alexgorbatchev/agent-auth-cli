//! Dashboard state: provider cards, coalesced checks, logouts, and session tracking shared with the
//! CLI through the runtime directory.

use crate::{
    dashboard::{
        api::{ApiError, CheckInfo, CheckState, LogoutInfo, LogoutState, ProviderCard},
        runtime::AuthMode,
    },
    error::{AuthError, Result},
    protocol::{
        AuthMethodChoice, ProviderAuthState, ProviderStatusReport, SCHEMA_VERSION, SessionSnapshot,
        SessionState, WorkerRequest, WorkerResponse, now_rfc3339,
    },
    providers::{
        ProviderAdapter, ProviderContext, ProviderRegistry,
        gh::{GhProvider, IssueTrackerProvider},
    },
    sandbox::Sandbox,
    session::{
        client, store,
        worker::{self, StartSessionOptions},
    },
};
use axum::http::StatusCode;
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
    str::FromStr,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::{
    sync::{broadcast, watch},
    task::JoinSet,
};

const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
const LOGOUT_TIMEOUT: Duration = Duration::from_secs(15);
const LOGIN_TTL_SECS: u64 = 900;
const LOGIN_START_TIMEOUT_SECS: u64 = 20;
const SCAN_INTERVAL: Duration = Duration::from_secs(1);
const STATUS_POLL_INTERVAL: Duration = Duration::from_secs(1);
const JOB_DRAIN_TIMEOUT: Duration = Duration::from_secs(20);

/// Settings shared by every status check, sign-in, and sign-out the dashboard runs.
#[derive(Clone, Debug)]
pub struct DashboardSettings {
    pub auth: AuthMode,
    pub providers: Vec<String>,
    pub runtime_dir: PathBuf,
    pub worker_exe: PathBuf,
    pub provider_home: Option<PathBuf>,
    pub provider_bins: BTreeMap<String, PathBuf>,
    pub fold_home: Option<PathBuf>,
}

#[derive(Default)]
struct ProviderEntry {
    checking: bool,
    checked_at: Option<String>,
    report: Option<ProviderStatusReport>,
    check_generation: u64,
    /// Non-terminal sessions keyed by id, each with its worker's creation time.
    live: BTreeMap<String, (String, SessionSnapshot)>,
    last_terminal: Option<SessionSnapshot>,
    logout_running: bool,
    logout_error: Option<crate::protocol::ErrorDetail>,
}

impl ProviderEntry {
    fn finish_check(&mut self, report: Option<ProviderStatusReport>) {
        self.check_generation = self.check_generation.wrapping_add(1);
        self.checking = false;
        match report {
            Some(report) => {
                self.checked_at = Some(now_rfc3339());
                self.report = Some(report);
            }
            None => {
                self.checked_at = None;
                self.report = None;
            }
        }
    }

    fn displayed_session(&self) -> Option<SessionSnapshot> {
        self.live
            .values()
            .max_by(|a, b| a.0.cmp(&b.0))
            .map(|(_, snap)| snap.clone())
            .or_else(|| self.last_terminal.clone())
    }
}

#[derive(Default)]
struct Inner {
    providers: BTreeMap<String, ProviderEntry>,
    seen_sessions: HashSet<String>,
}

pub struct Dashboard {
    settings: DashboardSettings,
    registry: ProviderRegistry,
    sandbox: Arc<Sandbox>,
    started_at: String,
    inner: Mutex<Inner>,
    events: broadcast::Sender<ProviderCard>,
    login_locks: BTreeMap<String, tokio::sync::Mutex<()>>,
    jobs: Mutex<JoinSet<()>>,
    watchers: Mutex<JoinSet<()>>,
    shutdown: watch::Sender<bool>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Dashboard {
    pub fn new(settings: DashboardSettings) -> Result<Arc<Self>> {
        let registry = ProviderRegistry::selected(&settings.providers)?;
        store::ensure_runtime_dir(&settings.runtime_dir)?;
        let sandbox = Arc::new(Sandbox::new_for_exe(
            &settings.runtime_dir,
            "dashboard",
            &settings.worker_exe,
        )?);
        let mut inner = Inner::default();
        let mut login_locks = BTreeMap::new();
        for adapter in registry.all() {
            inner
                .providers
                .insert(adapter.id().to_owned(), ProviderEntry::default());
            login_locks.insert(adapter.id().to_owned(), tokio::sync::Mutex::new(()));
        }
        let (events, _) = broadcast::channel(256);
        let (shutdown, _) = watch::channel(false);
        Ok(Arc::new(Self {
            settings,
            registry,
            sandbox,
            started_at: now_rfc3339(),
            inner: Mutex::new(inner),
            events,
            login_locks,
            jobs: Mutex::new(JoinSet::new()),
            watchers: Mutex::new(JoinSet::new()),
            shutdown,
        }))
    }

    pub fn auth(&self) -> AuthMode {
        self.settings.auth
    }

    pub fn started_at(&self) -> &str {
        &self.started_at
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ProviderCard> {
        self.events.subscribe()
    }

    pub fn shutdown_signal(&self) -> watch::Receiver<bool> {
        self.shutdown.subscribe()
    }

    pub(super) fn provider_home(&self) -> Option<&Path> {
        self.settings.provider_home.as_deref()
    }

    fn home(&self) -> Option<&Path> {
        self.settings.fold_home.as_deref()
    }

    fn adapter(&self, id: &str) -> std::result::Result<Arc<dyn ProviderAdapter>, ApiError> {
        self.registry
            .get(id)
            .map_err(|err| ApiError::from_auth(&err, self.home()))
    }

    fn context(&self, adapter: &dyn ProviderAdapter) -> Result<ProviderContext> {
        self.registry.build_context(
            adapter,
            self.settings
                .provider_bins
                .get(adapter.id())
                .map(PathBuf::as_path),
            self.settings.provider_home.clone(),
            Arc::clone(&self.sandbox),
        )
    }

    fn build_card(&self, inner: &Inner, id: &str) -> ProviderCard {
        let descriptor = self
            .registry
            .get(id)
            .expect("cards exist only for registered providers")
            .descriptor(self.settings.provider_bins.get(id).map(PathBuf::as_path));
        let entry = inner
            .providers
            .get(id)
            .expect("every registered provider has an entry");
        let (checked_at, report) = if descriptor.available {
            (entry.checked_at.clone(), entry.report.clone())
        } else {
            (None, None)
        };
        let fleet_home = (id == "codex" && descriptor.available)
            .then(|| self.context(self.registry.get(id).ok()?.as_ref()).ok())
            .flatten()
            .and_then(|ctx| super::lease::home(&ctx));
        let sync_mode = super::sync::sync_mode(id);
        let sync_leased = sync_mode == super::sync::SyncMode::Lease
            && descriptor.available
            && if id == "gh" {
                super::sync::is_active_gh_lease(
                    self.settings.provider_home.as_deref(),
                    report.as_ref(),
                )
            } else {
                super::sync::is_lease_managed(id, self.settings.provider_home.as_deref())
            };
        ProviderCard {
            fleet_capable: fleet_home.is_some(),
            fleet_managed: fleet_home
                .as_deref()
                .and_then(super::lease::managed)
                .is_some()
                || sync_leased,
            sync_mode,
            schema_version: SCHEMA_VERSION,
            descriptor,
            check: CheckInfo {
                state: if entry.checking {
                    CheckState::Checking
                } else {
                    CheckState::Idle
                },
                checked_at,
                report,
            },
            session: entry.displayed_session(),
            logout: LogoutInfo {
                state: if entry.logout_running {
                    LogoutState::Running
                } else {
                    LogoutState::Idle
                },
                error: entry.logout_error.clone(),
            },
        }
    }

    pub fn card(&self, id: &str) -> ProviderCard {
        self.build_card(&lock(&self.inner), id)
    }

    pub fn cards(&self) -> Vec<ProviderCard> {
        self.build_cards(&lock(&self.inner))
    }

    pub(super) fn subscribe_with_snapshot(
        &self,
    ) -> (Vec<ProviderCard>, broadcast::Receiver<ProviderCard>) {
        let inner = lock(&self.inner);
        (self.build_cards(&inner), self.subscribe())
    }

    fn build_cards(&self, inner: &Inner) -> Vec<ProviderCard> {
        self.registry
            .all()
            .iter()
            .map(|a| self.build_card(inner, a.id()))
            .collect()
    }

    fn emit(&self, card: &ProviderCard) {
        let _ = self.events.send(card.clone());
    }

    /// Mutate one provider entry, then publish and return its card.
    fn update<F: FnOnce(&mut ProviderEntry) -> R, R>(&self, id: &str, f: F) -> (ProviderCard, R) {
        let mut inner = lock(&self.inner);
        let entry = inner
            .providers
            .get_mut(id)
            .expect("every registered provider has an entry");
        let result = f(entry);
        let card = self.build_card(&inner, id);
        self.emit(&card);
        (card, result)
    }

    pub(super) fn spawn_job<F>(&self, fut: F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        if *self.shutdown.borrow() {
            return;
        }
        let mut jobs = lock(&self.jobs);
        while jobs.try_join_next().is_some() {}
        jobs.spawn(fut);
    }

    fn spawn_watcher<F>(&self, fut: F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        if *self.shutdown.borrow() {
            return;
        }
        let mut watchers = lock(&self.watchers);
        while watchers.try_join_next().is_some() {}
        watchers.spawn(fut);
    }

    /// Start a status check, coalescing onto one already in flight.
    ///
    /// When the provider executable is unavailable, no probe is started and any stale check state
    /// from an earlier install is cleared instead of recording a `provider_not_found` error.
    pub fn check(self: &Arc<Self>, id: &str) -> std::result::Result<ProviderCard, ApiError> {
        let adapter = self.adapter(id)?;
        let id = adapter.id().to_owned();
        let mut inner = lock(&self.inner);
        if inner
            .providers
            .get(&id)
            .expect("every registered provider has an entry")
            .checking
        {
            return Ok(self.build_card(&inner, &id));
        }
        let card = self.build_card(&inner, &id);
        if !card.descriptor.available {
            let entry = inner
                .providers
                .get_mut(&id)
                .expect("every registered provider has an entry");
            let had_check = entry.checked_at.take().is_some();
            let had_report = entry.report.take().is_some();
            if !had_check && !had_report {
                return Ok(card);
            }
            self.emit(&card);
            return Ok(card);
        }
        let generation = {
            let entry = inner
                .providers
                .get_mut(&id)
                .expect("every registered provider has an entry");
            entry.checking = true;
            entry.check_generation = entry.check_generation.wrapping_add(1);
            entry.check_generation
        };
        let card = self.build_card(&inner, &id);
        self.emit(&card);
        drop(inner);

        let this = Arc::clone(self);
        self.spawn_job(async move {
            let report = this.run_status(adapter.as_ref()).await;
            let _guard = this.login_locks[adapter.id()].lock().await;
            // A GitHub worker holds the runtime lock through native startup and cleanup.
            if adapter.id() == "gh"
                && lock(&this.inner).providers[adapter.id()].check_generation == generation
                && let Ok(Some(_github)) = store::try_github_operation(&this.settings.runtime_dir)
            {
                this.settle_lease(adapter.as_ref(), report.as_ref()).await;
            }
            let mut inner = lock(&this.inner);
            let entry = inner
                .providers
                .get_mut(adapter.id())
                .expect("registered provider");
            if entry.check_generation == generation {
                entry.finish_check(report);
                this.emit(&this.build_card(&inner, adapter.id()));
            }
        });
        Ok(card)
    }

    pub fn check_all(self: &Arc<Self>) -> Vec<ProviderCard> {
        let ids: Vec<String> = self
            .registry
            .all()
            .iter()
            .map(|a| a.id().to_owned())
            .collect();
        ids.iter()
            .map(|id| self.check(id).expect("registered provider ids resolve"))
            .collect()
    }

    async fn run_status(&self, adapter: &dyn ProviderAdapter) -> Option<ProviderStatusReport> {
        let result = match self.context(adapter) {
            Ok(ctx) if adapter.id() == "gh" => {
                GhProvider::dashboard_status(&ctx, CHECK_TIMEOUT).await
            }
            Ok(ctx) => adapter.status(&ctx, CHECK_TIMEOUT).await,
            Err(err) => Err(err),
        };
        match result {
            Ok(report) => Some(report),
            Err(AuthError::ProviderNotFound { .. }) => None,
            Err(err) => Some(ProviderStatusReport {
                schema_version: SCHEMA_VERSION,
                provider: adapter.id().to_owned(),
                status: ProviderAuthState::Error,
                account: None,
                accounts: Vec::new(),
                error: Some(err.to_detail(self.home())),
            }),
        }
    }

    async fn settle_lease(
        &self,
        adapter: &dyn ProviderAdapter,
        report: Option<&ProviderStatusReport>,
    ) {
        if adapter.id() == "gh"
            && let Some(report) = report
            && let Ok(ctx) = self.context(adapter)
        {
            super::sync::settle_gh_lease(&ctx, report.status).await;
        }
    }

    pub(super) async fn accept_grant(
        self: &Arc<Self>,
        grant: super::lease::Grant,
        renew: bool,
    ) -> u16 {
        let Ok(adapter) = self.adapter("codex") else {
            return 403;
        };
        let _guard = self.login_locks["codex"].lock().await;
        if self.card("codex").logout.state == LogoutState::Running
            || self.active_session("codex").await.is_some()
        {
            return 423;
        }
        let Some(home) = self
            .context(adapter.as_ref())
            .ok()
            .and_then(|ctx| super::lease::home(&ctx))
        else {
            return 403;
        };
        if !renew
            && !self
                .run_status(adapter.as_ref())
                .await
                .is_some_and(|r| r.status == ProviderAuthState::Unauthenticated)
        {
            return 409;
        }
        match super::lease::install(&home, &grant, renew) {
            Ok(true) => {}
            Ok(false) => return 409,
            Err(_) => return 422,
        }
        let report = self.run_status(adapter.as_ref()).await;
        if report.as_ref().is_some_and(super::lease::verified)
            && super::lease::managed(&home).as_ref() == Some(&grant.group)
        {
            self.update("codex", |entry| entry.finish_check(report));
            200
        } else {
            if !renew {
                let _ = super::lease::rollback(&home, &grant.group);
            }
            let _ = self.check("codex");
            422
        }
    }

    pub(super) async fn export_credential(
        self: &Arc<Self>,
        provider: &str,
    ) -> (u16, serde_json::Value) {
        let Ok(adapter) = self.adapter(provider) else {
            return (
                404,
                serde_json::json!({ "error": "provider not enabled on source host" }),
            );
        };
        let _guard = self.login_locks[adapter.id()].lock().await;
        if self.card(adapter.id()).logout.state == LogoutState::Running
            || self.active_session(adapter.id()).await.is_some()
        {
            return (
                423,
                serde_json::json!({ "error": "provider has an active sign-in or sign-out" }),
            );
        }
        let Ok(ctx) = self.context(adapter.as_ref()) else {
            return (
                422,
                serde_json::json!({ "error": "provider CLI is not available on source host" }),
            );
        };
        match super::sync::export_credential(adapter.id(), &ctx).await {
            Ok(bundle) => (
                200,
                serde_json::to_value(&bundle).unwrap_or(serde_json::Value::Null),
            ),
            Err(err) => (422, serde_json::json!({ "error": err.to_string() })),
        }
    }

    pub(super) async fn import_credential(
        self: &Arc<Self>,
        bundle: super::sync::CredentialBundle,
        group: Option<String>,
        renew: bool,
    ) -> (u16, serde_json::Value) {
        let provider = bundle.provider.clone();
        let Ok(adapter) = self.adapter(&provider) else {
            return (
                404,
                serde_json::json!({ "error": "provider not enabled on target host" }),
            );
        };
        let _guard = self.login_locks[&provider].lock().await;
        if self.card(&provider).logout.state == LogoutState::Running
            || self.active_session(&provider).await.is_some()
        {
            return (
                423,
                serde_json::json!({ "error": "provider has an active sign-in or sign-out" }),
            );
        }
        let Ok(ctx) = self.context(adapter.as_ref()) else {
            return (
                422,
                serde_json::json!({ "error": "provider CLI is not available on target host" }),
            );
        };
        let _gh_operation = if provider == "gh" {
            match store::try_github_operation(&self.settings.runtime_dir) {
                Ok(Some(lock)) => Some(lock),
                Ok(None) => {
                    return (
                        423,
                        serde_json::json!({"error": "GitHub has another operation in progress"}),
                    );
                }
                Err(_) => {
                    return (
                        422,
                        serde_json::json!({"error": "cannot open the GitHub operation lock"}),
                    );
                }
            }
        } else {
            None
        };
        let result = super::sync::import_credential(&bundle, &ctx, group.as_deref(), renew).await;
        if provider == "gh" {
            // Even a failed import can have changed the native selection before returning.
            let report = self.run_status(adapter.as_ref()).await;
            if matches!(result, Ok(false))
                || result
                    .as_ref()
                    .is_err_and(|err| err.code() == super::sync::LEASE_DELIVERY_UNCONFIRMED)
            {
                self.settle_lease(adapter.as_ref(), report.as_ref()).await;
            }
            self.update(&provider, |entry| entry.finish_check(report));
            self.refresh_issue_tracker();
        }
        match result {
            Ok(true) => {}
            Ok(false) => {
                return (
                    409,
                    serde_json::json!({ "error": "lease replaced locally" }),
                );
            }
            Err(err) if err.code() == super::sync::LEASE_DELIVERY_UNCONFIRMED => {
                return (
                    503,
                    serde_json::json!({ "error": err.to_detail(self.home()) }),
                );
            }
            Err(
                ref err @ AuthError::GitHubLeaseExists {
                    ref host,
                    ref login,
                },
            ) => {
                return (
                    409,
                    serde_json::json!({
                        "error": err.to_detail(self.home()),
                        "lease_account": {"host": host, "login": login},
                    }),
                );
            }
            Err(AuthError::InvalidInput(message)) => {
                return (422, serde_json::json!({ "error": message }));
            }
            Err(err) => return (422, serde_json::json!({ "error": err.to_string() })),
        }
        // GitHub verifies the installed account before restoring the user's selection.
        if provider == "gh" {
            return (200, serde_json::Value::Null);
        }
        if matches!(provider.as_str(), "aws" | "airlift") {
            // These imports check the native credential before committing. Refresh the
            // card independently so the acknowledgment is not held by a second probe.
            let _ = self.check(&provider);
            return (200, serde_json::Value::Null);
        }
        let report = self.run_status(adapter.as_ref()).await;
        let ok = report
            .as_ref()
            .is_some_and(|report| report.status == ProviderAuthState::Authenticated);
        self.update(&provider, |entry| entry.finish_check(report));
        if ok {
            (200, serde_json::Value::Null)
        } else {
            (
                422,
                serde_json::json!({ "error": "imported credentials did not verify as authenticated" }),
            )
        }
    }

    /// Switch the provider's active native account and return a fresh status report.
    pub async fn switch_account(
        self: &Arc<Self>,
        id: &str,
        account: &str,
    ) -> std::result::Result<ProviderStatusReport, ApiError> {
        self.switch_account_with_check(id, account)
            .await
            .map(|result| result.report)
    }

    pub(super) async fn switch_account_with_check(
        self: &Arc<Self>,
        id: &str,
        account: &str,
    ) -> std::result::Result<super::api::CheckedSwitchReport, ApiError> {
        let adapter = self.adapter(id)?;
        if !adapter.supports_account_switch() {
            let err = adapter.unsupported("switch");
            return Err(ApiError::from_auth(&err, self.home()));
        }
        let id = adapter.id().to_owned();
        let _guard = self.login_locks[&id].lock().await;
        let ctx = self
            .context(adapter.as_ref())
            .map_err(|err| ApiError::from_auth(&err, self.home()))?;
        let _github = if id == "gh" {
            Some(
                store::try_github_operation(&self.settings.runtime_dir)
                    .map_err(|err| ApiError::from_auth(&err, self.home()))?
                    .ok_or_else(|| {
                        ApiError::new(
                            StatusCode::LOCKED,
                            "provider_busy",
                            "GitHub has another operation in progress",
                        )
                    })?,
            )
        } else {
            None
        };
        adapter
            .switch_account(&ctx, account, LOGOUT_TIMEOUT)
            .await
            .map_err(|err| ApiError::from_auth(&err, self.home()))?;
        if id == "gh" {
            self.refresh_issue_tracker();
        }
        let report = self.run_status(adapter.as_ref()).await.ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "provider_error",
                "Status check failed",
            )
        })?;
        if id == "gh" {
            self.settle_lease(adapter.as_ref(), Some(&report)).await;
        }
        let (card, ()) = self.update(&id, |entry| entry.finish_check(Some(report.clone())));
        Ok(super::api::CheckedSwitchReport {
            report,
            checked_at: card.check.checked_at,
        })
    }

    fn refresh_issue_tracker(self: &Arc<Self>) {
        if let Ok(adapter) = self.adapter("issue-tracker")
            && let Ok(ctx) = self.context(adapter.as_ref())
            && IssueTrackerProvider::follows_active_account(&ctx)
        {
            self.update("issue-tracker", |entry| entry.finish_check(None));
            let _ = self.check("issue-tracker");
        }
    }

    /// Start a provider logout; 409 `unsupported_operation` when the provider has none.
    pub async fn logout(
        self: &Arc<Self>,
        id: &str,
        account: Option<&str>,
    ) -> std::result::Result<ProviderCard, ApiError> {
        let adapter = self.adapter(id)?;
        if !adapter.supports_logout() {
            let err = adapter.unsupported("logout");
            return Err(ApiError::from_auth(&err, self.home()));
        }
        crate::providers::require_account_support(adapter.as_ref(), account)
            .map_err(|err| ApiError::from_auth(&err, self.home()))?;
        let id = adapter.id().to_owned();
        let _guard = self.login_locks[&id].lock().await;
        let (card, started) = self.update(&id, |entry| {
            if entry.logout_running {
                return false;
            }
            entry.logout_running = true;
            entry.logout_error = None;
            true
        });
        if started {
            let this = Arc::clone(self);
            let account = account.map(str::to_owned);
            self.spawn_job(async move {
                let result = match this.context(adapter.as_ref()) {
                    Ok(mut ctx) => {
                        ctx.account = account;
                        adapter.logout(&ctx, LOGOUT_TIMEOUT).await
                    }
                    Err(err) => Err(err),
                };
                let error = result.err().map(|err| err.to_detail(this.home()));
                this.update(adapter.id(), |entry| {
                    entry.logout_running = false;
                    entry.logout_error = error;
                });
                let _ = this.check(adapter.id());
            });
        }
        Ok(card)
    }

    /// Start a detached session worker unless the provider already has an active session.
    pub async fn login(
        self: &Arc<Self>,
        id: &str,
        method: &str,
        account: Option<&str>,
    ) -> std::result::Result<SessionSnapshot, ApiError> {
        let adapter = self.adapter(id)?;
        let choice = AuthMethodChoice::from_str(method)
            .map_err(|msg| ApiError::from_auth(&AuthError::InvalidInput(msg), self.home()))?;
        let method = adapter
            .resolve_method(choice)
            .map_err(|err| ApiError::from_auth(&err, self.home()))?;
        let id = adapter.id().to_owned();
        let _guard = self
            .login_locks
            .get(&id)
            .expect("every registered provider has a login lock")
            .lock()
            .await;

        if let Some(active) = self.active_session(&id).await {
            return Err(ApiError::session_active(active));
        }

        let opts = StartSessionOptions {
            worker_exe: self.settings.worker_exe.clone(),
            runtime_dir: self.settings.runtime_dir.clone(),
            provider: id.clone(),
            method,
            ttl_secs: LOGIN_TTL_SECS,
            start_timeout_secs: LOGIN_START_TIMEOUT_SECS,
            provider_bin: self.settings.provider_bins.get(&id).cloned(),
            home: self.settings.provider_home.clone(),
            claude_console: false,
            claude_sso: false,
            claude_email: None,
            account: account.map(str::to_owned),
        };
        let snapshot = worker::start_detached_session(&opts)
            .await
            .map_err(|err| ApiError::from_auth(&err, self.home()))?;
        self.track_session(snapshot.clone(), now_rfc3339());
        Ok(snapshot)
    }

    // CLI workers share this directory. A session ID alone must never grant hosted access.
    fn allowed_session(&self, id: &str) -> std::result::Result<store::SessionMeta, ApiError> {
        store::validate_session_id(id).map_err(|err| ApiError::from_auth(&err, self.home()))?;
        store::read_meta(&self.settings.runtime_dir, id)
            .filter(|meta| meta.session_id == id && self.registry.get(&meta.provider).is_ok())
            .ok_or_else(|| {
                ApiError::from_auth(&AuthError::SessionNotFound(id.to_owned()), self.home())
            })
    }

    /// Find a non-terminal session for `provider` started by any client.
    async fn active_session(self: &Arc<Self>, provider: &str) -> Option<SessionSnapshot> {
        let sessions = store::list_active_sessions_matching(&self.settings.runtime_dir, |id| {
            self.allowed_session(id)
                .is_ok_and(|m| m.provider == provider)
        })
        .await
        .unwrap_or_default();
        let active = sessions
            .into_iter()
            .filter(|s| s.provider == provider && !s.status.is_terminal())
            .max_by(|a, b| a.expires_at.cmp(&b.expires_at));
        if let Some(snapshot) = active {
            let created_at = store::read_meta(&self.settings.runtime_dir, &snapshot.session_id)
                .map_or_else(now_rfc3339, |m| m.created_at);
            self.track_session(snapshot.clone(), created_at);
            return Some(snapshot);
        }
        let inner = lock(&self.inner);
        inner.providers.get(provider).and_then(|entry| {
            entry
                .live
                .values()
                .map(|(_, snap)| snap.clone())
                .find(|snap| !snap.status.is_terminal())
        })
    }

    /// Deliver input to a session worker and return once the worker accepted or rejected it.
    pub async fn submit(
        self: &Arc<Self>,
        session_id: &str,
        input: String,
    ) -> std::result::Result<SessionSnapshot, ApiError> {
        self.allowed_session(session_id)?;
        let rt = &self.settings.runtime_dir;
        let request = WorkerRequest::Submit {
            input: Some(input),
            timeout_secs: 0,
        };
        let response = client::send_request_raw(rt, session_id, request, Duration::from_secs(30))
            .await
            .map_err(|err| ApiError::from_auth(&err, self.home()))?;
        let snapshot = match response {
            WorkerResponse::Snapshot(snapshot) => *snapshot,
            WorkerResponse::Error(detail) => {
                let mut snapshot = client::query_status(rt, session_id)
                    .await
                    .map_err(|err| ApiError::from_auth(&err, self.home()))?;
                snapshot.error = Some(detail);
                snapshot
            }
        };
        self.apply_snapshot(snapshot.clone(), None);
        Ok(snapshot)
    }

    pub async fn cancel(
        self: &Arc<Self>,
        session_id: &str,
    ) -> std::result::Result<SessionSnapshot, ApiError> {
        self.allowed_session(session_id)?;
        let snapshot = client::cancel_session(&self.settings.runtime_dir, session_id)
            .await
            .map_err(|err| ApiError::from_auth(&err, self.home()))?;
        self.apply_snapshot(snapshot.clone(), None);
        Ok(snapshot)
    }

    /// Clear a terminal snapshot from its provider card.
    pub fn dismiss(&self, session_id: &str) -> std::result::Result<(), ApiError> {
        let mut inner = lock(&self.inner);
        let mut found = None;
        for (id, entry) in inner.providers.iter_mut() {
            if let Some((_, snap)) = entry.live.get(session_id) {
                return Err(ApiError::session_active(snap.clone()));
            }
            if entry
                .last_terminal
                .as_ref()
                .is_some_and(|s| s.session_id == session_id)
            {
                entry.last_terminal = None;
                found = Some(id.clone());
                break;
            }
        }
        let Some(id) = found else {
            let err = AuthError::SessionNotFound(session_id.to_owned());
            return Err(ApiError::from_auth(&err, self.home()));
        };
        let card = self.build_card(&inner, &id);
        self.emit(&card);
        Ok(())
    }

    /// Record a snapshot from any client and start watching its worker once.
    fn track_session(self: &Arc<Self>, snapshot: SessionSnapshot, created_at: String) {
        let id = snapshot.session_id.clone();
        let provider = snapshot.provider.clone();
        self.apply_snapshot(snapshot, Some(created_at.clone()));
        self.watch_once(id, provider, created_at);
    }

    fn watch_once(self: &Arc<Self>, session_id: String, provider: String, created_at: String) {
        if !lock(&self.inner).seen_sessions.insert(session_id.clone()) {
            return;
        }
        let this = Arc::clone(self);
        self.spawn_watcher(async move {
            this.follow_session(&session_id, &provider, &created_at)
                .await;
        });
    }

    /// Stream state changes from a worker; poll its status when the stream ends early (for example
    /// with a worker that predates the watch request).
    async fn follow_session(self: &Arc<Self>, session_id: &str, provider: &str, created_at: &str) {
        let rt = self.settings.runtime_dir.clone();
        if let Ok(mut stream) = client::watch_session(&rt, session_id).await {
            while let Ok(Some(snapshot)) = stream.next().await {
                let done = snapshot.status.is_terminal();
                self.apply_snapshot(snapshot, Some(created_at.to_owned()));
                if done {
                    return;
                }
            }
        }
        loop {
            match client::query_status(&rt, session_id).await {
                Ok(snapshot) => {
                    let done = snapshot.status.is_terminal();
                    self.apply_snapshot(snapshot, Some(created_at.to_owned()));
                    if done {
                        return;
                    }
                }
                Err(_) => {
                    self.session_gone(provider, session_id);
                    return;
                }
            }
            tokio::time::sleep(STATUS_POLL_INTERVAL).await;
        }
    }

    /// Fold a snapshot into its provider card and refresh after a sign-in changes native state.
    fn apply_snapshot(self: &Arc<Self>, snapshot: SessionSnapshot, created_at: Option<String>) {
        let Ok(adapter) = self.registry.get(&snapshot.provider) else {
            return;
        };
        let terminal = snapshot.status.is_terminal();
        let authenticated = snapshot.status == SessionState::Authenticated;
        let targeted_github = adapter.id() == "gh" && snapshot.target_account.is_some();
        let (_, refresh) = self.update(adapter.id(), |entry| {
            if terminal {
                let first = entry
                    .last_terminal
                    .as_ref()
                    .is_none_or(|s| s.session_id != snapshot.session_id);
                entry.live.remove(&snapshot.session_id);
                entry.last_terminal = Some(snapshot);
                if first && targeted_github {
                    // A targeted GitHub sign-in can switch accounts before authorization and
                    // switch again during cleanup. A probe from that interval is stale.
                    entry.finish_check(None);
                }
                first && (authenticated || targeted_github)
            } else {
                let created = entry
                    .live
                    .get(&snapshot.session_id)
                    .map(|(c, _)| c.clone())
                    .or(created_at)
                    .unwrap_or_else(now_rfc3339);
                entry
                    .live
                    .insert(snapshot.session_id.clone(), (created, snapshot));
                false
            }
        });
        if refresh {
            let _ = self.check(adapter.id());
            if adapter.id() == "gh" {
                self.refresh_issue_tracker();
            }
        }
    }

    fn session_gone(&self, provider: &str, session_id: &str) {
        let Ok(adapter) = self.registry.get(provider) else {
            return;
        };
        self.update(adapter.id(), |entry| {
            entry.live.remove(session_id);
        });
    }

    /// Discover sessions started by other clients in the shared runtime directory.
    pub fn scan_runtime_dir(self: &Arc<Self>) {
        let Ok(entries) = fs::read_dir(&self.settings.runtime_dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(id) = name.to_str().and_then(|n| n.strip_suffix(".meta.json")) else {
                continue;
            };
            if lock(&self.inner).seen_sessions.contains(id) {
                continue;
            }
            if let Ok(meta) = self.allowed_session(id) {
                self.watch_once(meta.session_id, meta.provider, meta.created_at);
            }
        }
    }

    /// Run initial checks and session discovery until shutdown.
    pub fn start(self: &Arc<Self>) {
        self.check_all();
        if self.registry.all().is_empty() {
            return;
        }
        let this = Arc::clone(self);
        let mut shutdown = self.shutdown_signal();
        self.spawn_watcher(async move {
            loop {
                this.scan_runtime_dir();
                tokio::select! {
                    _ = tokio::time::sleep(SCAN_INTERVAL) => {}
                    _ = shutdown.wait_for(|stop| *stop) => return,
                }
            }
        });
    }

    /// Tell event streams and background loops to finish.
    pub fn signal_shutdown(&self) {
        self.shutdown.send_replace(true);
    }

    /// Stop background work: abort watchers and wait (bounded) for checks and logouts to finish.
    pub async fn stop(&self) {
        self.shutdown.send_replace(true);
        let mut watchers = std::mem::take(&mut *lock(&self.watchers));
        watchers.shutdown().await;
        let mut jobs = std::mem::take(&mut *lock(&self.jobs));
        let drained = tokio::time::timeout(JOB_DRAIN_TIMEOUT, async {
            while jobs.join_next().await.is_some() {}
        })
        .await;
        if drained.is_err() {
            jobs.shutdown().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn switch_account_updates_the_active_native_account() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::Builder::new()
            .prefix("aas-")
            .tempdir_in("/tmp")
            .unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let status = |active: &str| {
            serde_json::json!({"hosts":{"github.com":[
                {"active": active == "dana", "state":"success","login":"dana","scopes":"repo, project"},
                {"active": active == "dana-ops", "state":"success","login":"dana-ops","scopes":"repo, project"}
            ]}})
            .to_string()
        };
        fs::write(home.join("status"), status("dana")).unwrap();
        fs::write(home.join("switched"), status("dana-ops")).unwrap();
        let gh = tmp.path().join("gh");
        fs::write(
            &gh,
            "#!/bin/sh\ncase \"$1 $2\" in\n  'auth status') cat \"$HOME/status\" ;;\n  'auth switch') case \"$*\" in *'--user dana-ops'*) cp \"$HOME/switched\" \"$HOME/status\" ;; *) exit 1 ;; esac ;;\n  *) exit 1 ;;\nesac\n",
        )
        .unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
        let dashboard = Dashboard::new(DashboardSettings {
            auth: AuthMode::None,
            providers: vec!["gh".into(), "issue-tracker".into()],
            runtime_dir: tmp.path().join("rt"),
            worker_exe: PathBuf::from("/bin/true"),
            provider_home: Some(home),
            provider_bins: BTreeMap::from([
                ("gh".into(), gh.clone()),
                ("issue-tracker".into(), gh),
            ]),
            fold_home: None,
        })
        .unwrap();
        let mut events = dashboard.subscribe();
        let issue_tracker_login = |card: ProviderCard| card.check.report?.account?.login;
        let wait_for_tracker =
            |login: &'static str, mut events: broadcast::Receiver<ProviderCard>| async move {
                tokio::time::timeout(Duration::from_secs(3), async {
                    loop {
                        let card = events.recv().await.unwrap();
                        if card.descriptor.id == "issue-tracker"
                            && issue_tracker_login(card).as_deref() == Some(login)
                        {
                            break;
                        }
                    }
                })
                .await
                .unwrap();
                events
            };
        dashboard.check("issue-tracker").unwrap();
        events = wait_for_tracker("dana", events).await;
        let report = dashboard.switch_account("gh", "dana-ops").await.unwrap();
        assert_eq!(report.account.unwrap().login.as_deref(), Some("dana-ops"));
        assert_eq!(report.accounts.len(), 2);
        assert!(report.accounts[1].active);
        wait_for_tracker("dana-ops", events).await;
        let error = dashboard.switch_account("gh", "missing").await.unwrap_err();
        assert_eq!(error.body.error.code, "invalid_input");
        dashboard.stop().await;
    }

    #[tokio::test]
    async fn credential_export_refuses_an_unverifiable_account_probe() {
        use sha2::{Digest, Sha256};
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::Builder::new()
            .prefix("aas-")
            .tempdir_in("/tmp")
            .unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let amp = tmp.path().join("amp");
        fs::write(&amp, "#!/bin/sh\n[ \"$*\" = 'account list --json' ] || exit 1\n/bin/cat \"$HOME/accounts.json\"\n").unwrap();
        fs::set_permissions(&amp, fs::Permissions::from_mode(0o755)).unwrap();
        let dashboard = Dashboard::new(DashboardSettings {
            auth: AuthMode::None,
            providers: vec!["amp".into()],
            runtime_dir: tmp.path().join("rt"),
            worker_exe: PathBuf::from("/bin/true"),
            provider_home: Some(home.clone()),
            provider_bins: BTreeMap::from([("amp".into(), amp)]),
            fold_home: None,
        })
        .unwrap();
        let (status, body) = dashboard.export_credential("amp").await;
        assert_eq!(status, 422);
        assert!(
            body["error"]
                .as_str()
                .unwrap()
                .contains("exactly one verified account")
        );
        let data_dir = home.join(".local/share/amp");
        fs::create_dir_all(&data_dir).unwrap();
        let account_key = "account-key";
        fs::write(
            data_dir.join("secrets.json"),
            serde_json::to_vec(&serde_json::json!({
                "apiKey@https://ampcode.com/": account_key,
                "apiKey@https://other.example.test/": "other-key"
            }))
            .unwrap(),
        )
        .unwrap();
        let accounts = home.join("accounts.json");
        fs::write(
            &accounts,
            r#"{"accounts":[{"active":true,"email":"dana@example.com","userID":"user-1"},{"active":false}]}"#,
        )
        .unwrap();
        let (status, _) = dashboard.export_credential("amp").await;
        assert_eq!(status, 422);

        fs::write(
            &accounts,
            r#"{"accounts":[{"active":true,"email":"dana@example.com"}]}"#,
        )
        .unwrap();
        let (status, body) = dashboard.export_credential("amp").await;
        assert_eq!(status, 422);
        assert!(
            body["error"]
                .as_str()
                .unwrap()
                .contains("file-backed Amp API key")
        );

        let fingerprint: String = Sha256::digest(account_key.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let account_id = format!("credential:{fingerprint}");
        fs::write(
            &accounts,
            serde_json::to_vec(&serde_json::json!({
                "accounts": [{"active": true, "email": "dana@example.com", "userID": account_id}]
            }))
            .unwrap(),
        )
        .unwrap();
        let (status, body) = dashboard.export_credential("amp").await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(
            body["payload"],
            serde_json::json!({"secrets": {"apiKey@https://ampcode.com/": account_key}})
        );
        dashboard.update("amp", |entry| entry.logout_running = true);
        assert_eq!(dashboard.export_credential("amp").await.0, 423);
        dashboard.stop().await;

        let rejected = Dashboard::new(DashboardSettings {
            auth: AuthMode::None,
            providers: vec!["android-fleet".into()],
            runtime_dir: tmp.path().join("rt2"),
            worker_exe: PathBuf::from("/bin/true"),
            provider_home: Some(tmp.path().join("home")),
            provider_bins: BTreeMap::new(),
            fold_home: None,
        })
        .unwrap();
        let error = rejected
            .logout("android-fleet", Some("work"))
            .await
            .unwrap_err();
        assert_eq!(error.body.error.code, "invalid_input");
        rejected.stop().await;
    }

    #[tokio::test]
    async fn stale_check_does_not_overwrite_a_published_switch() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::Builder::new()
            .prefix("aas-")
            .tempdir_in("/tmp")
            .unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let status = |active: &str| {
            serde_json::json!({"hosts":{"github.com":[
                {"active": active == "dana", "state":"success","login":"dana"},
                {"active": active == "alt", "state":"success","login":"alt"}
            ]}})
            .to_string()
        };
        fs::write(home.join("status"), status("dana")).unwrap();
        fs::write(home.join("status-alt"), status("alt")).unwrap();
        fs::write(home.join("delay"), "first").unwrap();
        let gh = tmp.path().join("gh");
        fs::write(
            &gh,
            r#"#!/bin/sh
case "$1 $2" in
  'auth status')
    old=$(/bin/cat "$HOME/status")
    gate=$(/bin/cat "$HOME/delay" 2>/dev/null)
    if [ -n "$gate" ] && /bin/mkdir "$HOME/$gate-started" 2>/dev/null; then
      while [ ! -f "$HOME/$gate-release" ]; do /bin/sleep 0.02; done
    fi
    printf '%s' "$old" ;;
  'auth switch') case "$*" in *'--user alt'*) /bin/cp "$HOME/status-alt" "$HOME/status" ;; *) exit 1 ;; esac ;;
  *) exit 1 ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
        let dashboard = Dashboard::new(DashboardSettings {
            auth: AuthMode::None,
            providers: vec!["gh".into()],
            runtime_dir: tmp.path().join("rt"),
            worker_exe: PathBuf::from("/bin/true"),
            provider_home: Some(home.clone()),
            provider_bins: BTreeMap::from([("gh".into(), gh)]),
            fold_home: None,
        })
        .unwrap();
        let wait_started = |phase: &'static str| {
            let path = home.join(format!("{phase}-started"));
            async move {
                tokio::time::timeout(Duration::from_secs(3), async {
                    while !path.exists() {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .unwrap();
            }
        };
        dashboard.check("gh").unwrap();
        wait_started("first").await;
        let switched = dashboard.switch_account("gh", "alt").await.unwrap();
        assert_eq!(switched.account.unwrap().login.as_deref(), Some("alt"));
        fs::write(home.join("delay"), "second").unwrap();
        dashboard.check("gh").unwrap();
        wait_started("second").await;
        fs::write(home.join("first-release"), "").unwrap();
        let wait_finished = || async {
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    if let Some(result) = lock(&dashboard.jobs).try_join_next() {
                        result.unwrap();
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
        };
        wait_finished().await;
        let card = dashboard.check("gh").unwrap();
        assert_eq!(card.check.state, CheckState::Checking);
        let report = card.check.report.unwrap();
        assert_eq!(report.account.unwrap().login.as_deref(), Some("alt"));
        assert!(report.accounts.iter().any(|a| a.id == "alt" && a.active));
        fs::write(home.join("second-release"), "").unwrap();
        wait_finished().await;
        assert_eq!(dashboard.card("gh").check.state, CheckState::Idle);
        dashboard.stop().await;
    }

    #[tokio::test]
    async fn run_status_returns_none_when_binary_is_missing_and_clears_entry() {
        let tmp = tempfile::Builder::new()
            .prefix("aas-")
            .tempdir_in("/tmp")
            .unwrap();
        let dashboard = Dashboard::new(DashboardSettings {
            auth: AuthMode::None,
            providers: vec!["codex".into()],
            runtime_dir: tmp.path().join("rt"),
            worker_exe: PathBuf::from("/bin/true"),
            provider_home: Some(tmp.path().join("home")),
            provider_bins: BTreeMap::from([("codex".into(), tmp.path().join("missing-codex"))]),
            fold_home: None,
        })
        .unwrap();
        let codex = dashboard.registry.get("codex").unwrap();
        let report = dashboard.run_status(codex.as_ref()).await;
        assert_eq!(report, None);

        let mut entry = ProviderEntry {
            checking: true,
            checked_at: Some("2026-01-01T00:00:00Z".into()),
            report: Some(ProviderStatusReport {
                schema_version: SCHEMA_VERSION,
                provider: "codex".into(),
                status: ProviderAuthState::Unauthenticated,
                account: None,
                accounts: Vec::new(),
                error: None,
            }),
            ..ProviderEntry::default()
        };
        entry.finish_check(report);
        assert!(!entry.checking);
        assert!(entry.checked_at.is_none());
        assert!(entry.report.is_none());
        dashboard.stop().await;
    }
}

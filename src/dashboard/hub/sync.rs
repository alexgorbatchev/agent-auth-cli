//! Hub-coordinated credential sync and owner-backed short-lived leasing.
//!
//! Portable providers (`airlift`, `amp`, `android-fleet`, `docker`, `fly`, `npm`) are exported from a signed-in
//! source host and imported on selected target hosts in memory over the enrolled WebSocket.
//! Rotating providers (`aws`, `claude`, `gh`, `vercel`) persist only lease group membership (never secrets) so the
//! hub can request fresh short-lived access bundles from the source host before expiry and push
//! renewals to leased targets.
use super::{Hub, HubMessage, HubState, lock, log_action};
use crate::{
    dashboard::{
        api::{ApiError, MachineState, MachineView},
        sync::{
            CredentialBundle, GH_LEASE_EXISTS, LEASE_CONFIRMATION_MESSAGE,
            LEASE_DELIVERY_UNCONFIRMED, SyncMode, sync_mode,
        },
        tokens::save,
    },
    error::Result,
    protocol::{ProviderAuthState, SCHEMA_VERSION},
    providers::gh::{valid_host, valid_login},
    session::store,
};
use axum::{
    Json,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    future::Future,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::task::JoinSet;

#[derive(Clone, Debug, Deserialize, Serialize)]
struct LeaseGroup {
    id: String,
    provider: String,
    source: String,
    source_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    aws_principal: Option<String>,
    members: BTreeMap<String, String>,
}

impl LeaseGroup {
    fn accepts_renewal(&self, bundle: &CredentialBundle) -> bool {
        bundle.provider == self.provider
            && bundle.mode == SyncMode::Lease
            && (self.provider != "aws"
                || self.aws_principal.as_deref().is_some_and(|principal| {
                    bundle.payload["principal"].as_str() == Some(principal)
                }))
    }
}

pub(super) struct SyncBroker {
    root: PathBuf,
    tasks: Mutex<JoinSet<()>>,
}

impl SyncBroker {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            tasks: Mutex::default(),
        }
    }

    fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        let mut tasks = lock(&self.tasks);
        while tasks.try_join_next().is_some() {}
        tasks.spawn(task);
    }

    pub fn resume(&self, hub: &Arc<Hub>) -> Result<()> {
        if !self.root.exists() {
            return Ok(());
        }
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Ok(data) = fs::read(&path) else {
                continue;
            };
            let Ok(group) = serde_json::from_slice::<LeaseGroup>(&data) else {
                continue;
            };
            if sync_mode(&group.provider) != SyncMode::Lease || group.members.is_empty() {
                let _ = fs::remove_file(&path);
                continue;
            }
            self.spawn(maintain_lease(
                hub.clone(),
                self.root.clone(),
                group.clone(),
                Delivery::new(&group.provider, None),
            ));
        }
        Ok(())
    }

    pub async fn drain(&self) {
        let mut tasks = std::mem::take(&mut *lock(&self.tasks));
        while tasks.join_next().await.is_some() {}
    }
}

#[derive(Deserialize)]
struct SyncRequest {
    provider: String,
    source: String,
    source_account: Option<GitHubSourceAccount>,
    targets: Vec<String>,
}

#[derive(Deserialize)]
struct GitHubSourceAccount {
    login: String,
    host: String,
}

impl GitHubSourceAccount {
    fn matches(&self, login: &str, host: &str) -> bool {
        login.eq_ignore_ascii_case(&self.login) && host.eq_ignore_ascii_case(&self.host)
    }
}

fn github_recovery_command(body: &Value) -> Option<String> {
    if body["error"]["code"] != GH_LEASE_EXISTS {
        return None;
    }
    let account: GitHubSourceAccount =
        serde_json::from_value(body["lease_account"].clone()).ok()?;
    if !valid_host(&account.host) || !valid_login(&account.login) {
        return None;
    }
    Some(format!(
        "GH_HOST={} agent-auth provider login gh --account={}",
        account.host, account.login
    ))
}

fn source_account_changed() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "source_account_changed",
        "GitHub source account changed or could not be verified. Recheck the source sign-in before retrying.",
    )
}

#[derive(Serialize)]
pub(super) struct TargetResult {
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    confirmation_pending: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    recovery_command: Option<String>,
}

#[derive(Serialize)]
pub(super) struct SyncResponse {
    schema_version: u32,
    provider: String,
    mode: SyncMode,
    source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    group: Option<String>,
    results: BTreeMap<String, TargetResult>,
}

fn error_message(body: &Value, status: u16) -> String {
    body.get("error")
        .and_then(|e| {
            e.as_str()
                .or_else(|| e.get("message").and_then(Value::as_str))
        })
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("target returned status {status}"))
}

fn renewal_lead_secs(provider: &str) -> i64 {
    match provider {
        "aws" => 180,
        // The source renews Claude and GitHub logins this close to expiry, not before. GitHub
        // ends the old token at once, so ask as soon as the source would renew it.
        "claude" => 295,
        "gh" => 595,
        // The Vercel CLI renews a token only once it has expired.
        "vercel" => -5,
        _ => 300,
    }
}

fn group_path(root: &Path, id: &str) -> PathBuf {
    root.join(format!("{id}.json"))
}

pub(super) async fn sync_credentials(
    State(state): State<HubState>,
    headers: HeaderMap,
    body: Bytes,
) -> std::result::Result<Json<SyncResponse>, ApiError> {
    let req: SyncRequest = super::http::parse_body(&body)?;
    let mode = sync_mode(&req.provider);
    if mode == SyncMode::None {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "unsupported_sync",
            format!("{} does not support credential sync", req.provider),
        ));
    }

    let targets: BTreeSet<String> = req
        .targets
        .into_iter()
        .filter(|t| t != &req.source)
        .collect();
    if targets.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_targets",
            "select at least one target machine different from the source",
        ));
    }

    let views = state.hub.views();
    let Some(source_view) = views.iter().find(|v| v.name == req.source) else {
        return Err(ApiError::machine_not_found(&req.source));
    };
    if source_view.state != MachineState::Online {
        return Err(ApiError::machine_offline(&req.source));
    }
    let Some(source_card) = source_view
        .providers
        .iter()
        .find(|c| c.descriptor.id == req.provider)
    else {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "provider_not_found",
            format!("{} is not enabled on {}", req.provider, req.source),
        ));
    };
    if source_card
        .check
        .report
        .as_ref()
        .is_none_or(|r| r.status != ProviderAuthState::Authenticated)
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "source_unauthenticated",
            format!("{} is not signed in to {}", req.source, req.provider),
        ));
    }
    if mode == SyncMode::Lease && source_card.fleet_managed {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "source_is_leased",
            format!(
                "{} holds a leased {} credential; sync from a machine signed in directly",
                req.source, req.provider
            ),
        ));
    }
    let expected_account = if req.provider == "gh" {
        let account = source_card
            .check
            .report
            .as_ref()
            .and_then(|report| report.account.as_ref())
            .ok_or_else(source_account_changed)?;
        let (Some(login), Some(host)) = (&account.login, &account.host) else {
            return Err(source_account_changed());
        };
        if req
            .source_account
            .as_ref()
            .is_some_and(|expected| !expected.matches(login, host))
        {
            return Err(source_account_changed());
        }
        Some(GitHubSourceAccount {
            login: login.clone(),
            host: host.clone(),
        })
    } else {
        None
    };

    for target in &targets {
        if !views.iter().any(|v| v.name == *target) {
            return Err(ApiError::machine_not_found(target));
        }
    }

    log_action(
        &state,
        &headers,
        &req.source,
        &format!("fleet/sync/{}", req.provider),
    );

    let (status, export_body) = state
        .hub
        .send(&req.source, |id| HubMessage::ExportCredential {
            id,
            provider: req.provider.clone(),
        })
        .await?;
    if status != 200 {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "export_failed",
            error_message(&export_body, status),
        ));
    }
    let Ok(bundle) = serde_json::from_value::<CredentialBundle>(export_body) else {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "invalid_bundle",
            "source host returned an invalid credential bundle",
        ));
    };
    if bundle.provider != req.provider || bundle.mode != mode {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "invalid_bundle",
            "source host returned a bundle for a different provider or sync mode",
        ));
    }
    if let Some(expected) = expected_account {
        let (Some(login), Some(host)) = (
            bundle.payload["login"].as_str(),
            bundle.payload["host"].as_str(),
        ) else {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "source_account_unverified",
                "The source machine did not report the leased GitHub account. Update agent-auth on the source machine and try again.",
            ));
        };
        if !expected.matches(login, host) {
            return Err(source_account_changed());
        }
    }

    let lease = if mode == SyncMode::Lease {
        let aws_principal = if req.provider == "aws" {
            let Some(principal) = bundle.payload["principal"]
                .as_str()
                .filter(|p| !p.is_empty())
            else {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "source_account_unverified",
                    "The AWS source did not report the lease principal. Update agent-auth on the source machine and try again.",
                ));
            };
            Some(principal.to_owned())
        } else {
            None
        };
        let id = store::generate_session_id().map_err(|_| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "lease_id_failed",
                "failed to allocate lease group id",
            )
        })?;
        let source_hash = state
            .hub
            .machines
            .iter()
            .find(|machine| machine.name == req.source)
            .map(|machine| machine.token_sha256.clone())
            .ok_or_else(|| ApiError::machine_not_found(&req.source))?;
        let members = state
            .hub
            .machines
            .iter()
            .filter(|machine| {
                targets.contains(&machine.name)
                    && views
                        .iter()
                        .any(|view| view.name == machine.name && view.state == MachineState::Online)
            })
            .map(|machine| (machine.name.clone(), machine.token_sha256.clone()))
            .collect();
        let group = LeaseGroup {
            id,
            provider: req.provider.clone(),
            source: req.source.clone(),
            source_hash,
            aws_principal,
            members,
        };
        if !group.members.is_empty() {
            // Reserve the group before targets can install its credential. On restart,
            // the renewal handshake discards candidates without the group's marker.
            store::ensure_runtime_dir(&state.sync.root)
                .and_then(|()| save(&group_path(&state.sync.root, &group.id), &group))
                .map_err(|_| {
                    ApiError::new(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "lease_save_failed",
                        "could not save the lease group before delivery",
                    )
                })?;
            Some(group)
        } else {
            None
        }
    } else {
        None
    };

    let (result, response) = tokio::sync::oneshot::channel();
    let broker = state.sync.clone();
    broker.spawn(async move {
        let report = deliver_initial(state, req.source, views, targets, bundle, lease).await;
        let _ = result.send(report);
    });
    response.await.map(Json).map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "delivery_interrupted",
            "initial credential delivery was interrupted",
        )
    })
}

async fn deliver_initial(
    state: HubState,
    source: String,
    views: Vec<MachineView>,
    targets: BTreeSet<String>,
    bundle: CredentialBundle,
    mut lease: Option<LeaseGroup>,
) -> SyncResponse {
    let mut results = BTreeMap::new();
    let mut jobs = JoinSet::new();
    for target in targets {
        let Some(view) = views.iter().find(|v| v.name == target) else {
            continue;
        };
        if view.state != MachineState::Online {
            results.insert(
                target,
                TargetResult {
                    status: "failed",
                    error: Some("machine is offline".into()),
                    confirmation_pending: false,
                    recovery_command: None,
                },
            );
            continue;
        }
        let hub = state.hub.clone();
        let bundle = bundle.clone();
        let group = lease.as_ref().map(|lease| lease.id.clone());
        jobs.spawn(async move {
            let outcome = hub
                .send(&target, |id| HubMessage::ImportCredential {
                    id,
                    bundle,
                    group,
                    renew: false,
                })
                .await;
            (target, outcome)
        });
    }

    let mut delivery = Delivery::new(&bundle.provider, Some(&bundle));
    while let Some(joined) = jobs.join_next().await {
        let Ok((target, outcome)) = joined else {
            continue;
        };
        // A lost acknowledgement or a failed post-write check can hide a successful native write.
        // Renewal can reconcile it by checking the target's own marker for this group.
        let confirmation_pending = bundle.provider == "gh"
            && (outcome.is_err()
                || matches!(&outcome, Ok((503, body))
                    if body["error"]["code"] == LEASE_DELIVERY_UNCONFIRMED));
        let result = match outcome {
            Ok((200, _)) => TargetResult {
                status: "synced",
                error: None,
                confirmation_pending: false,
                recovery_command: None,
            },
            _ if confirmation_pending => {
                delivery.waiting.insert(target.clone(), (0, 0));
                TargetResult {
                    status: "failed",
                    error: Some(LEASE_CONFIRMATION_MESSAGE.into()),
                    confirmation_pending: true,
                    recovery_command: None,
                }
            }
            Ok((code, body)) => {
                if let Some(group) = lease.as_mut() {
                    group.members.remove(&target);
                }
                TargetResult {
                    status: "failed",
                    error: Some(error_message(&body, code)),
                    confirmation_pending: false,
                    recovery_command: (bundle.provider == "gh" && code == 409)
                        .then(|| github_recovery_command(&body))
                        .flatten(),
                }
            }
            Err(err) => {
                if let Some(group) = lease.as_mut() {
                    group.members.remove(&target);
                }
                TargetResult {
                    status: "failed",
                    error: Some(err.body.error.message),
                    confirmation_pending: false,
                    recovery_command: None,
                }
            }
        };
        results.insert(target, result);
    }

    let active_group = lease.and_then(|group| {
        let path = group_path(&state.sync.root, &group.id);
        if group.members.is_empty() {
            let _ = fs::remove_file(&path);
            return None;
        }
        let id = group.id.clone();
        // The reservation already includes all possible members. If pruning fails,
        // the renewed group will still verify them against each target's marker.
        let _ = save(&path, &group);
        state.sync.spawn(maintain_lease(
            state.hub.clone(),
            state.sync.root.clone(),
            group,
            delivery,
        ));
        Some(id)
    });

    SyncResponse {
        schema_version: SCHEMA_VERSION,
        provider: bundle.provider,
        mode: bundle.mode,
        source,
        group: active_group,
        results,
    }
}

fn now_secs() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

/// Delay before asking again after `failures` attempts in a row went wrong.
fn retry_delay_secs(failures: u32) -> i64 {
    (60 << failures.saturating_sub(1).min(3)).min(300)
}

/// Identifies a credential without keeping it.
fn seal(bundle: &CredentialBundle) -> [u8; 32] {
    Sha256::digest(bundle.payload.to_string()).into()
}

/// What the hub knows about delivering a lease. Holds no secrets.
struct Delivery {
    lead: i64,
    expires_at: Option<i64>,
    current: Option<[u8; 32]>,
    /// The source is not asked for a due renewal before this time.
    ask_after: i64,
    ask_failures: u32,
    /// Members without the current credential: when to try next, and failures so far.
    waiting: BTreeMap<String, (i64, u32)>,
}

impl Delivery {
    /// `delivered` is the credential every member already holds, if any.
    fn new(provider: &str, delivered: Option<&CredentialBundle>) -> Self {
        Self {
            lead: renewal_lead_secs(provider),
            expires_at: delivered.and_then(|bundle| bundle.expires_at),
            current: delivered.map(seal),
            ask_after: 0,
            ask_failures: 0,
            waiting: BTreeMap::new(),
        }
    }

    fn renewal_due(&self, now: i64) -> bool {
        now >= self.ask_after && self.expires_at.is_none_or(|exp| now >= exp - self.lead)
    }

    /// Members to deliver to now: online, without the current credential, and not backing off.
    fn ready(&self, now: i64, online: &[String]) -> Vec<String> {
        self.waiting
            .iter()
            .filter(|(name, (after, _))| now >= *after && online.contains(name))
            .map(|(name, _)| name.clone())
            .collect()
    }

    fn source_failed(&mut self, now: i64) {
        self.ask_failures += 1;
        self.ask_after = now + retry_delay_secs(self.ask_failures);
        for (after, _) in self.waiting.values_mut() {
            *after = (*after).max(self.ask_after);
        }
    }

    /// The source may still hold the same credential when it is not ready to renew.
    fn source_answered<'a>(
        &mut self,
        now: i64,
        bundle: &CredentialBundle,
        members: impl Iterator<Item = &'a String>,
    ) {
        self.ask_failures = 0;
        self.ask_after = now + 60;
        self.expires_at = bundle.expires_at;
        let seal = seal(bundle);
        if self.current != Some(seal) {
            self.current = Some(seal);
            self.waiting = members.map(|name| (name.clone(), (0, 0))).collect();
        }
    }

    fn delivery_failed(&mut self, now: i64, name: &str) {
        if let Some((after, failures)) = self.waiting.get_mut(name) {
            *failures += 1;
            *after = now + retry_delay_secs(*failures);
        }
    }
}

async fn request_bundle(hub: &Arc<Hub>, group: &LeaseGroup) -> Option<CredentialBundle> {
    let reply = hub
        .send(&group.source, |id| HubMessage::ExportCredential {
            id,
            provider: group.provider.clone(),
        })
        .await;
    match reply {
        Ok((200, body)) => serde_json::from_value(body)
            .ok()
            .filter(|bundle| group.accepts_renewal(bundle)),
        _ => None,
    }
}

async fn maintain_lease(
    hub: Arc<Hub>,
    root: PathBuf,
    mut group: LeaseGroup,
    mut delivery: Delivery,
) {
    let path = group_path(&root, &group.id);
    let mut stop = hub.shutdown.subscribe();
    let mut changes = hub.events.subscribe();
    let mut tick = tokio::time::interval(Duration::from_secs(60));
    tick.tick().await;

    while !*stop.borrow() {
        let source_still_enrolled = hub
            .machines
            .iter()
            .any(|m| m.name == group.source && m.token_sha256 == group.source_hash);
        let old_len = group.members.len();
        group.members.retain(|name, hash| {
            hub.machines
                .iter()
                .any(|m| m.name == *name && m.token_sha256 == *hash)
        });
        if !source_still_enrolled || group.members.is_empty() {
            let _ = fs::remove_file(&path);
            return;
        }
        if group.members.len() != old_len {
            let _ = save(&path, &group);
        }

        let now = now_secs();
        let online = hub.online();
        if online.contains(&group.source)
            && (delivery.renewal_due(now) || !delivery.ready(now, &online).is_empty())
        {
            if let Some(bundle) = request_bundle(&hub, &group).await {
                delivery.source_answered(now, &bundle, group.members.keys());
                let mut jobs = JoinSet::new();
                for target in delivery.ready(now, &hub.online()) {
                    let hub = hub.clone();
                    let bundle = bundle.clone();
                    let gid = group.id.clone();
                    jobs.spawn(async move {
                        let res = hub
                            .send(&target, |id| HubMessage::ImportCredential {
                                id,
                                bundle,
                                group: Some(gid),
                                renew: true,
                            })
                            .await;
                        (target, res)
                    });
                }
                let mut dropped = false;
                while let Some(joined) = jobs.join_next().await {
                    match joined {
                        Ok((target, Ok((200, _)))) => {
                            delivery.waiting.remove(&target);
                        }
                        Ok((target, Ok((409, _)))) => {
                            delivery.waiting.remove(&target);
                            group.members.remove(&target);
                            dropped = true;
                        }
                        Ok((target, _)) => delivery.delivery_failed(now_secs(), &target),
                        Err(_) => {}
                    }
                }
                if dropped {
                    if group.members.is_empty() {
                        let _ = fs::remove_file(&path);
                        return;
                    }
                    let _ = save(&path, &group);
                }
            } else {
                delivery.source_failed(now);
            }
        }

        tokio::select! {
            _ = stop.wait_for(|s| *s) => return,
            _ = tick.tick() => {}
            _ = changes.recv() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn renewal_keeps_the_persisted_aws_principal_and_lease_mode() {
        let saved = json!({
            "id": "lease",
            "provider": "aws",
            "source": "source",
            "source_hash": "source-enrollment",
            "members": {"target": "target-enrollment"}
        });
        let principal = "arn:aws:sts::123456789012:assumed-role/Admin";
        let mut bundle = CredentialBundle {
            provider: "aws".into(),
            mode: SyncMode::Lease,
            payload: json!({"principal": principal, "token": "fixture"}),
            expires_at: None,
        };
        let mut group: LeaseGroup = serde_json::from_value(saved).unwrap();
        assert!(
            !group.accepts_renewal(&bundle),
            "legacy AWS leases have no verified principal"
        );
        group.aws_principal = Some(principal.into());
        let group: LeaseGroup =
            serde_json::from_value(serde_json::to_value(group).unwrap()).unwrap();
        assert!(group.accepts_renewal(&bundle));
        bundle.payload["principal"] = json!("arn:aws:sts::123456789012:assumed-role/Other");
        assert!(!group.accepts_renewal(&bundle));
        bundle.payload["principal"] = json!(principal);
        bundle.mode = SyncMode::Portable;
        assert!(!group.accepts_renewal(&bundle));
        bundle.mode = SyncMode::Lease;
        bundle.provider = "claude".into();
        assert!(!group.accepts_renewal(&bundle));
    }

    #[test]
    fn github_recovery_command_requires_a_structured_host_and_login() {
        let mut reply = json!({
            "error": {"code": GH_LEASE_EXISTS, "hint": "unrecognized command"},
        });
        assert!(github_recovery_command(&reply).is_none());
        reply["lease_account"] = json!({"host": "github.example.test", "login": "alice"});
        assert_eq!(
            github_recovery_command(&reply).as_deref(),
            Some("GH_HOST=github.example.test agent-auth provider login gh --account=alice")
        );
        reply["lease_account"]["login"] = json!("two names");
        assert!(github_recovery_command(&reply).is_none());
        reply["lease_account"] = json!({"host": "github.example.test/path", "login": "alice"});
        assert!(github_recovery_command(&reply).is_none());
    }

    fn bundle(token: &str, expires_at: i64) -> CredentialBundle {
        CredentialBundle {
            provider: "claude".into(),
            mode: SyncMode::Lease,
            payload: json!({ "token": token }),
            expires_at: Some(expires_at),
        }
    }

    #[test]
    fn renewals_wait_for_a_new_credential_and_for_absent_members() {
        let names = ["a".to_owned(), "b".to_owned()];
        let mut delivery = Delivery::new("claude", Some(&bundle("one", 10_000)));
        assert!(!delivery.renewal_due(9_000));
        assert!(delivery.renewal_due(9_705));

        // The source has not renewed yet: nothing to deliver, and no question for a minute.
        delivery.source_answered(9_705, &bundle("one", 10_000), names.iter());
        assert!(delivery.ready(9_705, &names).is_empty());
        assert!(!delivery.renewal_due(9_706));
        assert!(delivery.renewal_due(9_765));

        // A new credential goes to whoever is online. The absent member stays due.
        delivery.source_answered(9_765, &bundle("two", 40_000), names.iter());
        assert!(!delivery.renewal_due(9_900));
        assert_eq!(delivery.ready(9_765, &names[..1]), ["a"]);
        delivery.waiting.remove("a");
        assert!(delivery.ready(20_000, &names[..1]).is_empty());
        assert_eq!(delivery.ready(20_000, &names), ["b"]);

        // Failures back off, separately for the member and the source.
        delivery.delivery_failed(20_000, "b");
        assert!(delivery.ready(20_059, &names).is_empty());
        assert_eq!(delivery.ready(20_060, &names), ["b"]);
        delivery.source_failed(39_800);
        assert!(!delivery.renewal_due(39_859));
        assert!(delivery.ready(39_859, &names).is_empty());
        assert!(delivery.renewal_due(39_860));
        assert_eq!(
            [1, 2, 3, 4, 40].map(retry_delay_secs),
            [60, 120, 240, 300, 300]
        );
    }

    #[test]
    fn a_resumed_lease_asks_at_once() {
        assert!(Delivery::new("gh", None).renewal_due(0));
    }
}

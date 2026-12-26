//! Each approval gets a separate native Codex home. Only membership survives a restart
//! alongside Codex's own store. Never serialize a device challenge or an access grant here.
use super::{Hub, HubMessage, HubState, lock, log_action};
use crate::{
    dashboard::{
        api::{ApiError, CheckState, LogoutState, MachineState},
        lease::Grant,
        tokens::{Tokens, save},
    },
    error::{AuthError, Result},
    process,
    protocol::{AuthMethod, ProviderAuthState},
    providers::{
        ActiveLogin, ProviderAdapter, ProviderContext, ProviderRegistry,
        codex::{self, CodexProvider},
    },
    sandbox::Sandbox,
    session::store,
};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{mpsc, watch},
    task::JoinSet,
    time::sleep,
};

type Members = BTreeMap<String, String>;
type Job = Arc<Mutex<Progress>>;

#[derive(Serialize)]
struct Progress {
    schema_version: u8,
    id: String,
    status: &'static str,
    machines: BTreeMap<String, &'static str>,
    auth_url: Option<String>,
    user_code: Option<String>,
    #[serde(skip)]
    cancel: watch::Sender<bool>,
}

impl Progress {
    fn finish(&mut self, status: &'static str) {
        self.status = status;
        self.auth_url = None;
        self.user_code = None;
    }
}
pub(super) struct Fleet {
    root: PathBuf,
    binary: Option<PathBuf>,
    jobs: Mutex<BTreeMap<String, Job>>,
    tasks: Mutex<JoinSet<()>>,
}
impl Fleet {
    pub(super) fn busy(&self) -> bool {
        lock(&self.jobs)
            .values()
            .any(|j| matches!(lock(j).status, "starting" | "awaiting_input" | "verifying"))
    }
    pub fn new(root: PathBuf, bin: Option<PathBuf>) -> Self {
        Self {
            root,
            binary: process::resolve_binary(bin.as_deref(), "codex")
                .and_then(|p| std::path::absolute(p).ok()),
            jobs: Mutex::default(),
            tasks: Mutex::default(),
        }
    }
    pub fn available(&self) -> bool {
        self.binary.is_some()
    }
    fn context(&self, id: &str) -> Result<ProviderContext> {
        let home = self.root.join(id);
        let sandbox = Arc::new(Sandbox::new_in(&home, "broker")?);
        let mut ctx = ProviderRegistry::new().build_context(
            &CodexProvider,
            self.binary.as_deref(),
            Some(home),
            sandbox,
        )?;
        ctx.extra_env
            .insert("AGENT_AUTH_FLEET_OWNER".into(), "1".into());
        Ok(ctx)
    }
    fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        let mut tasks = lock(&self.tasks);
        while tasks.try_join_next().is_some() {}
        tasks.spawn(task);
    }
    pub fn resume(&self, hub: &Arc<Hub>, tokens: &Arc<Tokens>) -> Result<()> {
        if !self.available() {
            return Ok(());
        }
        for dir in fs::read_dir(&self.root)? {
            let dir = dir?;
            let id = dir.file_name().to_string_lossy().into_owned();
            if !dir.file_type()?.is_dir()
                || id.len() != 16
                || !id.bytes().all(|b| b.is_ascii_hexdigit())
            {
                continue;
            }
            let path = dir.path().join("members.json");
            if !path.exists() {
                continue;
            }
            let members = serde_json::from_slice(&fs::read(path)?)?;
            let ctx = self.context(&id)?;
            self.spawn(maintain(
                hub.clone(),
                tokens.clone(),
                id,
                ctx,
                members,
                None,
            ));
        }
        Ok(())
    }
    pub async fn drain(&self) {
        let mut tasks = std::mem::take(&mut *lock(&self.tasks));
        while tasks.join_next().await.is_some() {}
    }
    fn job(&self, id: &str) -> std::result::Result<Job, ApiError> {
        lock(&self.jobs)
            .get(id)
            .cloned()
            .ok_or_else(ApiError::not_found)
    }
}

#[derive(Deserialize)]
pub(super) struct Selection {
    machines: Vec<String>,
}

fn unavailable() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "fleet_unavailable",
        "Check the hub's Codex installation and writable state directory.",
    )
}
/// The page shows general advice, so the hub's log has to name the cause.
fn log_failure(step: &str, error: &AuthError) {
    let cause = error.to_detail(dirs::home_dir().as_deref()).message;
    eprintln!("[hub] Codex fleet sign-in could not {step}: {cause}");
}
fn conflict() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "fleet_changed",
        "The selection is empty, busy or no longer signed out. Check the machines again.",
    )
}

pub(super) async fn start(
    State(state): State<HubState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> std::result::Result<Json<Value>, ApiError> {
    let input: Selection = super::http::parse_body(&body)?;
    let hub = &state.hub;
    let fleet = &state.fleet;
    if !fleet.available() {
        return Err(unavailable());
    }
    let mut members = Members::new();
    for view in hub.views() {
        if input.machines.contains(&view.name)
            && view.state == MachineState::Online
            && view.providers.iter().any(|card| {
                card.descriptor.id == "codex"
                    && card.fleet_capable
                    && card.check.state == CheckState::Idle
                    && card.logout.state == LogoutState::Idle
                    && card.session.as_ref().is_none_or(|s| s.status.is_terminal())
                    && card
                        .check
                        .report
                        .as_ref()
                        .is_some_and(|r| r.status == ProviderAuthState::Unauthenticated)
            })
        {
            let entry = hub.machines.iter().find(|m| m.name == view.name).unwrap();
            members.insert(view.name, entry.token_sha256.clone());
        }
    }
    if members.is_empty() || members.len() != input.machines.len() {
        return Err(conflict());
    }
    let id = store::generate_session_id().map_err(|_| unavailable())?;
    let (cancel, mut cancelled) = watch::channel(false);
    let job = Arc::new(Mutex::new(Progress {
        schema_version: 1,
        id: id.clone(),
        status: "starting",
        machines: members.keys().map(|k| (k.clone(), "pending")).collect(),
        auth_url: None,
        user_code: None,
        cancel,
    }));
    {
        let mut jobs = lock(&fleet.jobs);
        if jobs.len() >= 128 {
            jobs.retain(|_, j| {
                matches!(lock(j).status, "starting" | "awaiting_input" | "verifying")
            });
        }
        if jobs.values().any(|j| {
            let p = lock(j);
            matches!(p.status, "starting" | "awaiting_input" | "verifying")
                && p.machines.keys().any(|m| members.contains_key(m))
        }) {
            return Err(conflict());
        }
        jobs.insert(id.clone(), job.clone());
    }
    let home = fleet.root.join(&id);
    if fs::create_dir(&home).is_err() {
        lock(&job).finish("failed");
        return Err(unavailable());
    }
    let result = async {
        let ctx = fleet.context(&id)?;
        let login = CodexProvider
            .start_session(AuthMethod::Device, &ctx, Duration::from_secs(20))
            .await?;
        Ok::<_, AuthError>((ctx, login))
    }
    .await;
    let (ctx, login) = match result {
        Ok(started) => started,
        Err(e) => {
            log_failure("start", &e);
            lock(&job).finish("failed");
            let _ = fs::remove_dir_all(home);
            return Err(unavailable());
        }
    };
    log_action(&state, &headers, &input.machines.join(","), "fleet/codex");
    let view = {
        let mut p = lock(&job);
        p.auth_url = Some(login.challenge().auth_url.clone());
        p.user_code = login.challenge().user_code.clone();
        p.status = "awaiting_input";
        json!(*p)
    };
    let hub = hub.clone();
    fleet.spawn(async move {
        let mut stop = hub.shutdown.subscribe();
        if !approve(login, &mut cancelled, &mut stop).await {
            lock(&job).finish(if *cancelled.borrow() {
                "cancelled"
            } else {
                "failed"
            });
            let _ = fs::remove_dir_all(home);
            return;
        }
        lock(&job).finish("verifying");
        maintain(hub, state.gate.tokens, id, ctx, members, Some(job)).await;
    });
    Ok(Json(view))
}

async fn approve(
    login: Box<dyn ActiveLogin>,
    cancel: &mut watch::Receiver<bool>,
    stop: &mut watch::Receiver<bool>,
) -> bool {
    let (tx, rx) = mpsc::channel(1);
    let mut running = login.run(rx);
    tokio::select! {
        result=&mut running=>return result.is_ok(),
        _=cancel.changed()=>{},
        _=stop.wait_for(|s|*s)=>{},
        _=sleep(Duration::from_secs(900))=>{},
    }
    drop(tx);
    let _ = running.await;
    false
}

pub(super) async fn status(
    State(state): State<HubState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, ApiError> {
    let job = state.fleet.job(&id)?;
    Ok(Json(json!(*lock(&job))))
}
pub(super) async fn cancel(
    State(state): State<HubState>,
    Path(id): Path<String>,
) -> std::result::Result<StatusCode, ApiError> {
    let job = state.fleet.job(&id)?;
    let progress = lock(&job);
    if progress.status != "awaiting_input" {
        return Err(conflict());
    }
    progress.cancel.send(true).map_err(|_| conflict())?;
    Ok(StatusCode::NO_CONTENT)
}

async fn maintain(
    hub: Arc<Hub>,
    tokens: Arc<Tokens>,
    id: String,
    ctx: ProviderContext,
    mut members: Members,
    mut initial: Option<Job>,
) {
    let home = ctx.home.as_ref().unwrap();
    let path = home.join("members.json");
    let mut stop = hub.shutdown.subscribe();
    let mut changes = hub.events.subscribe();
    let mut delivered = BTreeMap::new();
    let mut current = None;
    // A failed install can itself publish a card update. Retry failures and refreshes
    // only on the timer, while still handling a new connection immediately.
    let mut failed = BTreeMap::new();
    let mut tick = tokio::time::interval(Duration::from_secs(60));
    tick.tick().await;
    let mut refresh = true;
    // The reply can arrive before the card reporting successful installation.
    let mut awaiting_card = std::collections::BTreeSet::new();
    loop {
        let old_count = members.len();
        let views = hub.views();
        members.retain(|name, hash| {
            if let Some(view) = views
                .iter()
                .find(|v| v.name == *name && v.state == MachineState::Online)
            {
                if view
                    .providers
                    .iter()
                    .any(|c| c.descriptor.id == "codex" && c.fleet_managed)
                {
                    awaiting_card.remove(name);
                } else if initial.is_none() && !awaiting_card.contains(name) {
                    return false;
                }
            }
            hub.machines
                .iter()
                .any(|m| &m.name == name && &m.token_sha256 == hash)
        });
        if members.is_empty() {
            tokens.publish(&id, None);
            let _ = fs::remove_dir_all(home);
            return;
        }
        if *stop.borrow() {
            return;
        }
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        if refresh && current.as_ref().is_none_or(|(exp, _)| *exp <= now + 300) {
            let access = codex::fleet_access(&ctx).await;
            if let (Some(_), Err(e)) = (&initial, &access) {
                log_failure("finish", e);
            }
            let refreshed = access.ok().and_then(|access| {
                let grant = Grant {
                    group: id.clone(),
                    access,
                };
                let (_, exp) = grant.claims().ok()?;
                Some((exp, grant))
            });
            if initial.is_some() && (refreshed.is_none() || save(&path, &members).is_err()) {
                if let Some(job) = initial.take() {
                    lock(&job).finish("failed");
                    let _ = fs::remove_dir_all(home);
                }
                return;
            }
            refresh = false;
            if refreshed.is_some() || current.as_ref().is_some_and(|(exp, _)| *exp <= now) {
                current = refreshed;
            }
        }
        if let Some((_, grant)) = &current {
            let mut requests = JoinSet::new();
            for name in members.keys() {
                let generation = lock(&hub.slots)
                    .get(name)
                    .and_then(|s| s.conn.as_ref())
                    .map(|c| c.generation);
                let Some(generation) = generation else {
                    continue;
                };
                let revision = (generation, super::machines::hash_token(&grant.access));
                if delivered.get(name) == Some(&revision) || failed.get(name) == Some(&revision) {
                    continue;
                }
                let name = name.clone();
                let hub = hub.clone();
                let grant = grant.clone();
                let renew = initial.is_none();
                requests.spawn(async move {
                    let code = hub
                        .send(&name, |id| HubMessage::CodexGrant { id, grant, renew })
                        .await
                        .map(|(code, _)| code)
                        .unwrap_or(503);
                    (name, revision, code)
                });
            }
            while let Some(Ok((name, revision, code))) = requests.join_next().await {
                if code == 200 {
                    if initial.is_some() {
                        awaiting_card.insert(name.clone());
                    }
                    delivered.insert(name.clone(), revision);
                } else if matches!(code, 403 | 409) || initial.is_some() {
                    members.remove(&name);
                } else {
                    failed.insert(name.clone(), revision);
                }
                if let Some(job) = &initial {
                    lock(job).machines.insert(
                        name,
                        match code {
                            200 => "signed_in",
                            409 | 403 => "skipped",
                            423 => "busy",
                            503 => "offline",
                            _ => "failed",
                        },
                    );
                }
            }
            if initial.is_some() {
                members.retain(|name, _| delivered.contains_key(name));
            }
            if old_count != members.len() && !members.is_empty() && save(&path, &members).is_err() {
                eprintln!("[hub] Could not update Codex fleet membership");
            }
            if !members.is_empty() && (initial.is_none() || !delivered.is_empty()) {
                tokens.publish(
                    &id,
                    Some((grant.clone(), members.keys().cloned().collect())),
                );
            }
            if let Some(job) = initial.take() {
                let mut p = lock(&job);
                for result in p.machines.values_mut() {
                    if *result == "pending" {
                        *result = "offline"
                    }
                }
                p.finish("complete");
            }
        }
        if members.is_empty() {
            continue;
        }
        tokio::select! {
            _ = stop.wait_for(|s| *s) => return,
            _ = tick.tick() => {
                failed.clear();
                awaiting_card.clear();
                refresh = true;
            },
            _ = changes.recv(), if current.is_some() => {},
        }
    }
}

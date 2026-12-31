//! The hub: one page for every enrolled machine. Machines dial in on the connector listener with
//! their tokens; people use the browser listener. Fleet logins run in private Codex homes.
//!
//! The two listeners are separate so a route meant for machines can never reach the page or its
//! API, which may rely on an authenticating proxy in front of the browser listener.

mod fleet;
mod sync;
pub(crate) mod upgrades;
use crate::{
    dashboard::{
        api::{
            ApiError, HubCheckReport, HubInfo, HubReport, HubStatusReport, MachineState,
            MachineView, ProviderCard,
        },
        http::{self, Gate, PageMode},
        machines::{self, MachineEntry},
        runtime::{self, AuthMode},
        wire::{
            CONNECT_PATH, HubMessage, IDLE_TIMEOUT, LINK_PROTOCOL, MAX_MESSAGE_BYTES,
            MachineMessage, REQUEST_TIMEOUT,
        },
    },
    error::{AuthError, Result},
    protocol::{SCHEMA_VERSION, now_rfc3339},
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{
        FromRef, Path, State, WebSocketUpgrade,
        ws::{CloseFrame, Message, WebSocket, close_code},
    },
    http::{HeaderMap, HeaderName, StatusCode, header},
    middleware,
    response::{
        IntoResponse, Response,
        sse::{Event, Sse},
    },
    routing::{get, post},
};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    convert::Infallible,
    future::Future,
    net::SocketAddr,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{broadcast, broadcast::error::RecvError, mpsc, oneshot, watch},
    time::timeout,
};
use url::Url;

const HELLO_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_PROVIDERS: usize = 32;

/// Options for `agent-auth dashboard hub`.
#[derive(Clone, Debug)]
pub struct HubOptions {
    pub runtime_dir: std::path::PathBuf,
    pub codex_bin: Option<std::path::PathBuf>,
    pub listen: SocketAddr,
    pub connect_listen: SocketAddr,
    pub public_url: Option<Url>,
    pub auth: AuthMode,
    pub token: Option<String>,
    pub user_header: Option<HeaderName>,
    pub machines: Vec<MachineEntry>,
}

struct Conn {
    generation: u64,
    tx: mpsc::Sender<HubMessage>,
    pending: HashMap<u64, oneshot::Sender<(u16, Value)>>,
}

struct Slot {
    ssh_enabled: bool,
    state: MachineState,
    since: Option<String>,
    version: Option<String>,
    display_name: Option<String>,
    providers: Vec<ProviderCard>,
    conn: Option<Conn>,
}

pub(crate) struct Hub {
    auth: AuthMode,
    started_at: String,
    machines: Vec<MachineEntry>,
    slots: Mutex<BTreeMap<String, Slot>>,
    events: broadcast::Sender<MachineView>,
    next_id: AtomicU64,
    shutdown: watch::Sender<bool>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Provider ids and session ids from a machine end up in page element ids and request paths.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

fn card_is_valid(card: &ProviderCard) -> bool {
    valid_id(&card.descriptor.id)
        && card
            .session
            .as_ref()
            .is_none_or(|s| s.session_id.bytes().all(|b| b.is_ascii_alphanumeric()))
}

impl Hub {
    fn new(auth: AuthMode, machines: Vec<MachineEntry>) -> Arc<Self> {
        let slots = machines
            .iter()
            .map(|m| {
                (
                    m.name.clone(),
                    Slot {
                        ssh_enabled: false,
                        state: MachineState::Waiting,
                        since: None,
                        version: None,
                        display_name: None,
                        providers: Vec::new(),
                        conn: None,
                    },
                )
            })
            .collect();
        let (events, _) = broadcast::channel(256);
        let (shutdown, _) = watch::channel(false);
        Arc::new(Self {
            auth,
            started_at: now_rfc3339(),
            machines,
            slots: Mutex::new(slots),
            events,
            next_id: AtomicU64::new(1),
            shutdown,
        })
    }

    fn view_of(name: &str, slot: &Slot) -> MachineView {
        MachineView {
            ssh_enabled: slot.ssh_enabled,
            name: name.to_owned(),
            state: slot.state,
            since: slot.since.clone(),
            version: slot.version.clone(),
            display_name: slot.display_name.clone(),
            providers: slot.providers.clone(),
        }
    }

    fn views(&self) -> Vec<MachineView> {
        let slots = lock(&self.slots);
        self.machines
            .iter()
            .filter_map(|m| slots.get(&m.name).map(|s| Self::view_of(&m.name, s)))
            .collect()
    }

    /// Mutate one machine's slot, then publish its view.
    fn update<R>(&self, name: &str, f: impl FnOnce(&mut Slot) -> R) -> Option<R> {
        let mut slots = lock(&self.slots);
        let slot = slots.get_mut(name)?;
        let result = f(slot);
        let view = Self::view_of(name, slot);
        drop(slots);
        let _ = self.events.send(view);
        Some(result)
    }

    /// Make a new connection current, dropping the one it replaces.
    fn attach(
        &self,
        name: &str,
        version: String,
        ssh_enabled: bool,
        display_name: Option<String>,
        providers: Vec<ProviderCard>,
        tx: mpsc::Sender<HubMessage>,
    ) -> u64 {
        let generation = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.update(name, |slot| {
            slot.state = MachineState::Online;
            slot.ssh_enabled = ssh_enabled;
            slot.since = Some(now_rfc3339());
            slot.version = Some(version);
            slot.display_name =
                display_name.and_then(|n| super::machines::parse_display_name(&n).ok());
            slot.providers = sanitize(providers);
            slot.conn = Some(Conn {
                generation,
                tx,
                pending: HashMap::new(),
            });
        });
        generation
    }

    /// Mark the machine offline unless a newer connection already replaced this one.
    fn detach(&self, name: &str, generation: u64) -> bool {
        let current = lock(&self.slots)
            .get(name)
            .and_then(|s| s.conn.as_ref())
            .is_some_and(|c| c.generation == generation);
        if current {
            self.update(name, |slot| {
                slot.conn = None;
                slot.state = MachineState::Offline;
                slot.since = Some(now_rfc3339());
            });
        }
        current
    }

    fn receive(&self, name: &str, generation: u64, msg: MachineMessage) {
        let is_current = |slot: &Slot| {
            slot.conn
                .as_ref()
                .is_some_and(|c| c.generation == generation)
        };
        match msg {
            MachineMessage::Hello {
                version,
                ssh_enabled,
                display_name,
                providers,
                ..
            } => {
                self.update(name, |slot| {
                    if is_current(slot) {
                        slot.version = Some(version);
                        slot.ssh_enabled = ssh_enabled;
                        slot.display_name =
                            display_name.and_then(|n| super::machines::parse_display_name(&n).ok());
                        slot.providers = sanitize(providers);
                    }
                });
            }
            MachineMessage::Card { card } => {
                if !card_is_valid(&card) {
                    return;
                }
                self.update(name, |slot| {
                    if !is_current(slot) {
                        return;
                    }
                    let known = slot
                        .providers
                        .iter()
                        .position(|c| c.descriptor.id == card.descriptor.id);
                    match known {
                        Some(index) => slot.providers[index] = *card,
                        None if slot.providers.len() < MAX_PROVIDERS => slot.providers.push(*card),
                        None => {}
                    }
                });
            }
            MachineMessage::Reply { id, status, body } => {
                let waiter = lock(&self.slots)
                    .get_mut(name)
                    .and_then(|slot| slot.conn.as_mut())
                    .filter(|c| c.generation == generation)
                    .and_then(|c| c.pending.remove(&id));
                if let Some(waiter) = waiter {
                    let _ = waiter.send((status, body));
                }
            }
        }
    }

    /// Run one dashboard API request on a machine and return its answer.
    async fn forward(
        &self,
        name: &str,
        path: &str,
        body: Value,
    ) -> std::result::Result<(u16, Value), ApiError> {
        self.send(name, |id| HubMessage::Request {
            id,
            method: "POST".into(),
            path: path.into(),
            body,
        })
        .await
    }

    async fn send(
        &self,
        name: &str,
        make: impl FnOnce(u64) -> HubMessage,
    ) -> std::result::Result<(u16, Value), ApiError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (reply_tx, reply_rx) = oneshot::channel();
        let tx = {
            let mut slots = lock(&self.slots);
            let slot = slots
                .get_mut(name)
                .ok_or_else(|| ApiError::machine_not_found(name))?;
            let conn = slot
                .conn
                .as_mut()
                .ok_or_else(|| ApiError::machine_offline(name))?;
            conn.pending.insert(id, reply_tx);
            conn.tx.clone()
        };
        let request = make(id);
        if tx.send(request).await.is_err() {
            return Err(ApiError::machine_offline(name));
        }
        match timeout(REQUEST_TIMEOUT, reply_rx).await {
            Ok(Ok(reply)) => Ok(reply),
            // The connection dropped before the machine answered.
            Ok(Err(_)) => Err(ApiError::machine_offline(name)),
            Err(_) => {
                if let Some(conn) = lock(&self.slots)
                    .get_mut(name)
                    .and_then(|s| s.conn.as_mut())
                {
                    conn.pending.remove(&id);
                }
                Err(ApiError::machine_timeout(name))
            }
        }
    }

    fn online(&self) -> Vec<String> {
        let slots = lock(&self.slots);
        self.machines
            .iter()
            .filter(|m| slots.get(&m.name).is_some_and(|s| s.conn.is_some()))
            .map(|m| m.name.clone())
            .collect()
    }
}

fn sanitize(providers: Vec<ProviderCard>) -> Vec<ProviderCard> {
    providers
        .into_iter()
        .filter(card_is_valid)
        .take(MAX_PROVIDERS)
        .collect()
}

#[derive(Clone)]
struct HubState {
    ssh_labels: crate::ssh::Labels,
    upgrades: Arc<upgrades::Upgrades>,
    fleet: Arc<fleet::Fleet>,
    sync: Arc<sync::SyncBroker>,
    hub: Arc<Hub>,
    gate: Gate,
}

impl FromRef<HubState> for Gate {
    fn from_ref(state: &HubState) -> Gate {
        state.gate.clone()
    }
}

/// Reject `--auth none` on a reachable listener unless a trusted proxy header is required.
pub fn validate_hub_auth(
    auth: AuthMode,
    listen: &SocketAddr,
    user_header: Option<&HeaderName>,
) -> Result<()> {
    if auth == AuthMode::None && !listen.ip().is_loopback() && user_header.is_none() {
        return Err(AuthError::Usage(format!(
            "--auth none on a non-loopback --listen address ({listen}) requires --trusted-user-header, so only requests that came through the authenticating proxy are served"
        )));
    }
    Ok(())
}

/// A hub with both listeners bound, not serving yet.
pub struct BoundHub {
    browser: TcpListener,
    connector: TcpListener,
    state: HubState,
    report: HubStatusReport,
    _lock: runtime::InstanceLock,
}

impl BoundHub {
    pub async fn bind(opts: HubOptions) -> Result<Self> {
        validate_hub_auth(opts.auth, &opts.listen, opts.user_header.as_ref())?;
        if opts.machines.is_empty() {
            return Err(AuthError::InvalidInput(
                "the machines file lists no machines; add one with the line `agent-auth dashboard enroll` prints".into(),
            ));
        }
        let token = match opts.auth {
            AuthMode::Token => match opts.token {
                Some(token) => Some(token),
                None => Some(runtime::generate_token()?),
            },
            AuthMode::None => None,
        };
        let browser = TcpListener::bind(opts.listen).await?;
        let connector = TcpListener::bind(opts.connect_listen).await?;
        let local = browser.local_addr()?;
        let mut allowed_origins = vec![format!("http://{local}")];
        if let Some(url) = &opts.public_url {
            allowed_origins.push(url.origin().ascii_serialization());
        }
        let public = opts.public_url.as_ref().map(|u| u.to_string());
        let base = runtime::base_url(&local.to_string(), public.as_deref());
        let url = match &token {
            Some(token) => format!("{base}/#token={token}"),
            None => format!("{base}/"),
        };
        let report = HubStatusReport {
            schema_version: SCHEMA_VERSION,
            status: "running".into(),
            pid: std::process::id(),
            listen: local.to_string(),
            connect_listen: connector.local_addr()?.to_string(),
            public_url: public,
            auth: opts.auth,
            machines: opts.machines.iter().map(|m| m.name.clone()).collect(),
            url,
        };
        let mut gate = Gate::new(
            PageMode::Hub,
            token,
            allowed_origins,
            opts.public_url.is_some_and(|u| u.scheme() == "https"),
            opts.user_header,
        );
        let dir = std::path::absolute(opts.runtime_dir.join("hub"))?;
        crate::session::store::ensure_runtime_dir(&dir)?;
        let _lock = runtime::InstanceLock::acquire(&dir)?;
        gate.tokens = Arc::new(super::tokens::Tokens::open(dir.join("cli-tokens.json"))?);
        let upgrades = Arc::new(upgrades::Upgrades::open(dir.join("upgrades.json"))?);
        let sync = Arc::new(sync::SyncBroker::new(dir.join("leases")));
        let ssh_labels = crate::ssh::Labels(dir.join("ssh-labels"));
        let fleet = Arc::new(fleet::Fleet::new(dir, opts.codex_bin));
        Ok(Self {
            _lock,
            browser,
            connector,
            state: HubState {
                ssh_labels,
                upgrades,
                fleet,
                sync,
                hub: Hub::new(opts.auth, opts.machines),
                gate,
            },
            report,
        })
    }

    pub fn report(&self) -> &HubStatusReport {
        &self.report
    }

    /// Serve both listeners until `shutdown` resolves.
    pub async fn run<F>(self, shutdown: F) -> Result<()>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let hub = Arc::clone(&self.state.hub);
        self.state.fleet.resume(&hub, &self.state.gate.tokens)?;
        self.state.sync.resume(&hub)?;
        let mut stop_browser = hub.shutdown.subscribe();
        let mut stop_connector = hub.shutdown.subscribe();
        let browser = axum::serve(self.browser, browser_router(self.state.clone()))
            .with_graceful_shutdown(async move {
                let _ = stop_browser.wait_for(|stop| *stop).await;
            });
        let connector = axum::serve(self.connector, connector_router(Arc::clone(&hub)))
            .with_graceful_shutdown(async move {
                let _ = stop_connector.wait_for(|stop| *stop).await;
            });
        let stopper = Arc::clone(&hub);
        tokio::spawn(async move {
            shutdown.await;
            stopper.shutdown.send_replace(true);
        });
        let (a, b) = tokio::join!(async { browser.await }, async { connector.await });
        self.state.fleet.drain().await;
        self.state.sync.drain().await;
        a.and(b).map_err(AuthError::Io)
    }
}

fn browser_router(state: HubState) -> Router {
    http::page_routes()
        .route("/api/hub", get(hub_report))
        .route(
            "/api/upgrades",
            get(upgrades::status).post(upgrades::configure),
        )
        .route(
            "/api/cli/upgrades",
            get(upgrades::status).post(upgrades::configure),
        )
        .route("/api/upgrades/reconcile", post(upgrades::reconcile))
        .route("/api/cli/hub", get(hub_report))
        .route("/api/cli/machines/{name}/{*rest}", post(machine_request))
        .route("/api/cli/codex", post(super::tokens::receive))
        .route("/api/fleet/codex", post(fleet::start))
        .route("/api/fleet/sync", post(sync::sync_credentials))
        .route("/api/fleet/{id}", get(fleet::status))
        .route("/api/fleet/{id}/cancel", post(fleet::cancel))
        .route("/api/events", get(events))
        .route("/api/check", post(check_all))
        .route("/api/machines/{name}/{*rest}", post(machine_request))
        .fallback(http::fallback)
        .layer(middleware::from_fn_with_state(
            state.gate.clone(),
            http::guard,
        ))
        .with_state(state)
}

fn connector_router(hub: Arc<Hub>) -> Router {
    Router::new()
        .route(CONNECT_PATH, get(connect))
        .route("/health", get(|| async { "ok\n" }))
        .with_state(hub)
}

async fn hub_report(State(state): State<HubState>) -> Json<HubReport> {
    let hub = &state.hub;
    Json(HubReport {
        schema_version: SCHEMA_VERSION,
        hub: HubInfo {
            codex_fleet: state.fleet.available(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            auth: hub.auth,
            started_at: hub.started_at.clone(),
        },
        machines: hub.views(),
    })
}

async fn events(
    State(state): State<HubState>,
) -> Sse<impl futures_util::Stream<Item = std::result::Result<Event, Infallible>>> {
    let receiver = state.hub.events.subscribe();
    let shutdown = state.hub.shutdown.subscribe();
    let stream = futures_util::stream::unfold(
        (receiver, shutdown),
        |(mut receiver, mut shutdown)| async move {
            let view = tokio::select! {
                _ = shutdown.wait_for(|stop| *stop) => return None,
                received = receiver.recv() => match received {
                    Ok(view) => view,
                    // A lagging subscriber ends the stream; the page reconnects and refetches.
                    Err(RecvError::Lagged(_) | RecvError::Closed) => return None,
                },
            };
            let data = serde_json::to_string(&view).unwrap_or_default();
            Some((
                Ok(Event::default().event("machine").data(data)),
                (receiver, shutdown),
            ))
        },
    );
    http::event_stream(stream)
}

fn log_action(state: &HubState, headers: &HeaderMap, machine: &str, path: &str) {
    let user = if headers.contains_key(header::AUTHORIZATION) {
        "cli".into()
    } else {
        state.gate.user(headers).unwrap_or_else(|| "-".into())
    };
    eprintln!("[hub] {user}: {machine} POST {path}");
}

async fn check_all(State(state): State<HubState>, headers: HeaderMap) -> Response {
    let machines = state.hub.online();
    for name in &machines {
        log_action(&state, &headers, name, "/api/check");
        let hub = Arc::clone(&state.hub);
        let name = name.clone();
        tokio::spawn(async move {
            let _ = hub
                .forward(&name, "/api/check", Value::Object(Default::default()))
                .await;
        });
    }
    (
        StatusCode::ACCEPTED,
        Json(HubCheckReport {
            schema_version: SCHEMA_VERSION,
            machines,
        }),
    )
        .into_response()
}

async fn machine_request(
    State(state): State<HubState>,
    Path((name, rest)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut segments = rest.split('/');
    let result = match (
        segments.next(),
        segments.next(),
        segments.next(),
        segments.next(),
    ) {
        (Some("providers"), Some(_), Some("logout"), None) => {
            super::server::parse_logout_account(&body)
                .map(|account| serde_json::json!({ "account": account }))
        }
        (Some("providers"), Some(_), Some("login"), None) => http::parse_body::<
            super::api::LoginRequest,
        >(&body)
        .map(|request| serde_json::json!({ "method": request.method, "account": request.account })),
        _ => http::parse_body(&body),
    };
    let body: Value = match result {
        Ok(v) => v,
        Err(err) => return err.into_response(),
    };
    let path = format!("/api/{rest}");
    let ssh = if rest == "ssh" {
        let Ok(action) = serde_json::from_value::<crate::ssh::Action>(body.clone()) else {
            return ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "Invalid SSH request",
            )
            .into_response();
        };
        if let crate::ssh::Action::Challenge { machine, .. }
        | crate::ssh::Action::Add { machine, .. } = &action
            && machine != &name
        {
            return ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "SSH target mismatch",
            )
            .into_response();
        }
        Some(action)
    } else {
        None
    };
    log_action(&state, &headers, &name, &path);
    match state.hub.forward(&name, &path, body).await {
        Ok((status, body)) => {
            let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
            if status.is_success()
                && let Some(action) = ssh
            {
                return match state.ssh_labels.hub_reply(action, body) {
                    Ok(reply) => Json(reply).into_response(),
                    Err(e) => ApiError::from_auth(&e, dirs::home_dir().as_deref()).into_response(),
                };
            }
            if body.is_null() {
                status.into_response()
            } else {
                (status, Json(body)).into_response()
            }
        }
        Err(err) => err.into_response(),
    }
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

async fn connect(
    State(hub): State<Arc<Hub>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(entry) = bearer(&headers).and_then(|t| machines::find_by_token(&hub.machines, t))
    else {
        eprintln!("[hub] refused a machine connection with a missing or unknown token");
        return (StatusCode::UNAUTHORIZED, "unknown machine token\n").into_response();
    };
    let name = entry.name.clone();
    ws.max_message_size(MAX_MESSAGE_BYTES)
        .max_frame_size(MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| machine_session(hub, name, socket))
}

/// Resolve once shutdown is requested, without holding the watch guard across later awaits.
async fn stopped(shutdown: &mut watch::Receiver<bool>) {
    let _ = shutdown.wait_for(|stop| *stop).await;
}

fn close(code: u16, reason: &str) -> Message {
    Message::Close(Some(CloseFrame {
        code,
        reason: reason.into(),
    }))
}

async fn machine_session(hub: Arc<Hub>, name: String, socket: WebSocket) {
    let (mut sink, mut stream) = socket.split();
    let hello = match timeout(HELLO_TIMEOUT, stream.next()).await {
        Ok(Some(Ok(Message::Text(text)))) => serde_json::from_str::<MachineMessage>(&text).ok(),
        _ => None,
    };
    let Some(MachineMessage::Hello {
        protocol,
        ssh_enabled,
        version,
        display_name,
        providers,
    }) = hello
    else {
        let _ = sink
            .send(close(close_code::PROTOCOL, "expected hello"))
            .await;
        return;
    };
    if protocol != LINK_PROTOCOL {
        eprintln!("[hub] {name} speaks link protocol {protocol}; this hub speaks {LINK_PROTOCOL}");
        let reason = format!(
            "this hub speaks link protocol {LINK_PROTOCOL}; install the same agent-auth version on both sides"
        );
        let _ = sink.send(close(close_code::POLICY, &reason)).await;
        return;
    }

    let (tx, mut outgoing) = mpsc::channel::<HubMessage>(64);
    eprintln!("[hub] {name} connected (agent-auth {version})");
    let generation = hub.attach(&name, version, ssh_enabled, display_name, providers, tx);
    let welcome = HubMessage::Welcome { name: name.clone() };
    let mut shutdown = hub.shutdown.subscribe();
    let mut next = Some(welcome);
    loop {
        if let Some(msg) = next.take() {
            let text = serde_json::to_string(&msg).unwrap_or_default();
            if sink.send(Message::Text(text.into())).await.is_err() {
                break;
            }
        }
        tokio::select! {
            msg = outgoing.recv() => match msg {
                Some(msg) => next = Some(msg),
                // A newer connection for this machine took over.
                None => {
                    let _ = sink.send(close(close_code::NORMAL, "replaced by a newer connection")).await;
                    break;
                }
            },
            incoming = timeout(IDLE_TIMEOUT, stream.next()) => match incoming {
                Ok(Some(Ok(Message::Text(text)))) => {
                    if let Ok(msg) = serde_json::from_str::<MachineMessage>(&text) {
                        hub.receive(&name, generation, msg);
                    }
                }
                Ok(Some(Ok(Message::Close(_)))) | Ok(Some(Err(_))) | Ok(None) | Err(_) => break,
                Ok(Some(Ok(_))) => {}
            },
            _ = stopped(&mut shutdown) => {
                let _ = sink.send(close(close_code::AWAY, "hub stopping")).await;
                break;
            }
        }
    }
    if hub.detach(&name, generation) {
        eprintln!("[hub] {name} disconnected");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_from_machines_are_restricted() {
        assert!(valid_id("codex"));
        assert!(valid_id("my_provider-2"));
        for bad in ["", "Codex", "a b", "x\"y", &"a".repeat(65)] {
            assert!(!valid_id(bad), "{bad}");
        }
    }

    #[test]
    fn none_auth_needs_a_trusted_header_off_loopback() {
        let lan: SocketAddr = "0.0.0.0:7880".parse().unwrap();
        let loopback: SocketAddr = "127.0.0.1:7880".parse().unwrap();
        let header = HeaderName::from_static("x-forwarded-user");
        assert_eq!(
            validate_hub_auth(AuthMode::None, &lan, None)
                .unwrap_err()
                .code(),
            "invalid_arguments"
        );
        assert!(validate_hub_auth(AuthMode::None, &lan, Some(&header)).is_ok());
        assert!(validate_hub_auth(AuthMode::None, &loopback, None).is_ok());
        assert!(validate_hub_auth(AuthMode::Token, &lan, None).is_ok());
    }
}

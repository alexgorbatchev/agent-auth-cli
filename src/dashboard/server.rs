//! HTTP layer of a machine's dashboard: routing, the SSE event stream, and the optional hub link.
//!
//! Request bodies are parsed in place and never logged or persisted.

use crate::dashboard::api::LogoutRequest;
use crate::{
    dashboard::{
        api::{
            ApiError, DashboardInfo, DashboardReport, LoginRequest, ProviderCardList, SubmitRequest,
        },
        http::{self, Gate, PageMode},
        link::{self, HubLink},
        runtime::{self, AuthMode, DashboardStateFile, InstanceLock, StateFileGuard},
        state::{Dashboard, DashboardSettings},
    },
    error::{AuthError, Result},
    protocol::SCHEMA_VERSION,
    session::store,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{FromRef, Path, State},
    http::StatusCode,
    middleware,
    response::{
        IntoResponse, Response,
        sse::{Event, Sse},
    },
    routing::{get, post},
};
use std::{convert::Infallible, future::Future, net::SocketAddr, sync::Arc};
use tokio::{net::TcpListener, sync::broadcast::error::RecvError};
use url::Url;

/// Options for `agent-auth dashboard serve`.
#[derive(Clone, Debug)]
pub struct ServeOptions {
    pub listen: SocketAddr,
    pub public_url: Option<Url>,
    pub token: Option<String>,
    pub hub: Option<HubLink>,
    pub settings: DashboardSettings,
}

#[derive(Clone)]
pub(crate) struct AppState {
    pub(crate) dashboard: Arc<Dashboard>,
    gate: Gate,
}

impl FromRef<AppState> for Gate {
    fn from_ref(app: &AppState) -> Gate {
        app.gate.clone()
    }
}

/// A dashboard that owns its runtime lock, state file, and bound listener but is not serving yet.
pub struct BoundDashboard {
    listener: TcpListener,
    app: AppState,
    hub: Option<HubLink>,
    state: DashboardStateFile,
    _state_guard: StateFileGuard,
    _lock: InstanceLock,
}

impl BoundDashboard {
    /// Acquire the single-instance lock, bind the listener, and write the `0600` state file.
    pub async fn bind(opts: ServeOptions) -> Result<Self> {
        runtime::validate_auth_mode(opts.settings.auth, &opts.listen)?;
        let token = match opts.settings.auth {
            AuthMode::Token => match opts.token {
                Some(token) => Some(token),
                None => Some(runtime::generate_token()?),
            },
            AuthMode::None => None,
        };
        let runtime_dir = opts.settings.runtime_dir.clone();
        store::ensure_runtime_dir(&runtime_dir)?;
        let lock = InstanceLock::acquire(&runtime_dir)?;
        let listener = TcpListener::bind(opts.listen).await?;
        let local_addr = listener.local_addr()?;
        let dashboard = Dashboard::new(opts.settings)?;

        let mut allowed_origins = vec![format!("http://{local_addr}")];
        if let Some(url) = &opts.public_url {
            allowed_origins.push(url.origin().ascii_serialization());
        }
        let state = DashboardStateFile {
            schema_version: SCHEMA_VERSION,
            pid: std::process::id(),
            listen: local_addr.to_string(),
            public_url: opts.public_url.as_ref().map(|u| u.to_string()),
            auth: dashboard.auth(),
            started_at: dashboard.started_at().to_owned(),
            token: token.clone(),
            hub_url: opts.hub.as_ref().map(|h| h.base_url().to_owned()),
        };
        runtime::write_state(&runtime_dir, &state)?;
        let state_guard = StateFileGuard::new(&runtime_dir);
        let mut gate = Gate::new(
            PageMode::Machine,
            token,
            allowed_origins,
            opts.public_url.is_some_and(|u| u.scheme() == "https"),
            None,
        );
        gate.tokens = Arc::new(super::tokens::Tokens::open(
            runtime_dir.join("cli-tokens.json"),
        )?);
        Ok(Self {
            listener,
            app: AppState { dashboard, gate },
            hub: opts.hub,
            state,
            _state_guard: state_guard,
            _lock: lock,
        })
    }

    pub fn state(&self) -> &DashboardStateFile {
        &self.state
    }

    /// Serve until `shutdown` resolves, then stop background work and remove the state file.
    pub async fn run<F>(self, shutdown: F) -> Result<()>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let dashboard = Arc::clone(&self.app.dashboard);
        dashboard.start();
        let hub_task = self.hub.map(|hub| {
            let api = link_router(self.app.clone());
            tokio::spawn(link::run(
                hub,
                Arc::clone(&dashboard),
                api,
                dashboard.shutdown_signal(),
            ))
        });
        let router = router(self.app);
        let stopper = Arc::clone(&dashboard);
        let served = axum::serve(self.listener, router)
            .with_graceful_shutdown(async move {
                shutdown.await;
                stopper.signal_shutdown();
            })
            .await;
        dashboard.signal_shutdown();
        if let Some(task) = hub_task {
            let _ = task.await;
        }
        dashboard.stop().await;
        served.map_err(AuthError::Io)
    }
}

/// Requests that act on providers and sessions. The hub link runs these on behalf of the hub.
fn action_routes() -> Router<AppState> {
    Router::new()
        .route("/api/check", post(check_all))
        .route("/api/ssh", post(ssh))
        .route("/api/providers/{id}/check", post(check))
        .route("/api/providers/{id}/login", post(login))
        .route("/api/providers/{id}/logout", post(logout))
        .route("/api/providers/{id}/switch", post(switch_account))
        .route("/api/sessions/{id}/submit", post(submit))
        .route("/api/sessions/{id}/cancel", post(cancel))
        .route("/api/sessions/{id}/dismiss", post(dismiss))
}

fn router(app: AppState) -> Router {
    http::page_routes()
        .route("/api/dashboard", get(dashboard_report))
        .route("/api/cli/dashboard", get(dashboard_report))
        .route("/api/cli/ssh", post(ssh))
        .route("/api/cli/providers/{id}/login", post(login))
        .route("/api/cli/providers/{id}/switch", post(switch_account))
        .route("/api/cli/sessions/{id}/submit", post(submit))
        .route("/api/cli/sessions/{id}/cancel", post(cancel))
        .route("/api/events", get(events))
        .merge(action_routes())
        .fallback(http::fallback)
        .layer(middleware::from_fn_with_state(
            app.gate.clone(),
            http::guard,
        ))
        .with_state(app)
}

/// The action routes alone, without the browser guard, for requests the hub forwards.
fn link_router(app: AppState) -> Router {
    action_routes().fallback(http::fallback).with_state(app)
}

async fn dashboard_report(State(app): State<AppState>) -> Json<DashboardReport> {
    let dashboard = &app.dashboard;
    Json(DashboardReport {
        schema_version: SCHEMA_VERSION,
        dashboard: DashboardInfo {
            ssh_enabled: crate::ssh::Agent::open(true).is_ok(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            auth: dashboard.auth(),
            started_at: dashboard.started_at().to_owned(),
        },
        providers: dashboard.cards(),
    })
}

async fn events(
    State(app): State<AppState>,
) -> Sse<impl futures_util::Stream<Item = std::result::Result<Event, Infallible>>> {
    let receiver = app.dashboard.subscribe();
    let shutdown = app.dashboard.shutdown_signal();
    let stream = futures_util::stream::unfold(
        (receiver, shutdown),
        |(mut receiver, mut shutdown)| async move {
            let card = tokio::select! {
                _ = shutdown.wait_for(|stop| *stop) => return None,
                received = receiver.recv() => match received {
                    Ok(card) => card,
                    // A lagging or closed subscriber ends the stream; the UI reconnects and refetches.
                    Err(RecvError::Lagged(_) | RecvError::Closed) => return None,
                },
            };
            let data = serde_json::to_string(&card).unwrap_or_default();
            let event = Event::default().event("provider").data(data);
            Some((Ok(event), (receiver, shutdown)))
        },
    );
    http::event_stream(stream)
}

async fn check_all(State(app): State<AppState>) -> Response {
    let providers = app.dashboard.check_all();
    (
        StatusCode::ACCEPTED,
        Json(ProviderCardList {
            schema_version: SCHEMA_VERSION,
            providers,
        }),
    )
        .into_response()
}

async fn check(State(app): State<AppState>, Path(id): Path<String>) -> Response {
    match app.dashboard.check(&id) {
        Ok(card) => (StatusCode::ACCEPTED, Json(card)).into_response(),
        Err(err) => err.into_response(),
    }
}

pub(super) fn parse_logout_account(body: &[u8]) -> std::result::Result<Option<String>, ApiError> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    let invalid = || {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "Invalid logout request body",
        )
    };
    // Serde can also deserialize a struct from a sequence.
    if body.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
        return Err(invalid());
    }
    let request: LogoutRequest = serde_json::from_slice(body).map_err(|_| invalid())?;
    Ok(request.account)
}

async fn logout(State(app): State<AppState>, Path(id): Path<String>, body: Bytes) -> Response {
    let account = match parse_logout_account(&body) {
        Ok(account) => account,
        Err(err) => return err.into_response(),
    };
    match app.dashboard.logout(&id, account.as_deref()).await {
        Ok(card) => (StatusCode::ACCEPTED, Json(card)).into_response(),
        Err(err) => err.into_response(),
    }
}

async fn switch_account(
    State(app): State<AppState>,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let request: crate::dashboard::api::SwitchRequest = match http::parse_body(&body) {
        Ok(r) => r,
        Err(err) => return err.into_response(),
    };
    match app.dashboard.switch_account(&id, &request.account).await {
        Ok(report) => Json(report).into_response(),
        Err(err) => err.into_response(),
    }
}

async fn login(State(app): State<AppState>, Path(id): Path<String>, body: Bytes) -> Response {
    let request: LoginRequest = match http::parse_body(&body) {
        Ok(r) => r,
        Err(err) => return err.into_response(),
    };
    match app
        .dashboard
        .login(&id, &request.method, request.account.as_deref())
        .await
    {
        Ok(snapshot) => Json(snapshot).into_response(),
        Err(err) => err.into_response(),
    }
}

async fn submit(State(app): State<AppState>, Path(id): Path<String>, body: Bytes) -> Response {
    let request: SubmitRequest = match http::parse_body(&body) {
        Ok(r) => r,
        Err(err) => return err.into_response(),
    };
    match app.dashboard.submit(&id, request.input).await {
        Ok(snapshot) => Json(snapshot).into_response(),
        Err(err) => err.into_response(),
    }
}

async fn cancel(State(app): State<AppState>, Path(id): Path<String>) -> Response {
    match app.dashboard.cancel(&id).await {
        Ok(snapshot) => Json(snapshot).into_response(),
        Err(err) => err.into_response(),
    }
}

async fn dismiss(State(app): State<AppState>, Path(id): Path<String>) -> Response {
    match app.dashboard.dismiss(&id) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(err) => err.into_response(),
    }
}

async fn ssh(State(app): State<AppState>, body: Bytes) -> Response {
    let Ok(action) = serde_json::from_slice::<crate::ssh::Action>(&body) else {
        return ApiError::new(
            axum::http::StatusCode::BAD_REQUEST,
            "invalid_input",
            "Invalid SSH request",
        )
        .into_response();
    };
    match crate::ssh::dispatch(action, app.dashboard.provider_home()).await {
        Ok(value) => Json(value).into_response(),
        Err(err) => ApiError::from_auth(&err, dirs::home_dir().as_deref()).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::parse_logout_account;

    #[test]
    fn logout_request_accepts_only_typed_json_objects() {
        assert_eq!(parse_logout_account(b"").unwrap(), None);
        assert_eq!(parse_logout_account(b" \n").unwrap(), None);
        assert_eq!(parse_logout_account(b"{}").unwrap(), None);
        assert_eq!(parse_logout_account(br#"{"account":null}"#).unwrap(), None);
        assert_eq!(
            parse_logout_account(br#"{"account":"work"}"#).unwrap(),
            Some("work".to_owned())
        );
        for invalid in [
            b"[]".as_slice(),
            b"\"work\"",
            br#"{"account":7}"#,
            br#"{"x":1}"#,
            br#"{"account":"work","account":null}"#,
            br#"{"account":null,"account":null}"#,
        ] {
            assert_eq!(
                parse_logout_account(invalid).unwrap_err().body.error.code,
                "invalid_input"
            );
        }
    }
}

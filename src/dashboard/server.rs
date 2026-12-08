//! HTTP layer: routing, access-token cookie, origin checks, and the SSE event stream.
//!
//! Request bodies are parsed in place and never logged or persisted.

use crate::{
    dashboard::{
        api::{
            AccessRequest, ApiError, DashboardInfo, DashboardReport, LoginRequest,
            ProviderCardList, SubmitRequest,
        },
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
    extract::{Path, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{
        Html, IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::{get, post},
};
use serde::de::DeserializeOwned;
use std::{convert::Infallible, future::Future, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{net::TcpListener, sync::broadcast::error::RecvError};
use url::Url;

const INDEX_HTML: &str = include_str!("ui/index.html");
/// Maple Mono 7.9 (SIL Open Font License 1.1, see `ui/fonts/LICENSE.txt`), one file per weight.
/// The version is part of each name so the immutable cache never serves a stale font.
const FONTS: &[(&str, &[u8])] = &[
    (
        "maple-mono-7.9-400.woff2",
        include_bytes!("ui/fonts/maple-mono-7.9-400.woff2"),
    ),
    (
        "maple-mono-7.9-500.woff2",
        include_bytes!("ui/fonts/maple-mono-7.9-500.woff2"),
    ),
    (
        "maple-mono-7.9-600.woff2",
        include_bytes!("ui/fonts/maple-mono-7.9-600.woff2"),
    ),
    (
        "maple-mono-7.9-700.woff2",
        include_bytes!("ui/fonts/maple-mono-7.9-700.woff2"),
    ),
];
const FONT_LICENSE: &str = include_str!("ui/fonts/LICENSE.txt");
const COOKIE_NAME: &str = "agent_auth_dashboard";
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; script-src 'unsafe-inline'; \
    style-src 'unsafe-inline'; img-src data:; font-src 'self'; connect-src 'self'; \
    base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// Options for `agent-auth dashboard serve`.
#[derive(Clone, Debug)]
pub struct ServeOptions {
    pub listen: SocketAddr,
    pub public_url: Option<Url>,
    pub token: Option<String>,
    pub settings: DashboardSettings,
}

#[derive(Clone)]
struct AppState {
    dashboard: Arc<Dashboard>,
    token: Option<String>,
    allowed_origins: Vec<String>,
    secure_cookie: bool,
}

/// A dashboard that owns its runtime lock, state file, and bound listener but is not serving yet.
pub struct BoundDashboard {
    listener: TcpListener,
    app: AppState,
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
        };
        runtime::write_state(&runtime_dir, &state)?;
        let state_guard = StateFileGuard::new(&runtime_dir);
        Ok(Self {
            listener,
            app: AppState {
                dashboard,
                token,
                allowed_origins,
                secure_cookie: opts.public_url.is_some_and(|u| u.scheme() == "https"),
            },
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
        let router = router(self.app);
        let stopper = Arc::clone(&dashboard);
        let served = axum::serve(self.listener, router)
            .with_graceful_shutdown(async move {
                shutdown.await;
                stopper.signal_shutdown();
            })
            .await;
        dashboard.stop().await;
        served.map_err(AuthError::Io)
    }
}

fn router(app: AppState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/fonts/LICENSE.txt", get(font_license))
        .route("/fonts/{name}", get(font))
        .route("/api/access", post(access))
        .route("/api/dashboard", get(dashboard_report))
        .route("/api/events", get(events))
        .route("/api/check", post(check_all))
        .route("/api/providers/{id}/check", post(check))
        .route("/api/providers/{id}/login", post(login))
        .route("/api/providers/{id}/logout", post(logout))
        .route("/api/sessions/{id}/submit", post(submit))
        .route("/api/sessions/{id}/cancel", post(cancel))
        .route("/api/sessions/{id}/dismiss", post(dismiss))
        .fallback(fallback)
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app)
}

/// Enforce JSON + same-origin on every POST and the access cookie on every API call.
async fn guard(State(app): State<AppState>, req: Request, next: Next) -> Response {
    if req.method() == Method::POST && !post_allowed(req.headers(), &app.allowed_origins) {
        return ApiError::forbidden_origin().into_response();
    }
    let path = req.uri().path();
    if path.starts_with("/api/") && path != "/api/access" && !authorized(&app, req.headers()) {
        return ApiError::unauthorized().into_response();
    }
    next.run(req).await
}

fn post_allowed(headers: &HeaderMap, allowed_origins: &[String]) -> bool {
    let json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"));
    let origin_ok = match headers.get(header::ORIGIN) {
        None => true,
        Some(origin) => origin
            .to_str()
            .is_ok_and(|o| allowed_origins.iter().any(|a| a == o)),
    };
    json && origin_ok
}

fn authorized(app: &AppState, headers: &HeaderMap) -> bool {
    let Some(token) = &app.token else {
        return true;
    };
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .any(|(name, value)| name == COOKIE_NAME && constant_time_eq(value, token))
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

fn parse_body<T: DeserializeOwned>(body: &Bytes) -> std::result::Result<T, ApiError> {
    let raw: &[u8] = if body.iter().all(u8::is_ascii_whitespace) {
        b"{}"
    } else {
        body
    };
    serde_json::from_slice(raw).map_err(|err| {
        // serde_json messages can quote submitted values, so report only the position.
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            format!(
                "invalid JSON request body at line {} column {}",
                err.line(),
                err.column()
            ),
        )
    })
}

async fn index() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_SECURITY_POLICY, CONTENT_SECURITY_POLICY),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        Html(INDEX_HTML),
    )
}

async fn font(Path(name): Path<String>) -> Response {
    match FONTS.iter().find(|(file, _)| *file == name) {
        Some((_, bytes)) => (
            [
                (header::CONTENT_TYPE, "font/woff2"),
                (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            *bytes,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn font_license() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        FONT_LICENSE,
    )
}

async fn fallback(req: Request) -> Response {
    if req.uri().path().starts_with("/api/") {
        ApiError::not_found().into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

async fn access(State(app): State<AppState>, body: Bytes) -> Response {
    let Some(token) = &app.token else {
        return StatusCode::NO_CONTENT.into_response();
    };
    let request: AccessRequest = match parse_body(&body) {
        Ok(r) => r,
        Err(err) => return err.into_response(),
    };
    if !constant_time_eq(request.token.trim(), token) {
        return ApiError::unauthorized().into_response();
    }
    let secure = if app.secure_cookie { "; Secure" } else { "" };
    let cookie = format!("{COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Strict{secure}");
    let mut response = StatusCode::NO_CONTENT.into_response();
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

async fn dashboard_report(State(app): State<AppState>) -> Json<DashboardReport> {
    let dashboard = &app.dashboard;
    Json(DashboardReport {
        schema_version: SCHEMA_VERSION,
        dashboard: DashboardInfo {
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
    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(KEEPALIVE_INTERVAL)
            .text("keepalive"),
    )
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

async fn logout(State(app): State<AppState>, Path(id): Path<String>) -> Response {
    match app.dashboard.logout(&id).await {
        Ok(card) => (StatusCode::ACCEPTED, Json(card)).into_response(),
        Err(err) => err.into_response(),
    }
}

async fn login(State(app): State<AppState>, Path(id): Path<String>, body: Bytes) -> Response {
    let request: LoginRequest = match parse_body(&body) {
        Ok(r) => r,
        Err(err) => return err.into_response(),
    };
    match app.dashboard.login(&id, &request.method).await {
        Ok(snapshot) => Json(snapshot).into_response(),
        Err(err) => err.into_response(),
    }
}

async fn submit(State(app): State<AppState>, Path(id): Path<String>, body: Bytes) -> Response {
    let request: SubmitRequest = match parse_body(&body) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn post_guard_requires_json_and_known_origin() {
        let allowed = vec!["http://127.0.0.1:7878".to_owned()];
        let mut headers = HeaderMap::new();
        assert!(!post_allowed(&headers, &allowed));
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("Application/JSON; charset=utf-8"),
        );
        assert!(post_allowed(&headers, &allowed));
        headers.insert(header::ORIGIN, HeaderValue::from_static("http://evil.test"));
        assert!(!post_allowed(&headers, &allowed));
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://127.0.0.1:7878"),
        );
        assert!(post_allowed(&headers, &allowed));
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
        assert!(!post_allowed(&headers, &allowed));
    }

    #[test]
    fn token_comparison_and_body_parsing() {
        assert!(constant_time_eq("abc", "abc"));
        assert!(!constant_time_eq("abc", "abd"));
        assert!(!constant_time_eq("abc", "ab"));
        let empty: LoginRequest = parse_body(&Bytes::from_static(b"  ")).unwrap();
        assert_eq!(empty.method, "auto");
        let err = parse_body::<SubmitRequest>(&Bytes::from_static(b"{\"input\":[\"secret\"]}"))
            .unwrap_err();
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
        assert!(!err.body.error.message.contains("secret"));
    }
}

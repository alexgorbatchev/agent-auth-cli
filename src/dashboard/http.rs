//! HTTP pieces shared by the machine dashboard and the hub: the page, fonts, the access-token
//! cookie, and the request guard.

use super::tokens;
use crate::dashboard::api::{AccessRequest, ApiError};
use axum::{
    Router,
    body::Bytes,
    extract::{FromRef, Path, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{
        Html, IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::{get, post},
};
use futures_util::{Stream, StreamExt};
use serde::{Serialize, de::DeserializeOwned};
use std::{convert::Infallible, sync::Arc, time::Duration};
use tokio::sync::{broadcast, watch};

const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);

/// Server-Sent Events that open with a comment and stay alive with one every 15 seconds. The
/// opening comment matters behind proxies that hold the response headers until the first body
/// byte: without it the page would wait for the first keepalive before it shows as live.
pub fn event_stream<S>(events: S) -> Sse<impl Stream<Item = Result<Event, Infallible>>>
where
    S: Stream<Item = Result<Event, Infallible>> + Send + 'static,
{
    let opened = futures_util::stream::once(async { Ok(Event::default().comment("connected")) });
    Sse::new(opened.chain(events)).keep_alive(
        KeepAlive::new()
            .interval(KEEPALIVE_INTERVAL)
            .text("keepalive"),
    )
}

/// Send the current state before delivering the updates queued by its subscription.
pub(super) fn snapshot_stream<T>(
    name: &'static str,
    snapshot: Vec<T>,
    receiver: broadcast::Receiver<T>,
    shutdown: watch::Receiver<bool>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>>
where
    T: Clone + Serialize + Send + 'static,
{
    let updates = futures_util::stream::unfold(
        (receiver, shutdown),
        |(mut receiver, mut shutdown)| async move {
            let value = tokio::select! {
                _ = shutdown.wait_for(|stop| *stop) => return None,
                // A lagging or closed subscriber reconnects and gets a fresh snapshot.
                received = receiver.recv() => received.ok()?,
            };
            Some((value, (receiver, shutdown)))
        },
    );
    let events = futures_util::stream::iter(snapshot)
        .chain(updates)
        .map(move |value| {
            let data = serde_json::to_string(&value).unwrap_or_default();
            Ok(Event::default().event(name).data(data))
        });
    event_stream(events)
}

#[cfg(feature = "dashboard-page")]
const INDEX_HTML: &str = include_str!("ui/dist/index.html");
#[cfg(feature = "dashboard-page")]
const APP_JS: &str = include_str!("ui/dist/assets/app.js");
#[cfg(feature = "dashboard-page")]
const APP_CSS: &str = include_str!("ui/dist/assets/app.css");
/// Crates that use this one as a library build from a checkout without the generated bundle.
#[cfg(not(feature = "dashboard-page"))]
const INDEX_HTML: &str = "<!doctype html><title>agent-auth</title><body>This build does not include the dashboard page.</body>";
#[cfg(not(feature = "dashboard-page"))]
const APP_JS: &str = "";
#[cfg(not(feature = "dashboard-page"))]
const APP_CSS: &str = "";
const FAVICON_SVG: &str = include_str!("ui/favicon.svg");
const FAVICON_ICO: &[u8] = include_bytes!("ui/favicon.ico");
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
const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; script-src 'self'; \
    style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src 'self'; \
    base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// Which page the UI renders: one machine's providers, or every machine connected to a hub.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PageMode {
    Machine,
    Hub,
}

/// Access rules for browser requests.
#[derive(Clone, Debug)]
pub struct Gate {
    /// Access token exchanged for the cookie; `None` with `--auth none`.
    pub token: Option<String>,
    /// Origins allowed to POST.
    pub allowed_origins: Vec<String>,
    /// Mark the cookie `Secure` (the page is served over HTTPS).
    pub secure_cookie: bool,
    /// Header an authenticating proxy sets on browser traffic. When set, browser requests
    /// without it are refused, so a route that skips the proxy fails closed.
    pub user_header: Option<HeaderName>,
    pub(super) tokens: Arc<tokens::Tokens>,
    pub(super) mode: PageMode,
    page: Arc<str>,
}

impl Gate {
    pub fn new(
        mode: PageMode,
        token: Option<String>,
        allowed_origins: Vec<String>,
        secure_cookie: bool,
        user_header: Option<HeaderName>,
    ) -> Self {
        let page: Arc<str> = match mode {
            PageMode::Machine => INDEX_HTML.into(),
            PageMode::Hub => INDEX_HTML
                .replacen("<body>", r#"<body data-mode="hub">"#, 1)
                .into(),
        };
        Self {
            token,
            allowed_origins,
            secure_cookie,
            user_header,
            mode,
            tokens: Arc::default(),
            page,
        }
    }

    /// The signed-in user the proxy reported, for logs.
    pub fn user(&self, headers: &HeaderMap) -> Option<String> {
        let name = self.user_header.as_ref()?;
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    }

    fn check(&self, req: &Request) -> Option<Response> {
        let path = req.uri().path();
        let cli = path.starts_with("/api/cli/");
        if !cli && self.user_header.is_some() && self.user(req.headers()).is_none() {
            return Some(ApiError::untrusted_request().into_response());
        }
        if req.method() == Method::POST && !post_allowed(req.headers(), &self.allowed_origins) {
            return Some(ApiError::forbidden_origin().into_response());
        }
        let authorization = req
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok());
        if cli {
            return (!authorization.is_some_and(|v| self.tokens.permits(v, path)))
                .then(|| ApiError::unauthorized().into_response());
        }
        // Never upgrade a CLI credential to browser privileges, even in auth-none mode.
        if path.starts_with("/api/")
            && authorization.is_some_and(|v| {
                v.split_once(' ')
                    .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            })
        {
            return Some(ApiError::unauthorized().into_response());
        }
        if path.starts_with("/api/") && path != "/api/access" && !self.authorized(req.headers()) {
            return Some(ApiError::unauthorized().into_response());
        }
        None
    }

    fn authorized(&self, headers: &HeaderMap) -> bool {
        let Some(token) = &self.token else {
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
}

/// Middleware: enforce the gate on every request.
pub async fn guard(State(gate): State<Gate>, req: Request, next: Next) -> Response {
    let api = req.uri().path().starts_with("/api/");
    let mut response = match gate.check(&req) {
        Some(refused) => refused,
        None => next.run(req).await,
    };
    if api {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

/// The page, its fonts, and the token exchange.
pub fn page_routes<S>() -> Router<S>
where
    Gate: FromRef<S>,
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/", get(index))
        .route("/assets/app.js", get(app_js))
        .route("/assets/app.css", get(app_css))
        .route("/favicon.svg", get(favicon_svg))
        .route("/favicon.ico", get(favicon_ico))
        .route("/fonts/LICENSE.txt", get(font_license))
        .route("/fonts/{name}", get(font))
        .route("/api/access", post(access))
        .route("/api/tokens", get(tokens::list).post(tokens::create))
        .route("/api/tokens/{id}/revoke", post(tokens::revoke))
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

pub fn constant_time_eq(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

pub fn parse_body<T: DeserializeOwned>(body: &Bytes) -> std::result::Result<T, ApiError> {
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

async fn index(State(gate): State<Gate>) -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_SECURITY_POLICY, CONTENT_SECURITY_POLICY),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        Html(gate.page.to_string()),
    )
}

async fn app_js() -> impl IntoResponse {
    (
        [
            (
                header::CONTENT_TYPE,
                "application/javascript; charset=utf-8",
            ),
            (header::CACHE_CONTROL, "no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        APP_JS,
    )
}

async fn app_css() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        APP_CSS,
    )
}

async fn favicon_svg() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "image/svg+xml; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        FAVICON_SVG,
    )
}

async fn favicon_ico() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "image/x-icon"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        FAVICON_ICO,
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

pub async fn fallback(req: Request) -> Response {
    if req.uri().path().starts_with("/api/") {
        ApiError::not_found().into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

async fn access(State(gate): State<Gate>, body: Bytes) -> Response {
    let Some(token) = &gate.token else {
        return StatusCode::NO_CONTENT.into_response();
    };
    let request: AccessRequest = match parse_body(&body) {
        Ok(r) => r,
        Err(err) => return err.into_response(),
    };
    if !constant_time_eq(request.token.trim(), token) {
        return ApiError::unauthorized().into_response();
    }
    let secure = if gate.secure_cookie { "; Secure" } else { "" };
    let cookie = format!("{COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Strict{secure}");
    let mut response = StatusCode::NO_CONTENT.into_response();
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dashboard::api::{LoginRequest, SubmitRequest};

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

    #[test]
    fn hub_page_is_marked_and_user_header_is_required() {
        let hub = Gate::new(PageMode::Hub, None, vec![], false, None);
        assert!(hub.page.contains(r#"<body data-mode="hub">"#));
        let machine = Gate::new(PageMode::Machine, None, vec![], false, None);
        assert!(!machine.page.contains("<body data-mode"));

        let gate = Gate::new(
            PageMode::Hub,
            None,
            vec![],
            false,
            Some(HeaderName::from_static("x-forwarded-user")),
        );
        let req = |user: Option<&'static str>| {
            let mut builder = Request::builder().uri("/api/hub");
            if let Some(user) = user {
                builder = builder.header("x-forwarded-user", user);
            }
            builder.body(axum::body::Body::empty()).unwrap()
        };
        let refused = gate.check(&req(None)).unwrap();
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
        assert!(gate.check(&req(Some("  "))).is_some());
        assert!(gate.check(&req(Some("alex"))).is_none());
        assert_eq!(
            gate.user(req(Some(" alex ")).headers()).as_deref(),
            Some("alex")
        );
        assert_eq!(machine.user(req(Some("alex")).headers()), None);
    }
}

//! Streamable HTTP MCP transport (`POST /mcp`, `GET /health`) for remote MCP clients and Executor.
//!
//! Security invariants:
//! - `--auth none` is refused unless bound to a loopback address.
//! - With `--auth token` (default), every `POST /mcp` request requires a constant-time verified
//!   `Authorization: Bearer <token>` header.
//! - `GET /health` returns `200 ok\n` for container health checks without exposing any secrets or tools.
//! - Request bodies are bounded to 1 MiB and never logged.

use super::{
    McpConfig, handle_line,
    protocol::{INVALID_REQUEST, JsonRpcResponse},
};
use crate::{
    dashboard::runtime::{self, AuthMode},
    error::{AuthError, Result},
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{future::Future, net::SocketAddr, sync::Arc};
use tokio::net::TcpListener;

const MAX_BODY_BYTES: usize = 1024 * 1024;

#[derive(Clone, Debug)]
pub struct HttpMcpOptions {
    pub listen: SocketAddr,
    pub auth: AuthMode,
    pub token: Option<String>,
    pub config: McpConfig,
}

#[derive(Clone)]
struct HttpMcpState {
    config: Arc<McpConfig>,
    token: Option<Arc<String>>,
}

/// Bound Streamable HTTP MCP server, ready to serve until shutdown.
pub struct BoundHttpMcp {
    listener: TcpListener,
    local_addr: SocketAddr,
    state: HttpMcpState,
    auth: AuthMode,
}

impl BoundHttpMcp {
    pub async fn bind(opts: HttpMcpOptions) -> Result<Self> {
        runtime::validate_auth_mode(opts.auth, &opts.listen)?;
        let token = match opts.auth {
            AuthMode::Token => {
                let tok = match opts.token {
                    Some(t) => t,
                    None => runtime::generate_token()?,
                };
                Some(Arc::new(tok))
            }
            AuthMode::None => None,
        };
        let listener = TcpListener::bind(opts.listen).await?;
        let local_addr = listener.local_addr()?;
        Ok(Self {
            listener,
            local_addr,
            state: HttpMcpState {
                config: Arc::new(opts.config),
                token,
            },
            auth: opts.auth,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn auth_mode(&self) -> AuthMode {
        self.auth
    }

    pub async fn run<F>(self, shutdown: F) -> Result<()>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let app = Router::new()
            .route("/mcp", post(handle_mcp_post).delete(handle_mcp_delete))
            .route("/health", get(|| async { "ok\n" }))
            .with_state(self.state);
        axum::serve(self.listener, app)
            .with_graceful_shutdown(shutdown)
            .await
            .map_err(AuthError::Io)
    }
}

fn authorized(headers: &HeaderMap, expected: Option<&Arc<String>>) -> bool {
    let Some(expected) = expected else {
        return true;
    };
    let Some(raw) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let Some(token) = raw.strip_prefix("Bearer ") else {
        return false;
    };
    constant_time_eq(token.as_bytes(), expected.as_bytes())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

async fn handle_mcp_delete(State(state): State<HttpMcpState>, headers: HeaderMap) -> Response {
    if !authorized(&headers, state.token.as_ref()) {
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn handle_mcp_post(
    State(state): State<HttpMcpState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !authorized(&headers, state.token.as_ref()) {
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    if body.len() > MAX_BODY_BYTES {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(JsonRpcResponse::err(
                Value::Null,
                INVALID_REQUEST,
                "Request body exceeds 1 MiB limit",
            )),
        )
            .into_response();
    }
    let Ok(text) = std::str::from_utf8(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(JsonRpcResponse::err(
                Value::Null,
                INVALID_REQUEST,
                "Request body must be valid UTF-8",
            )),
        )
            .into_response();
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(JsonRpcResponse::err(
                Value::Null,
                INVALID_REQUEST,
                "Empty JSON-RPC payload",
            )),
        )
            .into_response();
    }

    // Streamable HTTP allows a single JSON-RPC object or a JSON batch array.
    if trimmed.starts_with('[') {
        let Ok(Value::Array(items)) = serde_json::from_str::<Value>(trimmed) else {
            return (
                StatusCode::BAD_REQUEST,
                Json(JsonRpcResponse::err(
                    Value::Null,
                    INVALID_REQUEST,
                    "Invalid JSON-RPC batch",
                )),
            )
                .into_response();
        };
        if items.is_empty() {
            return (
                StatusCode::BAD_REQUEST,
                Json(JsonRpcResponse::err(
                    Value::Null,
                    INVALID_REQUEST,
                    "Empty JSON-RPC batch",
                )),
            )
                .into_response();
        }
        let mut responses = Vec::new();
        for item in items {
            let line = serde_json::to_string(&item).unwrap_or_default();
            if let Some(resp) = handle_line(&state.config, &line).await {
                responses.push(resp);
            }
        }
        if responses.is_empty() {
            return StatusCode::ACCEPTED.into_response();
        }
        return (StatusCode::OK, Json(responses)).into_response();
    }

    match handle_line(&state.config, trimmed).await {
        Some(resp) => (StatusCode::OK, Json(resp)).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

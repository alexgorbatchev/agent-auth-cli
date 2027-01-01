//! JSON types and error mapping for the dashboard HTTP API.

use crate::{
    dashboard::runtime::AuthMode,
    error::AuthError,
    protocol::{
        ErrorDetail, ProviderDescriptor, ProviderStatusReport, SCHEMA_VERSION, SessionSnapshot,
    },
};
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    Idle,
    Checking,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogoutState {
    Idle,
    Running,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CheckInfo {
    pub state: CheckState,
    pub checked_at: Option<String>,
    pub report: Option<ProviderStatusReport>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LogoutInfo {
    pub state: LogoutState,
    pub error: Option<ErrorDetail>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderCard {
    pub schema_version: u32,
    pub descriptor: ProviderDescriptor,
    pub check: CheckInfo,
    pub session: Option<SessionSnapshot>,
    pub logout: LogoutInfo,
    #[serde(default)]
    pub fleet_capable: bool,
    #[serde(default)]
    pub fleet_managed: bool,
    #[serde(default)]
    pub sync_mode: super::sync::SyncMode,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DashboardInfo {
    #[serde(default)]
    pub ssh_enabled: bool,
    pub version: String,
    pub auth: AuthMode,
    pub started_at: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DashboardReport {
    pub schema_version: u32,
    pub dashboard: DashboardInfo,
    pub providers: Vec<ProviderCard>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderCardList {
    pub schema_version: u32,
    pub providers: Vec<ProviderCard>,
}

/// CLI output of `dashboard serve` (with `url`) and `dashboard status` (without). Never carries the
/// token except inside `url` on `serve`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DashboardStatusReport {
    pub schema_version: u32,
    pub status: String,
    pub listen: Option<String>,
    pub public_url: Option<String>,
    pub auth: Option<AuthMode>,
    pub pid: Option<u32>,
    pub started_at: Option<String>,
    /// Hub this dashboard connects to, when it was started with `--hub`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

impl DashboardStatusReport {
    pub fn stopped() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            status: "stopped".into(),
            listen: None,
            public_url: None,
            auth: None,
            pid: None,
            started_at: None,
            hub: None,
            url: None,
        }
    }

    pub fn running(state: &crate::dashboard::runtime::DashboardStateFile) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            status: "running".into(),
            listen: Some(state.listen.clone()),
            public_url: state.public_url.clone(),
            auth: Some(state.auth),
            pid: Some(state.pid),
            started_at: Some(state.started_at.clone()),
            hub: state.hub_url.clone(),
            url: None,
        }
    }
}

/// Whether an enrolled machine is connected to the hub.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MachineState {
    /// Has not connected since the hub started.
    Waiting,
    Online,
    Offline,
}

/// One machine on the hub page: its connection state and its last known provider cards.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MachineView {
    #[serde(default)]
    pub ssh_enabled: bool,
    pub name: String,
    pub display_name: Option<String>,
    pub state: MachineState,
    /// When the machine connected (online) or disconnected (offline).
    pub since: Option<String>,
    /// agent-auth version the machine reported.
    pub version: Option<String>,
    pub providers: Vec<ProviderCard>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HubInfo {
    pub codex_fleet: bool,
    pub version: String,
    pub auth: AuthMode,
    pub started_at: String,
}

/// `GET /api/hub`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HubReport {
    pub schema_version: u32,
    pub hub: HubInfo,
    pub machines: Vec<MachineView>,
}

/// `POST /api/check` on the hub: the machines the check was sent to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HubCheckReport {
    pub schema_version: u32,
    pub machines: Vec<String>,
}

/// CLI output of `dashboard hub` once it is listening.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HubStatusReport {
    pub schema_version: u32,
    pub status: String,
    pub pid: u32,
    pub listen: String,
    pub connect_listen: String,
    pub public_url: Option<String>,
    pub auth: AuthMode,
    pub machines: Vec<String>,
    pub url: String,
}

/// CLI output of `dashboard enroll`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EnrollReport {
    pub schema_version: u32,
    pub name: String,
    pub token_file: String,
    /// The line to add to the hub's machines file.
    pub machines_line: String,
    /// The same entry as a `dashboard hub --machine` value.
    pub machine_flag: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DashboardUrlReport {
    pub schema_version: u32,
    pub url: String,
}

#[derive(Debug, Deserialize)]
pub struct AccessRequest {
    pub token: String,
}

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    #[serde(default = "default_method")]
    pub method: String,
    #[serde(default)]
    pub account: Option<String>,
}

fn default_method() -> String {
    "auto".into()
}

#[derive(Debug, Deserialize)]
pub struct SwitchRequest {
    pub account: String,
    #[serde(default)]
    pub include_checked_at: bool,
}

#[derive(Debug, Serialize)]
pub(super) struct CheckedSwitchReport {
    #[serde(flatten)]
    pub report: ProviderStatusReport,
    pub checked_at: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogoutRequest {
    #[serde(default)]
    pub account: Option<String>,
}

/// Submitted input is held only in memory long enough to forward it to the worker socket.
#[derive(Deserialize)]
pub struct SubmitRequest {
    pub input: String,
}

impl std::fmt::Debug for SubmitRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubmitRequest")
            .field("input", &"<redacted>")
            .finish()
    }
}

/// Error body: the existing `ErrorEnvelope` shape plus the conflicting session on `session_active`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ApiErrorBody {
    pub schema_version: u32,
    pub error: ErrorDetail,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionSnapshot>,
}

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub body: Box<ApiErrorBody>,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            body: Box::new(ApiErrorBody {
                schema_version: SCHEMA_VERSION,
                error: ErrorDetail {
                    reason: None,
                    code: code.to_owned(),
                    message: message.into(),
                    retryable: false,
                    hint: None,
                },
                session: None,
            }),
        }
    }

    pub fn unauthorized() -> Self {
        let mut err = Self::new(
            StatusCode::UNAUTHORIZED,
            "dashboard_unauthorized",
            "a valid dashboard access cookie is required",
        );
        err.body.error.hint = Some(
            "Open the access link printed by `agent-auth dashboard url` in this browser.".into(),
        );
        err
    }

    pub fn forbidden_origin() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "dashboard_forbidden_origin",
            "POST requests need Content-Type: application/json and a same-origin Origin header",
        )
    }

    pub fn untrusted_request() -> Self {
        let mut err = Self::new(
            StatusCode::FORBIDDEN,
            "dashboard_untrusted_request",
            "this hub accepts only requests that arrive through its authenticating proxy",
        );
        err.body.error.hint =
            Some("Open the hub through its public address so the proxy can sign you in.".into());
        err
    }

    pub fn machine_not_found(name: &str) -> Self {
        Self::new(
            StatusCode::NOT_FOUND,
            "machine_not_found",
            format!("no machine named {name} is enrolled on this hub"),
        )
    }

    pub fn machine_offline(name: &str) -> Self {
        let mut err = Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "machine_offline",
            format!("{name} is not connected to the hub"),
        );
        err.body.error.retryable = true;
        err.body.error.hint = Some(format!(
            "Start `agent-auth dashboard serve --hub ...` on {name}, or wait for it to reconnect."
        ));
        err
    }

    pub fn machine_timeout(name: &str) -> Self {
        let mut err = Self::new(
            StatusCode::GATEWAY_TIMEOUT,
            "machine_timeout",
            format!("{name} did not answer in time"),
        );
        err.body.error.retryable = true;
        err
    }

    pub fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", "no such API endpoint")
    }

    pub fn session_active(session: SessionSnapshot) -> Self {
        let mut err = Self::new(
            StatusCode::CONFLICT,
            "session_active",
            format!(
                "provider {} already has an active sign-in session {}",
                session.provider, session.session_id
            ),
        );
        err.body.error.hint =
            Some("Finish or cancel the active session before starting another.".into());
        err.body.session = Some(session);
        err
    }

    pub fn from_auth(err: &AuthError, home: Option<&Path>) -> Self {
        let status = match err.code() {
            "unsupported_provider" | "session_not_found" => StatusCode::NOT_FOUND,
            "invalid_input" | "unsupported_method" | "invalid_arguments" | "json_error" => {
                StatusCode::BAD_REQUEST
            }
            "unsupported_operation" | "callback_port_in_use" => StatusCode::CONFLICT,
            "session_expired" => StatusCode::GONE,
            "provider_not_found" => StatusCode::UNPROCESSABLE_ENTITY,
            "timeout" => StatusCode::GATEWAY_TIMEOUT,
            "io_error" => StatusCode::INTERNAL_SERVER_ERROR,
            _ => StatusCode::BAD_GATEWAY,
        };
        Self {
            status,
            body: Box::new(ApiErrorBody {
                schema_version: SCHEMA_VERSION,
                error: err.to_detail(home),
                session: None,
            }),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(*self.body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_errors_map_to_http_statuses() {
        let cases = [
            (
                AuthError::UnsupportedProvider("x".into()),
                StatusCode::NOT_FOUND,
            ),
            (AuthError::InvalidInput("x".into()), StatusCode::BAD_REQUEST),
            (
                AuthError::UnsupportedOperation {
                    provider: "agy".into(),
                    operation: "logout".into(),
                    hint: "h".into(),
                },
                StatusCode::CONFLICT,
            ),
            (AuthError::SessionExpired("x".into()), StatusCode::GONE),
            (
                AuthError::ProviderNotFound {
                    provider: "codex".into(),
                    binary: "codex".into(),
                },
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (AuthError::Timeout("x".into()), StatusCode::GATEWAY_TIMEOUT),
            (
                AuthError::Io(std::io::Error::other("x")),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (AuthError::Protocol("x".into()), StatusCode::BAD_GATEWAY),
        ];
        for (err, status) in cases {
            let api = ApiError::from_auth(&err, None);
            assert_eq!(api.status, status, "{}", err.code());
            assert_eq!(api.body.error.code, err.code());
            assert_eq!(api.into_response().status(), status);
        }
        assert_eq!(ApiError::not_found().status, StatusCode::NOT_FOUND);
    }
}

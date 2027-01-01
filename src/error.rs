use crate::protocol::{ErrorDetail, SessionSnapshot};
use std::path::Path;
use thiserror::Error;

pub type Result<T> = std::result::Result<T, AuthError>;

/// Stable causes for provider_failed. Classify at the operation that failed,
/// without requiring clients to interpret provider diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureReason {
    AccessDenied,
    CodeExpired,
    CredentialsRejected,
    CredentialConflict,
    Configuration,
    Unreachable,
    InvalidResponse,
    VerificationFailed,
    LaunchFailed,
    AuthorizationFailed,
    CommandFailed,
}

impl FailureReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::AccessDenied => "access_denied",
            Self::CodeExpired => "code_expired",
            Self::CredentialsRejected => "credentials_rejected",
            Self::CredentialConflict => "credential_conflict",
            Self::Configuration => "configuration",
            Self::Unreachable => "unreachable",
            Self::InvalidResponse => "invalid_response",
            Self::VerificationFailed => "verification_failed",
            Self::LaunchFailed => "launch_failed",
            Self::AuthorizationFailed => "authorization_failed",
            Self::CommandFailed => "command_failed",
        }
    }

    fn retryable(self) -> bool {
        matches!(self, Self::Unreachable)
    }
}

#[derive(Debug, Error)]
pub enum AuthError {
    // Forward the worker's structured error without reconstructing it from its display text.
    #[error("{}", .0.message)]
    Remote(Box<ErrorDetail>),

    #[error("{0}")]
    Parse(#[from] clap::Error),

    #[error("provider {provider} binary {binary} not found on PATH")]
    ProviderNotFound { provider: String, binary: String },

    #[error("unsupported provider: {0}")]
    UnsupportedProvider(String),

    #[error("provider {provider} does not support auth method {method}")]
    UnsupportedMethod { provider: String, method: String },

    #[error("provider {provider} does not support {operation}: {hint}")]
    UnsupportedOperation {
        provider: String,
        operation: String,
        hint: String,
    },

    #[error("session not found: {0}")]
    SessionNotFound(String),

    #[error("session expired: {0}")]
    SessionExpired(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("This machine already has a GitHub fleet lease.")]
    GitHubLeaseExists { host: String, login: String },

    #[error("local callback port {port} is already in use for {provider}")]
    CallbackPortInUse { provider: String, port: u16 },

    #[error("{provider} failed: {message}")]
    ProviderFailed {
        provider: String,
        reason: FailureReason,
        message: String,
    },

    #[error("timed out: {0}")]
    Timeout(String),

    #[error("session {} is still awaiting completion", .0.session_id)]
    Pending(Box<SessionSnapshot>),

    #[error("operation cancelled")]
    Cancelled,

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("protocol error: {0}")]
    Protocol(String),

    #[error("{0}")]
    Usage(String),

    #[error("a dashboard is already running for this runtime directory (pid {0})")]
    DashboardAlreadyRunning(u32),

    #[error("no dashboard is running for this runtime directory")]
    DashboardNotRunning,
}

impl AuthError {
    pub fn code(&self) -> &str {
        match self {
            Self::Remote(detail) => &detail.code,
            Self::Parse(_) => "invalid_arguments",
            Self::ProviderNotFound { .. } => "provider_not_found",
            Self::UnsupportedProvider(_) => "unsupported_provider",
            Self::UnsupportedMethod { .. } => "unsupported_method",
            Self::UnsupportedOperation { .. } => "unsupported_operation",
            Self::SessionNotFound(_) => "session_not_found",
            Self::SessionExpired(_) => "session_expired",
            Self::InvalidInput(_) => "invalid_input",
            Self::GitHubLeaseExists { .. } => "github_lease_exists",
            Self::CallbackPortInUse { .. } => "callback_port_in_use",
            Self::ProviderFailed { .. } => "provider_failed",
            Self::Timeout(_) => "timeout",
            Self::Pending(_) => "pending",
            Self::Cancelled => "cancelled",
            Self::Io(_) => "io_error",
            Self::Json(_) => "json_error",
            Self::Protocol(_) => "protocol_error",
            Self::Usage(_) => "invalid_arguments",
            Self::DashboardAlreadyRunning(_) => "dashboard_already_running",
            Self::DashboardNotRunning => "dashboard_not_running",
        }
    }

    pub fn retryable(&self) -> bool {
        match self {
            Self::Remote(detail) => return detail.retryable,
            Self::ProviderFailed { reason, .. } => return reason.retryable(),
            _ => {}
        }
        matches!(
            self,
            Self::SessionExpired(_)
                | Self::InvalidInput(_)
                | Self::CallbackPortInUse { .. }
                | Self::Timeout(_)
                | Self::Pending(_)
                | Self::Cancelled
                | Self::Protocol(_)
        )
    }

    pub fn hint(&self) -> Option<String> {
        match self {
            Self::Remote(detail) => detail.hint.clone(),
            Self::ProviderNotFound { .. } => {
                Some("Install the provider CLI on PATH or pass --provider-bin <path>.".into())
            }
            Self::UnsupportedOperation { hint, .. } => Some(hint.clone()),
            Self::SessionNotFound(_) | Self::SessionExpired(_) => {
                Some("Start a new login with `agent-auth provider login <name>`.".into())
            }
            Self::CallbackPortInUse { .. } => Some(
                "Close the conflicting local login listener or retry with --method device.".into(),
            ),
            Self::DashboardAlreadyRunning(_) => {
                Some("Stop the running dashboard or pass a different --runtime-dir.".into())
            }
            Self::DashboardNotRunning => {
                Some("Start one with `agent-auth dashboard serve`.".into())
            }
            Self::Pending(snapshot) => Some(format!(
                "Complete authentication in your browser, then run `agent-auth session wait {}`.",
                snapshot.session_id
            )),
            _ => None,
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self.code() {
            "invalid_arguments" => 2,
            "pending" => 3,
            "cancelled" => 130,
            _ => 1,
        }
    }

    pub fn from_detail(detail: ErrorDetail) -> Self {
        Self::Remote(Box::new(detail))
    }

    pub fn to_detail(&self, home: Option<&Path>) -> ErrorDetail {
        let fold = |s: &str| -> String {
            match home {
                Some(h) => cli_command_kit::fold_message(s, h),
                None => s.to_owned(),
            }
        };
        ErrorDetail {
            reason: match self {
                Self::Remote(detail) => detail.reason.clone(),
                Self::ProviderFailed { reason, .. } => Some(reason.as_str().into()),
                _ => None,
            },
            code: self.code().to_owned(),
            message: fold(&self.to_string()),
            retryable: self.retryable(),
            hint: self.hint().map(|h| fold(&h)),
        }
    }
}

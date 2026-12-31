use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};

fn legacy_usage() -> bool {
    true
}

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMethod {
    Device,
    Oauth,
    Pairing,
    ApiKey,
}

impl AuthMethod {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Device => "device",
            Self::Oauth => "oauth",
            Self::Pairing => "pairing",
            Self::ApiKey => "api_key",
        }
    }
}

impl fmt::Display for AuthMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AuthMethod {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "device" => Ok(Self::Device),
            "oauth" => Ok(Self::Oauth),
            "pairing" => Ok(Self::Pairing),
            "api_key" => Ok(Self::ApiKey),
            other => Err(format!(
                "invalid auth method {other:?}; expected device, oauth, pairing, or api_key"
            )),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AuthMethodChoice {
    #[default]
    Auto,
    Device,
    Oauth,
    Pairing,
    ApiKey,
}

impl AuthMethodChoice {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Device => "device",
            Self::Oauth => "oauth",
            Self::Pairing => "pairing",
            Self::ApiKey => "api_key",
        }
    }
}

impl fmt::Display for AuthMethodChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AuthMethodChoice {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "device" => Ok(Self::Device),
            "oauth" => Ok(Self::Oauth),
            "pairing" => Ok(Self::Pairing),
            "api_key" => Ok(Self::ApiKey),
            other => Err(format!(
                "invalid method {other:?}; expected auto, device, oauth, pairing, or api_key"
            )),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExpectedInputKind {
    None,
    Code,
    CodeOrUrl,
    CallbackUrlOptional,
    Secret,
}

impl ExpectedInputKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Code => "code",
            Self::CodeOrUrl => "code_or_url",
            Self::CallbackUrlOptional => "callback_url_optional",
            Self::Secret => "secret",
        }
    }
}

impl fmt::Display for ExpectedInputKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ExpectedInput {
    pub kind: ExpectedInputKind,
    pub required: bool,
    pub prompt: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuthChallenge {
    pub auth_url: String,
    pub user_code: Option<String>,
    pub expected_input: ExpectedInput,
    pub callback_origin: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Starting,
    AwaitingInput,
    Exchanging,
    Authenticated,
    Failed,
    Expired,
    Cancelled,
}

impl SessionState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::AwaitingInput => "awaiting_input",
            Self::Exchanging => "exchanging",
            Self::Authenticated => "authenticated",
            Self::Failed => "failed",
            Self::Expired => "expired",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Authenticated | Self::Failed | Self::Expired | Self::Cancelled
        )
    }
}

impl fmt::Display for SessionState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UsageBucket {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_fraction: Option<f64>,
    pub remaining_fraction: Option<f64>,
    pub reset_time: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExtraUsageInfo {
    pub enabled: bool,
    pub unlimited: bool,
    pub used_credits: Option<f64>,
    pub monthly_limit: Option<f64>,
    pub balance: Option<String>,
    pub currency: Option<String>,
    pub used_fraction: Option<f64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderUsageState {
    Available,
    Unauthenticated,
    Unavailable,
    Error,
}

impl ProviderUsageState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::Unauthenticated => "unauthenticated",
            Self::Unavailable => "unavailable",
            Self::Error => "error",
        }
    }
}

impl fmt::Display for ProviderUsageState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderUsageReport {
    pub schema_version: u32,
    pub provider: String,
    pub status: ProviderUsageState,
    pub plan: Option<String>,
    pub buckets: Vec<UsageBucket>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_usage: Option<ExtraUsageInfo>,
    pub error: Option<ErrorDetail>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderUsageListReport {
    pub schema_version: u32,
    pub providers: Vec<ProviderUsageReport>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum AccountIdentity {
    Email(String),
    Login(String),
    AccountId(String),
}

impl AccountIdentity {
    pub fn parts(&self) -> (&'static str, &str) {
        match self {
            Self::Email(value) => ("email", value),
            Self::Login(value) => ("login", value),
            Self::AccountId(value) => ("account_id", value),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialType {
    Oauth,
    ApiKey,
    StoredToken,
    EnvironmentToken,
    DevicePairing,
    #[default]
    #[serde(other)]
    Unknown,
}

impl CredentialType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Oauth => "oauth",
            Self::ApiKey => "api_key",
            Self::StoredToken => "stored_token",
            Self::EnvironmentToken => "environment_token",
            Self::DevicePairing => "device_pairing",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AccountInfo {
    pub identity: Option<AccountIdentity>,
    #[serde(default)]
    pub credential_type: CredentialType,
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    pub email: Option<String>,
    pub plan: Option<String>,
    pub auth_method: Option<String>,
    pub workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub usage_buckets: Vec<UsageBucket>,
}

impl AccountInfo {
    pub fn with_identity(mut self, identity: AccountIdentity) -> Self {
        match &identity {
            AccountIdentity::Email(email) => self.email = Some(email.clone()),
            AccountIdentity::Login(login) | AccountIdentity::AccountId(login) => {
                self.login = Some(login.clone());
            }
        }
        self.identity = Some(identity);
        self
    }

    pub fn with_email(self, email: Option<&str>) -> Self {
        match email.filter(|v| !v.trim().is_empty() && !v.chars().any(char::is_control)) {
            Some(email) => self.with_identity(AccountIdentity::Email(email.into())),
            None => self,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ErrorDetail {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub code: String,
    pub message: String,
    pub retryable: bool,
    pub hint: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub schema_version: u32,
    pub session_id: String,
    pub provider: String,
    pub method: AuthMethod,
    pub status: SessionState,
    pub auth_url: Option<String>,
    pub user_code: Option<String>,
    pub expected_input: Option<ExpectedInput>,
    pub account: Option<AccountInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_account: Option<String>,
    pub expires_at: String,
    pub error: Option<ErrorDetail>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProviderDescriptor {
    pub id: String,
    pub aliases: Vec<String>,
    pub binary: String,
    pub available: bool,
    pub default_method: AuthMethod,
    pub supported_methods: Vec<AuthMethod>,
    pub supports_logout: bool,
    // Older dashboards only knew providers with quota support.
    #[serde(default = "legacy_usage")]
    pub supports_usage: bool,
    #[serde(default)]
    pub supports_accounts: bool,
    #[serde(default)]
    pub supports_account_switch: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderAuthState {
    Authenticated,
    Unauthenticated,
    Error,
}

impl ProviderAuthState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Authenticated => "authenticated",
            Self::Unauthenticated => "unauthenticated",
            Self::Error => "error",
        }
    }
}

impl fmt::Display for ProviderAuthState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderAccount {
    /// Opaque native selector for this account, valid only for this provider.
    pub id: String,
    pub account: AccountInfo,
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderStatusReport {
    pub schema_version: u32,
    pub provider: String,
    pub status: ProviderAuthState,
    pub account: Option<AccountInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<ProviderAccount>,
    pub error: Option<ErrorDetail>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProviderListReport {
    pub schema_version: u32,
    pub providers: Vec<ProviderDescriptor>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderStatusListReport {
    pub schema_version: u32,
    pub providers: Vec<ProviderStatusReport>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProviderLogoutReport {
    pub schema_version: u32,
    pub provider: String,
    pub status: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionListReport {
    pub schema_version: u32,
    pub sessions: Vec<SessionSnapshot>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ErrorEnvelope {
    pub schema_version: u32,
    pub error: ErrorDetail,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkerRequest {
    Status,
    Submit {
        input: Option<String>,
        timeout_secs: u64,
    },
    Wait {
        timeout_secs: u64,
    },
    Cancel,
    /// Stream a snapshot on every state change until the session is terminal, without
    /// triggering worker shutdown.
    Watch,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum WorkerResponse {
    Snapshot(Box<SessionSnapshot>),
    Error(ErrorDetail),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum StartupAck {
    Ready(Box<SessionSnapshot>),
    Error(ErrorDetail),
}

pub fn format_rfc3339(ts: OffsetDateTime) -> String {
    ts.format(&Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".into())
}

pub fn now_rfc3339() -> String {
    format_rfc3339(OffsetDateTime::now_utc())
}

pub fn rfc3339_after(secs: u64) -> String {
    let clamped = i64::try_from(secs).unwrap_or(i64::MAX / 2);
    format_rfc3339(OffsetDateTime::now_utc() + Duration::seconds(clamped))
}

pub fn parse_rfc3339(s: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(s, &Rfc3339).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_method_and_choice_parse_and_display() {
        assert_eq!(AuthMethod::from_str("device").unwrap(), AuthMethod::Device);
        assert_eq!(AuthMethod::from_str(" OAUTH ").unwrap(), AuthMethod::Oauth);
        assert_eq!(AuthMethod::from_str("api_key").unwrap(), AuthMethod::ApiKey);
        assert!(AuthMethod::from_str("token").is_err());
        assert_eq!(AuthMethod::Device.to_string(), "device");
        assert_eq!(AuthMethod::Oauth.to_string(), "oauth");

        assert_eq!(
            AuthMethodChoice::from_str("auto").unwrap(),
            AuthMethodChoice::Auto
        );
        assert_eq!(
            AuthMethodChoice::from_str("device").unwrap(),
            AuthMethodChoice::Device
        );
        assert_eq!(
            AuthMethodChoice::from_str("oauth").unwrap(),
            AuthMethodChoice::Oauth
        );
        assert!(AuthMethodChoice::from_str("other").is_err());
        assert_eq!(AuthMethodChoice::default().to_string(), "auto");
    }

    #[test]
    fn state_and_protocol_serialization_roundtrip() {
        assert!(!SessionState::Starting.is_terminal());
        assert!(!SessionState::AwaitingInput.is_terminal());
        assert!(!SessionState::Exchanging.is_terminal());
        assert!(SessionState::Authenticated.is_terminal());
        assert!(SessionState::Failed.is_terminal());
        assert!(SessionState::Expired.is_terminal());
        assert!(SessionState::Cancelled.is_terminal());
        assert_eq!(SessionState::AwaitingInput.to_string(), "awaiting_input");
        assert_eq!(ExpectedInputKind::CodeOrUrl.to_string(), "code_or_url");
        assert_eq!(ExpectedInputKind::Secret.to_string(), "secret");
        assert_eq!(
            ProviderAuthState::Authenticated.to_string(),
            "authenticated"
        );

        let snap = SessionSnapshot {
            schema_version: SCHEMA_VERSION,
            session_id: "0123456789abcdef".into(),
            provider: "codex".into(),
            method: AuthMethod::Device,
            status: SessionState::AwaitingInput,
            auth_url: Some("https://auth.openai.com/codex/device".into()),
            user_code: Some("ABCD-EFGH".into()),
            expected_input: Some(ExpectedInput {
                kind: ExpectedInputKind::None,
                required: false,
                prompt: "Open URL".into(),
            }),
            account: None,
            target_account: None,
            expires_at: rfc3339_after(600),
            error: None,
        };
        let encoded = serde_json::to_string(&StartupAck::Ready(Box::new(snap.clone()))).unwrap();
        let decoded: StartupAck = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, StartupAck::Ready(Box::new(snap)));
        assert!(!encoded.contains("target_account"));
        assert!(parse_rfc3339(&now_rfc3339()).is_some());
        assert!(parse_rfc3339("not-a-timestamp").is_none());
        let mut legacy: serde_json::Value = serde_json::from_str(
            &serde_json::to_string(&SessionSnapshot {
                schema_version: SCHEMA_VERSION,
                session_id: "legacy".into(),
                provider: "gh".into(),
                method: AuthMethod::Device,
                status: SessionState::AwaitingInput,
                auth_url: None,
                user_code: None,
                expected_input: None,
                account: None,
                target_account: None,
                expires_at: rfc3339_after(60),
                error: None,
            })
            .unwrap(),
        )
        .unwrap();
        legacy.as_object_mut().unwrap().remove("target_account");
        let decoded: SessionSnapshot = serde_json::from_value(legacy).unwrap();
        assert_eq!(decoded.target_account, None);
    }
}

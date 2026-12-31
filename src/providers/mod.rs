pub mod agy;
pub mod claude;
pub mod codex;
pub mod gh;
pub mod opencode;
pub mod remarkable;
mod terminal;
pub(crate) mod tools;
pub mod twg;

use crate::{
    error::{AuthError, FailureReason, Result},
    process,
    protocol::{
        AccountInfo, AuthChallenge, AuthMethod, AuthMethodChoice, ProviderAccount,
        ProviderDescriptor, ProviderStatusReport, ProviderUsageReport,
    },
    sandbox::Sandbox,
};
use async_trait::async_trait;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};

#[derive(Clone, Debug)]
pub struct ProviderContext {
    pub binary: PathBuf,
    pub home: Option<PathBuf>,
    pub extra_env: BTreeMap<String, String>,
    pub claude_console: bool,
    pub claude_sso: bool,
    pub claude_email: Option<String>,
    /// Native account selector for providers that store more than one account.
    pub account: Option<String>,
    pub sandbox: Arc<Sandbox>,
}

impl ProviderContext {
    pub fn apply_env(&self, cmd: &mut tokio::process::Command) {
        self.sandbox.apply_to_command(cmd);
        if let Some(home) = &self.home {
            cmd.env("HOME", home);
            cmd.env("XDG_CONFIG_HOME", home.join(".config"));
            cmd.env("XDG_DATA_HOME", home.join(".local/share"));
            cmd.env("XDG_CACHE_HOME", home.join(".cache"));
        }
        for (k, v) in &self.extra_env {
            cmd.env(k, v);
        }
    }
}

/// The worker waits this long for the provider to finish cancellation cleanup.
pub(crate) const LOGIN_CLEANUP_TIMEOUT: Duration = Duration::from_secs(10);

pub enum LoginCommand {
    Submit {
        input: String,
        reply: oneshot::Sender<Result<()>>,
    },
    Cancel {
        reply: oneshot::Sender<Result<()>>,
    },
}

#[async_trait]
pub trait ActiveLogin: Send {
    fn challenge(&self) -> &AuthChallenge;

    /// Drive the live provider login session until completion or cancellation,
    /// handling interactive input and cancel requests concurrently.
    async fn run(self: Box<Self>, commands: mpsc::Receiver<LoginCommand>) -> Result<AccountInfo>;
}

#[async_trait]
pub trait ProviderAdapter: Send + Sync {
    fn id(&self) -> &'static str;
    fn aliases(&self) -> &'static [&'static str] {
        &[]
    }
    fn binary_name(&self) -> &'static str;
    fn require_binary(&self, explicit: Option<&Path>) -> Result<PathBuf> {
        process::require_binary(self.id(), explicit, self.binary_name())
    }
    fn default_method(&self) -> AuthMethod;
    fn supported_methods(&self) -> &'static [AuthMethod];
    fn supports_logout(&self) -> bool {
        false
    }
    fn supports_usage(&self) -> bool {
        false
    }
    fn supports_accounts(&self) -> bool {
        false
    }
    fn supports_account_switch(&self) -> bool {
        false
    }

    fn descriptor(&self, explicit: Option<&Path>) -> ProviderDescriptor {
        ProviderDescriptor {
            id: self.id().to_owned(),
            aliases: self.aliases().iter().map(|a| (*a).to_owned()).collect(),
            binary: self.binary_name().to_owned(),
            available: self.require_binary(explicit).is_ok(),
            default_method: self.default_method(),
            supported_methods: self.supported_methods().to_vec(),
            supports_logout: self.supports_logout(),
            supports_usage: self.supports_usage(),
            supports_accounts: self.supports_accounts(),
            supports_account_switch: self.supports_account_switch(),
        }
    }

    fn unsupported(&self, operation: &str) -> AuthError {
        AuthError::UnsupportedOperation {
            provider: self.id().into(),
            operation: operation.into(),
            hint: "Check provider list for supported actions.".into(),
        }
    }

    fn resolve_method(&self, choice: AuthMethodChoice) -> Result<AuthMethod> {
        let method = match choice {
            AuthMethodChoice::Pairing => AuthMethod::Pairing,
            AuthMethodChoice::Auto => self.default_method(),
            AuthMethodChoice::Device => AuthMethod::Device,
            AuthMethodChoice::Oauth => AuthMethod::Oauth,
            AuthMethodChoice::ApiKey => AuthMethod::ApiKey,
        };
        if self.supported_methods().contains(&method) {
            Ok(method)
        } else {
            Err(AuthError::UnsupportedMethod {
                provider: self.id().to_owned(),
                method: method.to_string(),
            })
        }
    }

    async fn status(
        &self,
        ctx: &ProviderContext,
        timeout: Duration,
    ) -> Result<ProviderStatusReport>;

    async fn usage(
        &self,
        _ctx: &ProviderContext,
        _timeout: Duration,
    ) -> Result<ProviderUsageReport> {
        Err(self.unsupported("usage"))
    }

    async fn logout(&self, _ctx: &ProviderContext, _timeout: Duration) -> Result<()> {
        Err(self.unsupported("logout"))
    }

    async fn switch_account(
        &self,
        _ctx: &ProviderContext,
        _account: &str,
        _timeout: Duration,
    ) -> Result<()> {
        Err(self.unsupported("switch"))
    }

    async fn start_session(
        &self,
        method: AuthMethod,
        ctx: &ProviderContext,
        start_timeout: Duration,
    ) -> Result<Box<dyn ActiveLogin>>;
}

/// Reject an account selector for a provider whose native CLI stores only one account.
pub(crate) fn require_account_support(
    adapter: &dyn ProviderAdapter,
    selector: Option<&str>,
) -> Result<()> {
    if selector.is_some() && !adapter.supports_accounts() {
        return Err(AuthError::InvalidInput(format!(
            "Provider {} does not support account selection.",
            adapter.id()
        )));
    }
    Ok(())
}

/// Resolve a client-supplied selector against the provider's freshly enumerated accounts.
pub(crate) fn select_account<'a>(
    accounts: &'a [ProviderAccount],
    selector: &str,
) -> Result<&'a ProviderAccount> {
    accounts
        .iter()
        .find(|a| a.id == selector)
        .or_else(|| {
            accounts
                .iter()
                .find(|a| a.id.eq_ignore_ascii_case(selector))
        })
        .ok_or_else(|| {
            AuthError::InvalidInput(format!(
                "Account {selector:?} is not one of the provider's stored accounts."
            ))
        })
}

async fn stop_login(child: &mut tokio::process::Child) {
    if let Some(pid) = child.id() {
        process::terminate_process_group(pid, Duration::from_millis(150)).await;
        let _ = child.wait().await;
    }
}

fn valid_device_code(value: &str) -> bool {
    value.len() == 9
        && value.bytes().enumerate().all(|(i, b)| {
            if i == 4 {
                b == b'-'
            } else {
                b.is_ascii_uppercase() || b.is_ascii_digit()
            }
        })
}

/// Once native authorization is underway, only cancellation is meaningful.
async fn finish_login(
    mut commands: mpsc::Receiver<LoginCommand>,
    exchange: impl Future<Output = Result<AccountInfo>>,
    input_hint: &str,
) -> Result<AccountInfo> {
    tokio::pin!(exchange);
    loop {
        tokio::select! {
            result = &mut exchange => return result,
            command = commands.recv() => match command {
                Some(LoginCommand::Submit { reply, .. }) => {
                    let _ = reply.send(Err(AuthError::InvalidInput(input_hint.into())));
                }
                Some(LoginCommand::Cancel { reply }) => {
                    let _ = reply.send(Ok(()));
                    return Err(AuthError::Cancelled);
                }
                None => return Err(AuthError::Cancelled),
            }
        }
    }
}

pub struct ProviderRegistry {
    providers: Vec<Arc<dyn ProviderAdapter>>,
}

impl Default for ProviderRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ProviderRegistry {
    pub fn new() -> Self {
        Self {
            providers: vec![
                Arc::new(codex::CodexProvider),
                Arc::new(claude::ClaudeProvider),
                Arc::new(agy::AgyProvider),
                Arc::new(remarkable::RemarkableProvider),
                Arc::new(gh::GhProvider),
                Arc::new(gh::IssueTrackerProvider),
                Arc::new(opencode::OpenCodeProvider),
                Arc::new(twg::TwgProvider),
                Arc::new(tools::Tool::Gws),
                Arc::new(tools::Tool::Gcloud),
                Arc::new(tools::Tool::Docker),
                Arc::new(tools::Tool::Npm),
                Arc::new(tools::Tool::Vercel),
                Arc::new(tools::Tool::Amp),
                Arc::new(tools::Tool::Fly),
                Arc::new(tools::Tool::Aws),
                Arc::new(tools::Tool::Airlift),
                Arc::new(tools::Tool::AndroidFleet),
            ],
        }
    }

    /// Resolve aliases once, keeping only the selected adapters in registry order.
    /// `"*"` selects every registered adapter; unknown names still fail validation.
    pub(crate) fn selected(names: &[String]) -> Result<Self> {
        let mut registry = Self::new();
        let mut all = false;
        let mut ids = std::collections::HashSet::new();
        for name in names {
            if name.trim() == "*" {
                all = true;
            } else {
                ids.insert(registry.get(name)?.id());
            }
        }
        if !all {
            registry.providers.retain(|p| ids.contains(p.id()));
        }
        Ok(registry)
    }

    pub fn get(&self, id: &str) -> Result<Arc<dyn ProviderAdapter>> {
        let needle = id.trim().to_ascii_lowercase();
        self.providers
            .iter()
            .find(|p| p.id() == needle || p.aliases().contains(&needle.as_str()))
            .cloned()
            .ok_or_else(|| AuthError::UnsupportedProvider(id.to_owned()))
    }

    pub fn all(&self) -> &[Arc<dyn ProviderAdapter>] {
        &self.providers
    }

    pub fn descriptors(
        &self,
        explicit_bins: &BTreeMap<String, PathBuf>,
    ) -> Vec<ProviderDescriptor> {
        self.providers
            .iter()
            .map(|p| p.descriptor(explicit_bins.get(p.id()).map(PathBuf::as_path)))
            .collect()
    }

    pub fn build_context(
        &self,
        provider: &dyn ProviderAdapter,
        explicit_bin: Option<&Path>,
        home: Option<PathBuf>,
        sandbox: Arc<Sandbox>,
    ) -> Result<ProviderContext> {
        let binary = provider.require_binary(explicit_bin)?;
        Ok(ProviderContext {
            binary,
            home,
            extra_env: BTreeMap::new(),
            claude_console: false,
            claude_sso: false,
            claude_email: None,
            account: None,
            sandbox,
        })
    }
}

fn launch_failed(provider: &str, error: std::io::Error) -> AuthError {
    AuthError::ProviderFailed {
        provider: provider.into(),
        reason: FailureReason::LaunchFailed,
        message: format!("Could not launch the CLI. {error}"),
    }
}

/// Extract an expected stdio pipe from a spawned child configured with `Stdio::piped()`.
pub(crate) fn take_pipe<T>(pipe: Option<T>, desc: &str) -> Result<T> {
    match pipe {
        Some(p) => Ok(p),
        None => Err(AuthError::Protocol(format!("{desc} pipe unavailable"))),
    }
}

/// Extract a required string field from a JSON object or return a `Protocol` error.
pub(crate) fn required_json_str(value: &serde_json::Value, key: &str, ctx: &str) -> Result<String> {
    match value.get(key).and_then(serde_json::Value::as_str) {
        Some(s) => Ok(s.to_owned()),
        None => Err(AuthError::Protocol(format!("{ctx} missing {key}"))),
    }
}

/// Extract the first `https://` URL from a line of CLI output, stripping trailing punctuation.
pub(crate) fn extract_https_url(line: &str) -> Option<String> {
    let stripped = strip_ansi(line);
    let start = stripped.find("https://")?;
    let rest = &stripped[start..];
    let end = rest
        .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | ']'))
        .unwrap_or(rest.len());
    let candidate = rest[..end].trim_end_matches(['.', ',', ';']);
    url::Url::parse(candidate).ok().map(|u| u.to_string())
}

/// Strip common ANSI CSI/OSC escape sequences so URL and message parsing stays deterministic.
pub(crate) fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Extract the first balanced JSON object `{...}` from noisy terminal output.
pub(crate) fn extract_json_object(raw: &str) -> Option<&str> {
    let start = raw.find('{')?;
    let bytes = raw.as_bytes();
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (idx, &b) in bytes[start..].iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(&raw[start..=start + idx]);
                }
            }
            _ => {}
        }
    }
    None
}

// A child can exit before the pipe readers have delivered its final message.
// A descendant may keep a pipe open, so bound the wait for EOF.
async fn drain_login_output(rx: &mut mpsc::Receiver<String>, logs: &mut Vec<String>) {
    let _ = tokio::time::timeout(Duration::from_millis(100), async {
        while let Some(line) = rx.recv().await {
            logs.push(line);
        }
    })
    .await;
}

// Only translate known signals. Native error text may contain the submitted
// code or callback URL and must not be forwarded to a client.
fn authorization_error(provider: &str, diagnostic: &str) -> Option<AuthError> {
    let lower = diagnostic.to_ascii_lowercase();
    let contains = |signals: &[&str]| signals.iter().any(|signal| lower.contains(signal));
    let (reason, message) = if contains(&[
        "access_denied",
        "access was denied",
        "authorization denied",
        "authentication was denied",
    ]) {
        (FailureReason::AccessDenied, "Authorization was denied.")
    } else if contains(&[
        "expired_token",
        "device code expired",
        "device code has expired",
    ]) {
        (
            FailureReason::CodeExpired,
            "The device code expired. Start a new sign-in.",
        )
    } else if contains(&[
        "invalid authorization code",
        "device code rejected",
        "invalid_grant",
    ]) {
        (
            FailureReason::CredentialsRejected,
            "The provider rejected the sign-in credentials.",
        )
    } else {
        return None;
    };
    Some(AuthError::ProviderFailed {
        provider: provider.into(),
        reason,
        message: message.into(),
    })
}

fn login_failed(provider: &str, diagnostic: &str) -> AuthError {
    authorization_error(provider, diagnostic).unwrap_or_else(|| AuthError::ProviderFailed {
        provider: provider.into(),
        reason: FailureReason::AuthorizationFailed,
        message: "Authorization failed. Check sign-in status before trying again.".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_errors_only_expose_known_causes() {
        for (signal, reason) in [
            ("access_denied", "access_denied"),
            ("expired_token", "code_expired"),
            ("invalid_grant", "credentials_rejected"),
            ("unrecognized", "authorization_failed"),
        ] {
            let detail = login_failed("test", &format!("{signal} SECRET")).to_detail(None);
            assert_eq!(detail.reason.as_deref(), Some(reason));
            assert!(!detail.retryable);
            assert!(!detail.message.contains("SECRET"));
        }
    }

    #[test]
    fn extracts_urls_through_ansi_and_punctuation() {
        let line = "\x1b]8;;https://claude.com/cai/oauth/authorize?code=true\x07https://claude.com/cai/oauth/authorize?code=true&state=abc.\x1b]8;;\x07";
        assert_eq!(
            extract_https_url(line).as_deref(),
            Some("https://claude.com/cai/oauth/authorize?code=true&state=abc")
        );
        assert!(extract_https_url("no link here").is_none());
    }

    #[test]
    fn extracts_balanced_json_object_ignoring_trailing_noise() {
        let noisy = "prefix\n{\"loggedIn\":true,\"note\":\"brace } inside\"}\r\nB";
        assert_eq!(
            extract_json_object(noisy),
            Some("{\"loggedIn\":true,\"note\":\"brace } inside\"}")
        );
        assert!(extract_json_object("not json").is_none());
    }

    #[test]
    fn registry_resolves_providers_and_methods() {
        let reg = ProviderRegistry::default();
        assert_eq!(reg.all().len(), 18);
        assert!(take_pipe::<u8>(None, "stdout").is_err());
        assert!(required_json_str(&serde_json::json!({}), "loginId", "codex").is_err());
        let codex = reg.get("CODEX").unwrap();
        assert_eq!(
            codex.resolve_method(AuthMethodChoice::Auto).unwrap(),
            AuthMethod::Device
        );
        assert_eq!(
            codex.resolve_method(AuthMethodChoice::Oauth).unwrap(),
            AuthMethod::Oauth
        );
        let claude = reg.get("claude").unwrap();
        assert_eq!(
            claude.resolve_method(AuthMethodChoice::Auto).unwrap(),
            AuthMethod::Oauth
        );
        assert_eq!(
            claude
                .resolve_method(AuthMethodChoice::Device)
                .unwrap_err()
                .code(),
            "unsupported_method"
        );
        assert_eq!(reg.get("antigravity").unwrap().id(), "agy");
        assert_eq!(reg.get(" ANTIGRAVITY ").unwrap().id(), "agy");
        let descs = reg.descriptors(&BTreeMap::new());
        assert!(descs[0].aliases.is_empty());
        assert_eq!(descs[2].aliases, vec!["antigravity".to_owned()]);
        assert_eq!(
            reg.get("unknown").err().unwrap().code(),
            "unsupported_provider"
        );
    }
}

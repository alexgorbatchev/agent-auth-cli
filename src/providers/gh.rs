use super::{
    ActiveLogin, LoginCommand, ProviderAdapter, ProviderContext, select_account as select_stored,
    strip_ansi, take_pipe,
};
use crate::{
    error::{AuthError, FailureReason, Result},
    process,
    protocol::{
        AccountIdentity, AccountInfo, AuthChallenge, AuthMethod, CredentialType, ExpectedInput,
        ExpectedInputKind, ProviderAccount, ProviderAuthState, ProviderStatusReport,
        SCHEMA_VERSION,
    },
};
use async_trait::async_trait;
use serde::Deserialize;
use std::{collections::BTreeMap, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader, Lines},
    process::{Child, ChildStderr, Command},
    sync::mpsc,
    time::{Instant, timeout},
};

mod issue_tracker;
pub use issue_tracker::IssueTrackerProvider;

pub struct GhProvider;

const RESTORE_TIMEOUT: Duration =
    super::LOGIN_CLEANUP_TIMEOUT.saturating_sub(Duration::from_secs(1));

// Only deserialize fields used for verification. In particular, never retain a token.
#[derive(Deserialize)]
struct GitHubStatus {
    hosts: BTreeMap<String, Vec<GitHubAccount>>,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct GitHubAccount {
    active: bool,
    state: AccountState,
    #[serde(default)]
    login: String,
    #[serde(default)]
    token_source: String,
    #[serde(default)]
    scopes: String,
    #[serde(default)]
    error: String,
}

#[derive(Deserialize, PartialEq, Clone)]
#[serde(rename_all = "snake_case")]
enum AccountState {
    Success,
    Timeout,
    Error,
    RefreshExpired,
}

impl GitHubAccount {
    fn uses_environment_token(&self) -> bool {
        self.token_source.ends_with("_TOKEN")
    }

    fn valid_login(&self) -> bool {
        valid_login(&self.login)
    }
}

pub(crate) fn valid_login(login: &str) -> bool {
    !login.is_empty()
        && login.len() <= 100
        && login
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

enum Target {
    GitHub { host: Option<String> },
    IssueTracker { account: Option<String> },
}

impl Target {
    fn id(&self) -> &'static str {
        match self {
            Self::GitHub { .. } => GhProvider.id(),
            Self::IssueTracker { .. } => IssueTrackerProvider.id(),
        }
    }

    fn host(&self) -> Option<&str> {
        match self {
            Self::GitHub { host } => host.as_deref(),
            Self::IssueTracker { .. } => Some("github.com"),
        }
    }

    fn account(&self) -> Option<&str> {
        match self {
            Self::GitHub { .. } => None,
            Self::IssueTracker { account } => account.as_deref(),
        }
    }

    fn failed(&self, reason: FailureReason, message: &str) -> AuthError {
        AuthError::ProviderFailed {
            reason,
            provider: self.id().into(),
            message: message.into(),
        }
    }

    fn command(&self, ctx: &ProviderContext) -> Command {
        let mut cmd = Command::new(&ctx.binary);
        ctx.apply_env(&mut cmd);
        if matches!(self, Self::IssueTracker { .. }) {
            cmd.env("GH_HOST", "github.com");
            // A named Issue Tracker account uses its stored credential, even
            // when an environment token takes precedence for ordinary gh calls.
            if self.account().is_some() {
                cmd.env_remove("GH_TOKEN").env_remove("GITHUB_TOKEN");
            }
        }
        cmd.env("GH_BROWSER", ctx.sandbox.browser_bin())
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("NO_COLOR", "1")
            .env_remove("GH_DEBUG")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        cmd
    }

    fn signed_out(&self) -> ProviderStatusReport {
        ProviderStatusReport {
            schema_version: SCHEMA_VERSION,
            provider: self.id().into(),
            status: ProviderAuthState::Unauthenticated,
            account: None,
            accounts: Vec::new(),
            error: None,
        }
    }

    fn invalid(&self) -> AuthError {
        self.failed(
            FailureReason::InvalidResponse,
            "Unexpected GitHub CLI status response.",
        )
    }

    fn select_account(
        &self,
        entries: Vec<GitHubAccount>,
        account: Option<&str>,
    ) -> Result<Option<GitHubAccount>> {
        if entries.is_empty() {
            return Ok(None);
        }
        let mut matches = entries.into_iter().filter(|entry| match account {
            Some(login) => entry.login.eq_ignore_ascii_case(login),
            None => entry.active,
        });
        let selected = matches.next();
        if matches!(self, Self::IssueTracker { .. })
            && (matches.next().is_some() || (account.is_none() && selected.is_none()))
        {
            return Err(self.invalid());
        }
        Ok(selected)
    }

    // gh exits successfully even for failed checks in JSON mode. Only return
    // the selected identity and known diagnostics, never raw provider output.
    async fn status(
        &self,
        ctx: &ProviderContext,
        limit: Duration,
        keep_accounts_on_error: bool,
    ) -> Result<ProviderStatusReport> {
        let (host, entries) = self.entries(ctx, limit).await?;
        let accounts = self.account_list(&host, &entries);
        let selector = match self {
            Self::GitHub { .. } => ctx.account.as_deref(),
            Self::IssueTracker { account } => account.as_deref(),
        };
        if matches!(self, Self::GitHub { .. })
            && let Some(selector) = selector
        {
            select_stored(&accounts, selector)?;
        }
        let Some(entry) = self.select_account(entries, selector)? else {
            return Ok(ProviderStatusReport {
                accounts,
                ..self.signed_out()
            });
        };
        let env = entry.uses_environment_token();
        let error = match entry.state {
            AccountState::Success => None,
            AccountState::Timeout => Some(AuthError::Timeout("GitHub did not respond".into())),
            AccountState::Error | AccountState::RefreshExpired => {
                let error = entry.error.to_ascii_lowercase();
                if entry.state == AccountState::RefreshExpired
                    || [
                        "http 401",
                        "bad credentials",
                        "invalid token",
                        "token is invalid",
                        "token has expired",
                    ]
                    .iter()
                    .any(|needle| error.contains(needle))
                {
                    Some(self.failed(
                        FailureReason::CredentialsRejected,
                        if env {
                            "GitHub rejected the environment token. Update or unset it."
                        } else {
                            "GitHub rejected the stored credentials. Sign in again."
                        },
                    ))
                } else {
                    Some(self.failed(
                        FailureReason::VerificationFailed,
                        "Cannot verify GitHub access. Check connectivity and host configuration.",
                    ))
                }
            }
        };
        if let Some(error) = error {
            if keep_accounts_on_error {
                return Ok(ProviderStatusReport {
                    status: ProviderAuthState::Error,
                    accounts,
                    error: Some(error.to_detail(ctx.home.as_deref())),
                    ..self.signed_out()
                });
            }
            return Err(error);
        }
        if !entry.valid_login() {
            return Err(self.invalid());
        }
        if matches!(self, Self::IssueTracker { .. })
            && !entry.scopes.split(',').any(|s| s.trim() == "project")
        {
            if env {
                return Err(self.failed(
                    FailureReason::CredentialConflict,
                    "GitHub environment token lacks a verified project scope. Update or unset it.",
                ));
            }
            let denied = self.failed(
                FailureReason::AccessDenied,
                "Sign in to grant Issue Tracker the GitHub project scope.",
            );
            return Ok(ProviderStatusReport {
                error: Some(denied.to_detail(ctx.home.as_deref())),
                ..self.signed_out()
            });
        }
        Ok(ProviderStatusReport {
            status: ProviderAuthState::Authenticated,
            account: Some(
                AccountInfo {
                    credential_type: match entry.token_source.as_str() {
                        "" => CredentialType::Unknown,
                        _ if env => CredentialType::EnvironmentToken,
                        _ => CredentialType::StoredToken,
                    },
                    host: Some(host),
                    auth_method: Some(
                        if env {
                            "Environment token"
                        } else {
                            "GitHub CLI"
                        }
                        .into(),
                    ),
                    ..Default::default()
                }
                .with_identity(AccountIdentity::Login(entry.login)),
            ),
            accounts,
            ..self.signed_out()
        })
    }

    fn account_list(&self, host: &str, entries: &[GitHubAccount]) -> Vec<ProviderAccount> {
        if !matches!(self, Self::GitHub { .. }) {
            return Vec::new();
        }
        entries
            .iter()
            .filter(|entry| entry.valid_login())
            .map(|entry| {
                let env = entry.uses_environment_token();
                let account = AccountInfo {
                    credential_type: match entry.token_source.as_str() {
                        "" => CredentialType::Unknown,
                        _ if env => CredentialType::EnvironmentToken,
                        _ => CredentialType::StoredToken,
                    },
                    host: Some(host.to_owned()),
                    auth_method: Some(
                        if env {
                            "Environment token"
                        } else {
                            "GitHub CLI"
                        }
                        .into(),
                    ),
                    ..Default::default()
                }
                .with_identity(AccountIdentity::Login(entry.login.clone()));
                ProviderAccount {
                    id: entry.login.clone(),
                    account,
                    active: entry.active,
                }
            })
            .collect()
    }

    async fn entries(
        &self,
        ctx: &ProviderContext,
        limit: Duration,
    ) -> Result<(String, Vec<GitHubAccount>)> {
        let mut cmd = self.command(ctx);
        cmd.args(["auth", "status"]);
        if matches!(self, Self::IssueTracker { .. }) && self.account().is_none() {
            cmd.arg("--active");
        }
        cmd.args(["--json", "hosts", "--no-refresh"])
            .stderr(Stdio::null());
        if let Some(host) = self.host() {
            cmd.args(["--hostname", host]);
        }
        let child = cmd
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| super::launch_failed(self.id(), e))?;
        let out = timeout(limit, child.wait_with_output())
            .await
            .map_err(|_| AuthError::Timeout("GitHub status check".into()))??;
        if !out.status.success() {
            return Err(self.failed(
                FailureReason::CommandFailed,
                "GitHub CLI status failed. Check configuration and support for --active, --json and --no-refresh.",
            ));
        }
        let GitHubStatus { mut hosts } =
            serde_json::from_slice(&out.stdout).map_err(|_| self.invalid())?;
        let host = match self.host() {
            Some(host) => host.to_owned(),
            None if hosts.len() == 1 => hosts.keys().next().ok_or_else(|| self.invalid())?.clone(),
            None => "github.com".to_owned(),
        };
        if !valid_host(&host) {
            return Err(self.invalid());
        }
        let entries = match hosts.remove(&host) {
            Some(entries) => entries,
            None if !hosts.is_empty() && matches!(self, Self::IssueTracker { .. }) => {
                return Err(self.invalid());
            }
            None => Vec::new(),
        };
        Ok((host, entries))
    }

    async fn login_command(
        &self,
        ctx: &ProviderContext,
        limit: Duration,
    ) -> Result<(Command, Option<String>, Option<RestoreSelection>)> {
        let mut cmd = self.command(ctx);
        let login = ["auth", "login", "--web", "--skip-ssh-key"];
        if matches!(self, Self::GitHub { .. }) {
            let mut restore = None;
            if let Some(selector) = ctx.account.as_deref() {
                let start = Instant::now();
                let (host, entries) = self.entries(ctx, limit).await?;
                let accounts = self.account_list(&host, &entries);
                let target = select_stored(&accounts, selector)?.id.clone();
                let current = self
                    .select_account(entries, None)?
                    .filter(|entry| entry.valid_login());
                if current
                    .as_ref()
                    .is_some_and(GitHubAccount::uses_environment_token)
                {
                    return Err(self.failed(
                        FailureReason::CredentialConflict,
                        "Unset the GitHub environment token before signing in to a stored account.",
                    ));
                }
                restore = current.map(|entry| RestoreSelection {
                    host: host.clone(),
                    previous: entry.login,
                    selected: target.clone(),
                });
                if restore
                    .as_ref()
                    .is_none_or(|selection| !selection.previous.eq_ignore_ascii_case(&target))
                    && let Err(err) = self
                        .switch_host(ctx, &host, &target, limit.saturating_sub(start.elapsed()))
                        .await
                {
                    return Err(self.restore_after_failure(ctx, restore.as_ref(), err).await);
                }
                cmd.args(login).args(["--hostname", &host]);
            } else {
                cmd.args(login);
            }
            return Ok((cmd, None, restore));
        }

        // Refresh extends the active credential's scopes. Never switch
        // accounts or replace a different user's GitHub login implicitly.
        let (_, entries) = self.entries(ctx, limit).await?;
        let refreshing = if let Some(active) = self.select_account(entries, None)? {
            if active.uses_environment_token() {
                return Err(self.failed(
                    FailureReason::CredentialConflict,
                    "An environment token controls GitHub CLI. Unset it before signing in.",
                ));
            }
            if active.state == AccountState::Timeout {
                return Err(AuthError::Timeout("GitHub did not respond".into()));
            }
            if !active.valid_login() {
                return Err(self.invalid());
            }
            if self
                .account()
                .is_some_and(|account| !active.login.eq_ignore_ascii_case(account))
            {
                return Err(self.failed(
                    FailureReason::CredentialConflict,
                    "Select the Issue Tracker account with gh auth switch before refreshing access.",
                ));
            }
            cmd.args(["auth", "refresh"]);
            Some(active.login)
        } else {
            cmd.args(login);
            None
        };
        cmd.args(["--hostname", "github.com", "--scopes", "project"]);
        Ok((cmd, refreshing, None))
    }

    async fn challenge(&self, lines: &mut Output) -> Result<(String, String, String)> {
        let mut code = None;
        let mut page = None;
        while let Some(line) = lines.next_line().await? {
            let text = strip_ansi(&line);
            if text.contains("environment variable is being used for authentication") {
                return Err(self.failed(
                    FailureReason::CredentialConflict,
                    "An environment token controls GitHub CLI. Unset it before signing in.",
                ));
            }
            if let Some((_, value)) = text.split_once("one-time code:") {
                let value = value.trim();
                if super::valid_device_code(value) {
                    code = Some(value.to_owned());
                }
            }
            if let Some((_, value)) =
                text.split_once("Open this URL to continue in your web browser:")
            {
                let value = value.trim();
                let host = value
                    .strip_prefix("https://")
                    .and_then(|s| s.strip_suffix("/login/device"))
                    .filter(|s| {
                        valid_host(s) && self.host().is_none_or(|h| h.eq_ignore_ascii_case(s))
                    })
                    .ok_or_else(|| {
                        self.failed(
                            FailureReason::InvalidResponse,
                            "Unexpected GitHub device verification address.",
                        )
                    })?;
                page = Some((value.to_owned(), host.to_owned()));
            }
            if let (Some(code), Some((url, host))) = (&code, &page) {
                return Ok((code.clone(), url.clone(), host.clone()));
            }
        }
        Err(self.failed(
            FailureReason::AuthorizationFailed,
            "GitHub CLI exited before device authorization. Check connectivity and host support.",
        ))
    }

    async fn switch_host(
        &self,
        ctx: &ProviderContext,
        host: &str,
        login: &str,
        limit: Duration,
    ) -> Result<()> {
        let mut cmd = self.command(ctx);
        cmd.args(["auth", "switch", "--hostname", host, "--user", login])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = cmd
            .spawn()
            .map_err(|e| super::launch_failed(self.id(), e))?;
        let out = timeout(limit, child.wait_with_output())
            .await
            .map_err(|_| AuthError::Timeout("GitHub account switch".into()))??;
        if !out.status.success() {
            return Err(self.failed(
                FailureReason::CommandFailed,
                "GitHub CLI could not switch the active account.",
            ));
        }
        Ok(())
    }

    async fn switch_account(
        &self,
        ctx: &ProviderContext,
        selector: &str,
        limit: Duration,
    ) -> Result<()> {
        let (host, entries) = self.entries(ctx, limit).await?;
        let accounts = self.account_list(&host, &entries);
        let target = select_stored(&accounts, selector)?.id.clone();
        self.switch_host(ctx, &host, &target, limit).await?;
        crate::dashboard::sync::clear_gh_lease_restoration(ctx, &host)
    }

    /// Restore the previous login if the account selected by sign-in is still active.
    async fn restore_host(&self, ctx: &ProviderContext, restore: &RestoreSelection) -> Result<()> {
        if restore.selected.eq_ignore_ascii_case(&restore.previous) {
            return Ok(());
        }
        let start = Instant::now();
        let (host, entries) = self.entries(ctx, RESTORE_TIMEOUT).await?;
        let mut active = entries.iter().filter(|entry| entry.active);
        let current = active.next().filter(|account| account.valid_login());
        if !host.eq_ignore_ascii_case(&restore.host) || active.next().is_some() {
            return Err(self.invalid());
        }
        let current = current.ok_or_else(|| self.invalid())?;
        if current.login.eq_ignore_ascii_case(&restore.selected) {
            self.switch_host(
                ctx,
                &restore.host,
                &restore.previous,
                RESTORE_TIMEOUT.saturating_sub(start.elapsed()),
            )
            .await?;
        }
        Ok(())
    }

    async fn restore_after_failure(
        &self,
        ctx: &ProviderContext,
        restore: Option<&RestoreSelection>,
        err: AuthError,
    ) -> AuthError {
        if let Some(restore) = restore
            && self.restore_host(ctx, restore).await.is_err()
        {
            return self.failed(
                FailureReason::CommandFailed,
                "GitHub CLI could not restore the previous active account. Check the selection with gh auth status.",
            );
        }
        err
    }

    async fn start(
        mut self,
        ctx: &ProviderContext,
        limit: Duration,
    ) -> Result<Box<dyn ActiveLogin>> {
        let start = Instant::now();
        let (mut cmd, refreshing, restore) = self.login_command(ctx, limit).await?;
        let expected = match &self {
            Self::GitHub { .. } => ctx.account.clone(),
            Self::IssueTracker { .. } => refreshing.clone(),
        };
        cmd.stdout(Stdio::null()).stderr(Stdio::piped());
        process::configure_process_group(&mut cmd);
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(err) => {
                return Err(self
                    .restore_after_failure(
                        ctx,
                        restore.as_ref(),
                        super::launch_failed(self.id(), err),
                    )
                    .await);
            }
        };
        let mut lines = BufReader::new(match take_pipe(child.stderr.take(), "gh stderr") {
            Ok(lines) => lines,
            Err(err) => {
                super::stop_login(&mut child).await;
                return Err(self.restore_after_failure(ctx, restore.as_ref(), err).await);
            }
        })
        .lines();
        let result = timeout(
            limit.saturating_sub(start.elapsed()),
            self.challenge(&mut lines),
        )
        .await
        .unwrap_or_else(|_| Err(AuthError::Timeout("GitHub device authorization".into())));
        let (code, url, host) = match result {
            Ok(r) => r,
            Err(err) => {
                super::stop_login(&mut child).await;
                return Err(self.restore_after_failure(ctx, restore.as_ref(), err).await);
            }
        };
        if let Self::GitHub { host: selected } = &mut self {
            *selected = Some(host);
        }
        let challenge = AuthChallenge {
            auth_url: url,
            user_code: Some(code),
            callback_origin: None,
            expected_input: ExpectedInput {
                kind: ExpectedInputKind::None,
                required: false,
                prompt: "Enter the code on GitHub, approve access and wait for sign-in.".into(),
            },
        };
        Ok(Box::new(DeviceLogin {
            child,
            lines,
            ctx: ctx.clone(),
            target: self,
            expected,
            restore,
            challenge,
        }))
    }
}

fn selected_host() -> Option<String> {
    std::env::var("GH_HOST")
        .ok()
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
}

pub(crate) fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
}

impl GhProvider {
    pub(crate) async fn dashboard_status(
        ctx: &ProviderContext,
        limit: Duration,
    ) -> Result<ProviderStatusReport> {
        Target::GitHub {
            host: selected_host(),
        }
        .status(ctx, limit, true)
        .await
    }

    pub(crate) async fn status_on_host(
        ctx: &ProviderContext,
        host: &str,
        limit: Duration,
    ) -> Result<ProviderStatusReport> {
        Target::GitHub {
            host: Some(host.into()),
        }
        .status(ctx, limit, true)
        .await
    }

    pub(crate) async fn switch_on_host(
        ctx: &ProviderContext,
        host: &str,
        login: &str,
        limit: Duration,
    ) -> Result<()> {
        Target::GitHub {
            host: Some(host.into()),
        }
        .switch_host(ctx, host, login, limit)
        .await
    }
}

#[async_trait]
impl ProviderAdapter for GhProvider {
    fn id(&self) -> &'static str {
        "gh"
    }
    fn binary_name(&self) -> &'static str {
        self.id()
    }
    fn default_method(&self) -> AuthMethod {
        AuthMethod::Device
    }
    fn supported_methods(&self) -> &'static [AuthMethod] {
        &[AuthMethod::Device]
    }
    fn supports_accounts(&self) -> bool {
        true
    }
    fn supports_account_switch(&self) -> bool {
        true
    }
    async fn status(&self, ctx: &ProviderContext, limit: Duration) -> Result<ProviderStatusReport> {
        Target::GitHub {
            host: selected_host(),
        }
        .status(ctx, limit, false)
        .await
    }
    async fn switch_account(
        &self,
        ctx: &ProviderContext,
        account: &str,
        limit: Duration,
    ) -> Result<()> {
        Target::GitHub {
            host: selected_host(),
        }
        .switch_account(ctx, account, limit)
        .await
    }
    async fn start_session(
        &self,
        _: AuthMethod,
        ctx: &ProviderContext,
        limit: Duration,
    ) -> Result<Box<dyn ActiveLogin>> {
        Target::GitHub {
            host: selected_host(),
        }
        .start(ctx, limit)
        .await
    }
}

type Output = Lines<BufReader<ChildStderr>>;

struct RestoreSelection {
    host: String,
    previous: String,
    selected: String,
}

struct DeviceLogin {
    child: Child,
    lines: Output,
    ctx: ProviderContext,
    target: Target,
    expected: Option<String>,
    restore: Option<RestoreSelection>,
    challenge: AuthChallenge,
}

#[async_trait]
impl ActiveLogin for DeviceLogin {
    fn challenge(&self) -> &AuthChallenge {
        &self.challenge
    }
    async fn run(
        mut self: Box<Self>,
        mut commands: mpsc::Receiver<LoginCommand>,
    ) -> Result<AccountInfo> {
        let (result, cancel_reply) = {
            let complete = async {
                let mut failure = None;
                let mut authenticated_login = None;
                while let Some(line) = self.lines.next_line().await? {
                    if let Some(error) = super::authorization_error(self.target.id(), &line) {
                        failure = Some(error);
                    }
                    // gh reports this identity after saving the credential and activating it.
                    if matches!(self.target, Target::GitHub { .. })
                        && self.expected.is_some()
                        && let Some(login) =
                            strip_ansi(&line).trim().strip_prefix("✓ Logged in as ")
                        && valid_login(login)
                    {
                        if let Some(restore) = &mut self.restore {
                            restore.selected = login.to_owned();
                        }
                        authenticated_login = Some(login.to_owned());
                    }
                }
                if !self.child.wait().await?.success() {
                    return Err(failure.unwrap_or_else(|| {
                        self.target.failed(
                            FailureReason::AuthorizationFailed,
                            "GitHub device authorization failed.",
                        )
                    }));
                }
                let mut verify_ctx = self.ctx.clone();
                verify_ctx.account = None;
                self.target
                    .status(&verify_ctx, Duration::from_secs(15), false)
                    .await?
                    .account
                    .filter(|account| {
                        self.expected.as_deref().is_none_or(|expected| {
                            authenticated_login
                                .as_deref()
                                .is_none_or(|name| name.eq_ignore_ascii_case(expected))
                                && account
                                    .login
                                    .as_deref()
                                    .is_some_and(|name| name.eq_ignore_ascii_case(expected))
                        })
                    })
                    .ok_or_else(|| {
                        self.target.failed(
                            FailureReason::VerificationFailed,
                            match self.target {
                                Target::GitHub { .. } => "GitHub sign-in could not be verified.",
                                Target::IssueTracker { .. } => {
                                    "Could not verify the Issue Tracker account and GitHub project scope."
                                }
                            },
                        )
                    })
            };
            tokio::pin!(complete);
            let mut cancel_reply = None;
            let result = loop {
                tokio::select! {
                    result = &mut complete => break result,
                    command = commands.recv() => match command {
                        Some(LoginCommand::Submit { reply, .. }) => {
                            let _ = reply.send(Err(AuthError::InvalidInput(
                                "Enter the code on GitHub, then wait.".into(),
                            )));
                        }
                        Some(LoginCommand::Cancel { reply }) => {
                            cancel_reply = Some(reply);
                            break Err(AuthError::Cancelled);
                        }
                        None => break Err(AuthError::Cancelled),
                    }
                }
            };
            (result, cancel_reply)
        };
        // Finish cleanup before acknowledging cancellation so the caller sees the restored account.
        super::stop_login(&mut self.child).await;
        let result = match result {
            Ok(account) => Ok(account),
            Err(err) => Err(self
                .target
                .restore_after_failure(&self.ctx, self.restore.as_ref(), err)
                .await),
        };
        if let Some(reply) = cancel_reply {
            let ack = match &result {
                Ok(_) | Err(AuthError::Cancelled) => Ok(()),
                Err(err) => Err(AuthError::from_detail(err.to_detail(None))),
            };
            let _ = reply.send(ack);
        }
        result
    }
}

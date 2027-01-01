//! Native web sign-ins. Each CLI owns authorization, persistence and account selection.
pub(crate) mod aws;
mod challenge;
mod status;
use super::{
    ActiveLogin, LoginCommand, ProviderAdapter, ProviderContext, strip_ansi,
    terminal::{StdinMode, Terminal},
};
use crate::{
    error::{AuthError, FailureReason, Result},
    protocol::{
        AccountInfo, AuthChallenge, AuthMethod, CredentialType, ExpectedInputKind,
        ProviderAuthState, ProviderStatusReport, SCHEMA_VERSION,
    },
};
use async_trait::async_trait;
use std::{process::Stdio, time::Duration};
use tokio::{
    process::{Child, Command},
    sync::mpsc,
    time::timeout,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tool {
    Gws,
    Gcloud,
    Docker,
    Npm,
    Vercel,
    Amp,
    Fly,
    Aws,
    Airlift,
    AndroidFleet,
}

impl Tool {
    fn fail(self, reason: FailureReason, message: &str) -> AuthError {
        AuthError::ProviderFailed {
            provider: self.id().into(),
            reason,
            message: message.into(),
        }
    }
    fn command(self, ctx: &ProviderContext) -> Command {
        let mut cmd = Command::new(&ctx.binary);
        ctx.apply_env(&mut cmd);
        cmd.kill_on_drop(true)
            .env("NO_COLOR", "1")
            .env("TERM", "dumb")
            .env_remove("AGENT_AUTH_NOOP_OPENER_LOG");
        match self {
            Self::Gcloud => {
                cmd.env("CLOUDSDK_CORE_DISABLE_FILE_LOGGING", "true")
                    .env("CLOUDSDK_CORE_DISABLE_USAGE_REPORTING", "true");
            }
            Self::Vercel => {
                cmd.env("CI", "1")
                    .env("FORCE_HYPERLINK", "0")
                    .env_remove("CURSOR_AGENT")
                    .env_remove("CURSOR_TRACE_ID");
            }
            Self::Npm => {
                cmd.env("npm_config_logs_max", "0")
                    .env("npm_config_update_notifier", "false");
            }
            Self::Fly => {
                cmd.env("FLY_NO_UPDATE_CHECK", "1");
            }
            Self::Aws => aws::command_env(ctx, &mut cmd),
            Self::Airlift => {
                if ctx.home.is_some() && !ctx.extra_env.contains_key("AIRLIFT_CONFIG") {
                    cmd.env_remove("AIRLIFT_CONFIG");
                }
                cmd.env("AGENT", "1");
            }
            Self::AndroidFleet => {
                cmd.env("AGENT", "1");
            }
            _ => {}
        }
        cmd
    }
    pub(crate) fn overrides(self, ctx: &ProviderContext) -> bool {
        let keys: &[&str] = match self {
            Self::Gws => &[
                "GOOGLE_WORKSPACE_CLI_TOKEN",
                "GOOGLE_WORKSPACE_CLI_CREDENTIALS_FILE",
            ],
            Self::Gcloud => &[
                "CLOUDSDK_AUTH_ACCESS_TOKEN",
                "CLOUDSDK_AUTH_ACCESS_TOKEN_FILE",
                "CLOUDSDK_AUTH_CREDENTIAL_FILE_OVERRIDE",
            ],
            Self::Vercel => &["VERCEL_TOKEN"],
            Self::Fly => &["FLY_API_TOKEN", "FLY_ACCESS_TOKEN"],
            Self::Amp => &["AMP_API_KEY"],
            Self::Npm => &["NPM_TOKEN", "NODE_AUTH_TOKEN"],
            Self::Docker => &["DOCKER_AUTH_CONFIG"],
            Self::Aws => &[
                "AWS_ACCESS_KEY_ID",
                "AWS_SECRET_ACCESS_KEY",
                "AWS_SESSION_TOKEN",
                "AWS_WEB_IDENTITY_TOKEN_FILE",
            ],
            Self::Airlift => &["AIRLIFT_TOKEN"],
            Self::AndroidFleet => &["ANDROID_FLEET_TOKEN"],
        };
        keys.iter().any(|k| {
            ctx.extra_env.get(*k).map_or_else(
                || std::env::var_os(k).is_some_and(|s| !s.is_empty()),
                |value| !value.is_empty(),
            )
        })
    }
    fn login(self, ctx: &ProviderContext) -> Result<Command> {
        if self.overrides(ctx) {
            return Err(self.fail(
                FailureReason::CredentialConflict,
                "An environment credential may override the saved account. Remove the override before signing in.",
            ));
        }
        let mut cmd = self.command(ctx);
        match self {
            Self::Gws => {
                cmd.args(["auth", "login"]);
                if let Ok(scopes) = std::env::var("AGENT_AUTH_GWS_SCOPES") {
                    if scopes.is_empty()
                        || !scopes.split(',').all(|s| {
                            s.strip_prefix("https://www.googleapis.com/auth/")
                                .is_some_and(|name| {
                                    !name.is_empty()
                                        && name.bytes().all(|b| {
                                            b.is_ascii_alphanumeric() || b"-._/".contains(&b)
                                        })
                                })
                        })
                    {
                        return Err(self.fail(
                            FailureReason::Configuration,
                            "Set AGENT_AUTH_GWS_SCOPES to comma-separated Google scope URLs.",
                        ));
                    }
                    cmd.arg("--scopes").arg(scopes);
                } else {
                    cmd.args(["--readonly", "--services", "gmail,calendar,drive"]);
                }
            }
            Self::Gcloud => {
                cmd.args(["auth", "login", "--no-launch-browser"]);
                if let Some(account) = &ctx.account {
                    cmd.arg("--force").arg(account);
                }
            }
            Self::Docker | Self::Vercel => {
                cmd.arg("login");
            }
            Self::Npm => {
                cmd.args([
                    "login",
                    "--auth-type=web",
                    "--browser=false",
                    "--registry=https://registry.npmjs.org/",
                ]);
            }
            Self::Amp => {
                cmd.args(["login", "--oauth"]);
            }
            Self::Fly => {
                cmd.args(["auth", "login"]);
            }
            Self::Aws => {
                cmd.args(["login", "--remote"]);
                if std::env::var_os("AWS_REGION").is_none()
                    && std::env::var_os("AWS_DEFAULT_REGION").is_none()
                    && !aws::config_has_region(ctx)
                {
                    cmd.args(["--region", "us-east-1"]);
                }
            }
            Self::Airlift | Self::AndroidFleet => {
                cmd.args(["login", "--no-browser"]);
            }
        }
        Ok(cmd)
    }
}

#[async_trait]
impl ProviderAdapter for Tool {
    fn id(&self) -> &'static str {
        match self {
            Self::Gws => "gws",
            Self::Gcloud => "gcloud",
            Self::Docker => "docker",
            Self::Npm => "npm",
            Self::Vercel => "vercel",
            Self::Amp => "amp",
            Self::Fly => "fly",
            Self::Aws => "aws",
            Self::Airlift => "airlift",
            Self::AndroidFleet => "android-fleet",
        }
    }
    fn binary_name(&self) -> &'static str {
        self.id()
    }
    fn default_method(&self) -> AuthMethod {
        self.supported_methods()[0]
    }
    fn supported_methods(&self) -> &'static [AuthMethod] {
        match self {
            Self::Docker | Self::Vercel | Self::Amp | Self::Airlift | Self::AndroidFleet => {
                &[AuthMethod::Device]
            }
            _ => &[AuthMethod::Oauth],
        }
    }
    fn supports_logout(&self) -> bool {
        matches!(self, Self::Aws | Self::Airlift | Self::AndroidFleet)
    }
    fn supports_accounts(&self) -> bool {
        matches!(self, Self::Gcloud | Self::Amp | Self::Aws | Self::Airlift)
    }
    fn supports_account_switch(&self) -> bool {
        matches!(self, Self::Gcloud | Self::Amp)
    }
    async fn status(&self, ctx: &ProviderContext, limit: Duration) -> Result<ProviderStatusReport> {
        if self.is_multi_account() {
            return timeout(limit, self.multi_status(ctx))
                .await
                .map_err(|_| AuthError::Timeout(format!("{} account check", self.id())))?;
        }
        let ctx = &self.profile_context(ctx)?;
        if ctx.account.is_some() && self.overrides(ctx) {
            return Err(self.fail(
                FailureReason::CredentialConflict,
                "Remove the environment credential override before selecting a stored account.",
            ));
        }
        let outcome = timeout(limit, self.account_status(ctx))
            .await
            .map_err(|_| AuthError::Timeout(format!("{} account check", self.id())))??;
        let (status, account, error) = match outcome {
            status::AccountStatus::Authenticated(account) => {
                (ProviderAuthState::Authenticated, Some(account), None)
            }
            status::AccountStatus::Unauthenticated(error) => {
                (ProviderAuthState::Unauthenticated, None, error)
            }
        };
        let active_profile = account
            .as_ref()
            .filter(|account| account.credential_type != CredentialType::EnvironmentToken)
            .and_then(|account| {
                account
                    .profile
                    .as_deref()
                    .or((self == &Self::Aws).then_some("default"))
            });
        let accounts = self.profile_accounts(ctx, active_profile)?;
        Ok(ProviderStatusReport {
            schema_version: SCHEMA_VERSION,
            provider: self.id().into(),
            status,
            account,
            accounts,
            error,
        })
    }
    async fn switch_account(
        &self,
        ctx: &ProviderContext,
        selector: &str,
        limit: Duration,
    ) -> Result<()> {
        if !self.supports_account_switch() {
            return Err(self.unsupported("switch"));
        }
        let accounts = self.account_list(ctx).await?;
        let target = self.select_tool_account(&accounts, selector)?.id.clone();
        let mut cmd = self.command(ctx);
        match self {
            Self::Gcloud => {
                cmd.args(["config", "set", "account", &target]);
            }
            Self::Amp => {
                cmd.args(["account", "switch", &target]);
            }
            _ => unreachable!(),
        }
        let out = timeout(limit, self.output(cmd))
            .await
            .map_err(|_| AuthError::Timeout(format!("{} account switch", self.id())))??;
        if !out.status.success() {
            return Err(self.fail(
                FailureReason::CommandFailed,
                "The CLI could not switch accounts. Check its native account selection.",
            ));
        }
        Ok(())
    }
    async fn logout(&self, ctx: &ProviderContext, limit: Duration) -> Result<()> {
        if !self.supports_logout() {
            return Err(self.unsupported("logout"));
        }
        if ctx.account.is_some() && !matches!(self, Self::Aws | Self::Airlift) {
            return Err(AuthError::InvalidInput(format!(
                "Provider {} does not support account selection for logout.",
                self.id()
            )));
        }
        let ctx = &self.profile_context(ctx)?;
        if self.overrides(ctx) {
            return Err(self.fail(
                FailureReason::CredentialConflict,
                "An environment credential may override the saved account. Remove the override before signing out.",
            ));
        }
        if *self == Self::Aws && !aws::uses_default_profile(ctx) {
            crate::dashboard::sync::scope_aws_lease_to_default(ctx)?;
        }
        let mut cmd = self.command(ctx);
        cmd.arg("logout");
        if *self == Self::AndroidFleet {
            // A fleet shares one sign-in, so ending it on the server would sign every machine out.
            cmd.arg("--local");
        }
        let out = timeout(limit, self.output(cmd))
            .await
            .map_err(|_| AuthError::Timeout(format!("{} logout", self.id())))??;
        if !out.status.success() {
            return Err(self.fail(
                FailureReason::CommandFailed,
                "Sign-out failed. Check the CLI setup and retry.",
            ));
        }
        if *self == Self::Aws {
            crate::dashboard::sync::clear_aws_lease(ctx)?;
        }
        Ok(())
    }
    async fn start_session(
        &self,
        _: AuthMethod,
        ctx: &ProviderContext,
        limit: Duration,
    ) -> Result<Box<dyn ActiveLogin>> {
        if ctx.account.is_some()
            && !matches!(self, Self::Gcloud | Self::Amp | Self::Aws | Self::Airlift)
        {
            return Err(AuthError::InvalidInput(format!(
                "Provider {} does not support account selection for login.",
                self.id()
            )));
        }
        let mut selected = self.profile_context(ctx)?;
        if self.is_multi_account()
            && let Some(selector) = ctx.account.as_deref()
        {
            let accounts = timeout(limit, self.account_list(ctx))
                .await
                .map_err(|_| AuthError::Timeout(format!("{} account list", self.id())))??;
            let canonical = self.select_tool_account(&accounts, selector)?.id.clone();
            if *self == Self::Amp {
                return Err(AuthError::InvalidInput(
                    "Amp sign-in adds the account chosen in the browser. Sign in, then switch accounts."
                        .into(),
                ));
            }
            selected.account = Some(canonical);
        }
        let ctx = &selected;
        let cmd = self.login(ctx)?;
        if *self == Self::Aws {
            // `aws login` refuses a profile that holds access keys, which is how a fleet lease
            // is stored. Keys the user configured are not a lease and stay in place.
            if aws::uses_default_profile(ctx) {
                crate::dashboard::sync::clear_aws_lease(ctx)?;
            } else {
                crate::dashboard::sync::scope_aws_lease_to_default(ctx)?;
            }
        }
        let stdin_mode = match self {
            Self::Docker | Self::Gcloud | Self::Fly => StdinMode::Pty,
            Self::Aws => StdinMode::Pipe,
            _ => StdinMode::Null,
        };
        let (term, mut child) = Terminal::spawn(cmd, self.id(), stdin_mode)
            .map_err(|e| super::launch_failed(self.id(), e))?;
        let result = timeout(limit, self.challenge(&term))
            .await
            .unwrap_or_else(|_| {
                Err(AuthError::Timeout(format!(
                    "{} authorization link",
                    self.id()
                )))
            });
        match result {
            Ok(challenge) => Ok(Box::new(Login {
                tool: *self,
                ctx: ctx.clone(),
                challenge,
                term,
                child,
            })),
            Err(e) => {
                super::stop_login(&mut child).await;
                Err(e)
            }
        }
    }
}

struct Login {
    tool: Tool,
    ctx: ProviderContext,
    challenge: AuthChallenge,
    term: Terminal,
    child: Child,
}
impl Login {
    async fn drive(&mut self, mut commands: mpsc::Receiver<LoginCommand>) -> Result<AccountInfo> {
        let mut text = String::new();
        let mut submitted = false;
        loop {
            tokio::select! {
                command = commands.recv() => match command {
                    Some(LoginCommand::Cancel { reply }) => {
                        let _ = reply.send(Ok(()));
                        return Err(AuthError::Cancelled);
                    }
                    None => return Err(AuthError::Cancelled),
                    Some(LoginCommand::Submit { input, reply }) => {
                        let result = if submitted {
                            Err(AuthError::InvalidInput("Already submitted. Wait for sign-in.".into()))
                        } else {
                            self.submit(&input).await
                        };
                        submitted |= result.is_ok();
                        let _ = reply.send(result);
                    }
                },
                more = self.term.read(&mut text) => {
                    if !more? {
                        break;
                    }
                    if text.len() > 32768 {
                        // Spinner progress must not exhaust the prompt buffer during a long approval.
                        text.clear();
                    }
                }
            }
        }
        if !self.child.wait().await?.success() {
            return Err(super::login_failed(self.tool.id(), &text));
        }
        let status = self.tool.status(&self.ctx, Duration::from_secs(20)).await?;
        status.account.ok_or_else(|| {
            self.tool.fail(
            FailureReason::VerificationFailed,
            "The CLI finished but no signed-in account could be confirmed. Check native status.",
        )
        })
    }
    async fn submit(&self, value: &str) -> Result<()> {
        match self.challenge.expected_input.kind {
            ExpectedInputKind::CallbackUrlOptional => {
                challenge::callback(&self.challenge, value).await
            }
            ExpectedInputKind::Code
                if !value.is_empty()
                    && value.len() <= 16384
                    && value.bytes().all(|b| b.is_ascii_graphic()) =>
            {
                self.term.send_line(value).await
            }
            _ => Err(AuthError::InvalidInput(
                self.challenge.expected_input.prompt.clone(),
            )),
        }
    }
}

#[async_trait]
impl ActiveLogin for Login {
    fn challenge(&self) -> &AuthChallenge {
        &self.challenge
    }
    async fn run(
        mut self: Box<Self>,
        commands: mpsc::Receiver<LoginCommand>,
    ) -> Result<AccountInfo> {
        let result = self.drive(commands).await;
        super::stop_login(&mut self.child).await;
        result
    }
}

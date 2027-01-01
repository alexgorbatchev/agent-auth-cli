use super::{
    ActiveLogin, AuthMethod, ProviderAdapter, ProviderContext, ProviderStatusReport, Target,
};
use crate::{
    error::{AuthError, FailureReason, Result},
    process,
};
use async_trait::async_trait;
use cli_command_kit::Mode;
use std::{
    env, fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::Duration,
};

pub struct IssueTrackerProvider;

// Match Issue Tracker's login selection without reading any GitHub credentials
// or requiring a tracker repository to have been set up yet.
fn target(ctx: &ProviderContext) -> Result<Target> {
    let invalid = || AuthError::ProviderFailed {
        provider: IssueTrackerProvider.id().into(),
        reason: FailureReason::Configuration,
        message: "Cannot read the Issue Tracker account settings. Check its configuration.".into(),
    };
    let variable = |name| env::var(name).ok().filter(|value| !value.is_empty());
    let config = ctx
        .home
        .as_ref()
        .map(|home| home.join(".config"))
        .or_else(|| variable("XDG_CONFIG_HOME").map(PathBuf::from))
        .or_else(|| variable("HOME").map(|home| PathBuf::from(home).join(".config")))
        .ok_or_else(invalid)?;
    let settings = match fs::read_to_string(config.join("issue-tracker/config.toml")) {
        Ok(text) => text.parse::<toml::Table>().map_err(|_| invalid())?,
        Err(err) if err.kind() == ErrorKind::NotFound => toml::Table::new(),
        Err(_) => return Err(invalid()),
    };
    let mut account = None;
    let mut agent = None;
    for (key, value) in settings {
        let setting = match key.to_ascii_lowercase().as_str() {
            "account" => &mut account,
            "agent_account" => &mut agent,
            _ => continue,
        };
        let toml::Value::String(login) = value else {
            return Err(invalid());
        };
        *setting = (!login.is_empty()).then_some(login);
    }
    let account = variable("ISSUE_TRACKER_ACCOUNT").or(account);
    let agent = variable("ISSUE_TRACKER_AGENT_ACCOUNT").or(agent);
    Ok(Target::IssueTracker {
        account: if Mode::from_env() == Mode::Agent {
            agent.or(account)
        } else {
            account
        },
    })
}

impl IssueTrackerProvider {
    pub(crate) fn follows_active_account(ctx: &ProviderContext) -> bool {
        matches!(target(ctx), Ok(Target::IssueTracker { account: None }))
    }
}

#[async_trait]
impl ProviderAdapter for IssueTrackerProvider {
    fn id(&self) -> &'static str {
        "issue-tracker"
    }
    fn aliases(&self) -> &'static [&'static str] {
        &["issue-tracker-cli"]
    }
    fn binary_name(&self) -> &'static str {
        "gh"
    }
    fn require_binary(&self, explicit: Option<&Path>) -> Result<PathBuf> {
        // Issue Tracker delegates authorization to gh. An explicit override
        // names that helper, just as it does for the GitHub provider.
        if explicit.is_none() {
            process::require_binary(self.id(), None, self.id())?;
        }
        process::require_binary(self.id(), explicit, self.binary_name())
    }
    fn default_method(&self) -> AuthMethod {
        AuthMethod::Device
    }
    fn supported_methods(&self) -> &'static [AuthMethod] {
        &[AuthMethod::Device]
    }
    async fn status(&self, ctx: &ProviderContext, limit: Duration) -> Result<ProviderStatusReport> {
        target(ctx)?.status(ctx, limit, false).await
    }
    async fn start_session(
        &self,
        _: AuthMethod,
        ctx: &ProviderContext,
        limit: Duration,
    ) -> Result<Box<dyn ActiveLogin>> {
        target(ctx)?.start(ctx, limit).await
    }
}

//! Atlassian Teamwork Graph CLI. Only the native CLI sees or stores credentials.
use super::{ActiveLogin, LoginCommand, ProviderAdapter, ProviderContext, strip_ansi};
use crate::{
    error::{AuthError, FailureReason, Result},
    protocol::{
        AccountIdentity, AccountInfo, AuthChallenge, AuthMethod, CredentialType, ExpectedInput,
        ExpectedInputKind, ProviderAccount, ProviderAuthState, ProviderStatusReport,
        SCHEMA_VERSION,
    },
};
use async_trait::async_trait;
use serde_json::Value;
use std::{process::Stdio, time::Duration};
use tokio::{
    process::{Child, Command},
    sync::mpsc,
    time::timeout,
};

pub struct TwgProvider;

fn failed(reason: FailureReason, message: &str) -> AuthError {
    AuthError::ProviderFailed {
        reason,
        provider: "twg".into(),
        message: message.into(),
    }
}

fn setting(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

fn environment_token() -> bool {
    ["TWG_TOKEN", "TWG_OAUTH_ACCESS_TOKEN"]
        .iter()
        .any(|k| setting(k).is_some())
}

fn selected_profile(ctx: &ProviderContext) -> Option<String> {
    if let Some(account) = &ctx.account {
        return Some(account.clone());
    }
    if let Some(profile) = ctx.extra_env.get("TWG_PROFILE") {
        return (!profile.trim().is_empty()).then(|| profile.clone());
    }
    setting("TWG_PROFILE")
}

fn valid_new_profile(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.eq_ignore_ascii_case("default")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn command(ctx: &ProviderContext, verb: &str) -> Result<Command> {
    // TWG 1.6 routes whoami by site but logout only by profile or default.
    if verb == "logout" && setting("TWG_SITE").is_some() && selected_profile(ctx).is_none() {
        return Err(failed(
            FailureReason::Configuration,
            "Set TWG_PROFILE before signing out. A site alone cannot select the profile to remove.",
        ));
    }
    // An environment credential can mask the stored profile after login or logout.
    if verb != "whoami" && environment_token() {
        return Err(failed(
            FailureReason::CredentialConflict,
            "Unset the Atlassian environment token before changing saved credentials.",
        ));
    }
    let mut selected;
    let ctx = if let Some(account) = &ctx.account {
        selected = ctx.clone();
        selected
            .extra_env
            .insert("TWG_PROFILE".into(), account.clone());
        &selected
    } else {
        ctx
    };
    let mut cmd = Command::new(&ctx.binary);
    ctx.apply_env(&mut cmd);
    cmd.arg(verb)
        .kill_on_drop(true)
        .env_remove("TWG_AGENT_DEFAULTS")
        .env_remove("AGENT_AUTH_NOOP_OPENER_LOG")
        .env("NO_COLOR", "1");
    // Login distinguishes explicit site selection from a default in the environment.
    let profile = selected_profile(ctx);
    for (value, flag) in [(setting("TWG_SITE"), "--site"), (profile, "--profile")] {
        if let Some(value) = value {
            if value.starts_with('-')
                || value.len() > 255
                || value
                    .chars()
                    .any(|c| c.is_whitespace() || c.is_control() || "/?#@".contains(c))
            {
                return Err(failed(
                    FailureReason::Configuration,
                    "Check TWG_SITE and TWG_PROFILE. Use a site hostname and a saved profile name.",
                ));
            }
            cmd.arg(flag).arg(value);
        }
    }
    Ok(cmd)
}

fn profile_rows(value: &Value) -> Option<&Vec<Value>> {
    let candidates = [
        &value["profiles"],
        &value["data"]["profiles"],
        &value["items"],
        &value["data"]["items"],
    ];
    candidates
        .into_iter()
        .find_map(Value::as_array)
        .or_else(|| value.as_array())
}

async fn account_list(ctx: &ProviderContext, limit: Duration) -> Result<Vec<ProviderAccount>> {
    let mut cmd = Command::new(&ctx.binary);
    ctx.apply_env(&mut cmd);
    cmd.args([
        "auth",
        "profile",
        "list",
        "--output",
        "json",
        "--output-summary",
        "none",
    ])
    .stdin(Stdio::null())
    .stderr(Stdio::null())
    .kill_on_drop(true)
    .env_remove("TWG_AGENT_DEFAULTS")
    .env_remove("TWG_PROFILE")
    .env_remove("TWG_SITE");
    let child = cmd
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| super::launch_failed("twg", e))?;
    let out = timeout(limit, child.wait_with_output())
        .await
        .map_err(|_| AuthError::Timeout("Atlassian profile list".into()))??;
    let invalid = || {
        failed(
            FailureReason::InvalidResponse,
            "Cannot verify Atlassian profiles. Check TWG CLI, connectivity and site.",
        )
    };
    let value: Value = serde_json::from_slice(&out.stdout).map_err(|_| invalid())?;
    if !out.status.success() || value["ok"] == false {
        return Err(invalid());
    }
    let rows = profile_rows(&value).ok_or_else(invalid)?;
    let mut accounts = Vec::new();
    for row in rows {
        let Some(name) = ["name", "profile", "id"]
            .iter()
            .find_map(|key| row[*key].as_str())
            .filter(|name| !name.is_empty())
        else {
            continue;
        };
        let mut account = AccountInfo {
            profile: Some(name.to_owned()),
            host: ["site", "host", "hostname"]
                .iter()
                .find_map(|key| row[*key].as_str())
                .map(str::to_owned),
            credential_type: CredentialType::StoredToken,
            auth_method: Some("Atlassian TWG".into()),
            ..Default::default()
        };
        if let Some(identity) = ["email", "accountId", "account", "user"]
            .iter()
            .find_map(|key| row[*key].as_str())
            .and_then(|value| {
                if value.contains('@') && !value.chars().any(char::is_whitespace) {
                    Some(AccountIdentity::Email(value.into()))
                } else if !value.is_empty()
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b":-_".contains(&b))
                {
                    Some(AccountIdentity::AccountId(value.into()))
                } else {
                    None
                }
            })
        {
            account = account.with_identity(identity);
        }
        let active = ["default", "isDefault", "is_default", "active"]
            .iter()
            .any(|key| row[*key] == true);
        accounts.push(ProviderAccount {
            id: name.to_owned(),
            account,
            active,
        });
    }
    Ok(accounts)
}

async fn report(ctx: &ProviderContext, verb: &str, limit: Duration) -> Result<Value> {
    let mut cmd = command(ctx, verb)?;
    cmd.args(["--output", "json", "--output-summary", "none"])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    let child = cmd
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| super::launch_failed("twg", e))?;
    let out = timeout(limit, child.wait_with_output())
        .await
        .map_err(|_| AuthError::Timeout("Atlassian request".into()))??;
    let invalid = || {
        failed(
            FailureReason::InvalidResponse,
            "Cannot verify Atlassian response. Check TWG CLI, connectivity, site and profile.",
        )
    };
    let json: Value = serde_json::from_slice(&out.stdout).map_err(|_| invalid())?;
    if !out.status.success() || json["ok"] == false {
        return match json["error"]["code"].as_str() {
            Some("AUTH_REQUIRED" | "AUTH_PROFILE_MISSING") if verb == "whoami" => Ok(Value::Null),
            _ => Err(failed(
                FailureReason::CommandFailed,
                "Atlassian command failed. Check connectivity, site and profile.",
            )),
        };
    }
    if json["command"]
        != if verb == "whoami" {
            "user.get"
        } else {
            "logout"
        }
    {
        return Err(invalid());
    }
    Ok(json)
}

use super::terminal::Terminal;

impl Terminal {
    async fn challenge(&self) -> Result<AuthChallenge> {
        let mut text = String::new();
        while self.read(&mut text).await? {
            let plain = strip_ansi(&text);
            // The prompt has no trailing newline and may span several reads.
            if plain.contains("Open in browser?") {
                let field = |prefix: &str| {
                    plain
                        .lines()
                        .find_map(|l| l.trim().strip_prefix(prefix).map(str::trim))
                };
                let invalid = || {
                    failed(
                        FailureReason::InvalidResponse,
                        "Unexpected Atlassian activation address or device code.",
                    )
                };
                let code = field("Code:")
                    .filter(|s| super::valid_device_code(s))
                    .ok_or_else(invalid)?;
                let base = "https://auth.atlassian.com/oauth/activate";
                let url = field("Visit:").ok_or_else(invalid)?;
                if url != base && url != format!("{base}?user_code={code}") {
                    return Err(invalid());
                }
                self.send_line("n").await?;
                return Ok(AuthChallenge {
                    auth_url: url.into(),
                    user_code: Some(code.into()),
                    callback_origin: None,
                    expected_input: ExpectedInput {
                        kind: ExpectedInputKind::None,
                        required: false,
                        prompt:
                            "Confirm this code on Atlassian, approve access and wait for sign-in."
                                .into(),
                    },
                });
            }
        }
        Err(failed(
            FailureReason::AuthorizationFailed,
            "Atlassian did not start device login. Check TWG setup, current sign-in, site and profile.",
        ))
    }
}

#[async_trait]
impl ProviderAdapter for TwgProvider {
    fn id(&self) -> &'static str {
        "twg"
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
    fn supports_logout(&self) -> bool {
        true
    }
    fn supports_accounts(&self) -> bool {
        true
    }

    async fn status(&self, ctx: &ProviderContext, limit: Duration) -> Result<ProviderStatusReport> {
        if ctx.account.is_some() && environment_token() {
            return Err(failed(
                FailureReason::CredentialConflict,
                "Unset the Atlassian environment token before selecting a stored profile.",
            ));
        }
        let accounts = account_list(ctx, limit).await;
        let mut selected = ctx.clone();
        let accounts = if let Some(selector) = ctx.account.as_deref() {
            let accounts = accounts?;
            selected.account = Some(super::select_account(&accounts, selector)?.id.clone());
            accounts
        } else {
            accounts.unwrap_or_default()
        };
        let ctx = &selected;
        let result = report(ctx, "whoami", limit).await?;
        let mut profile = selected_profile(ctx);
        let site = setting("TWG_SITE");
        let environment = environment_token();
        let site_selected = site.is_some() && profile.is_none();
        let mut accounts = accounts;
        for account in &mut accounts {
            if environment || site_selected {
                account.active = false;
            } else if let Some(profile) = profile.as_deref()
                && !profile.eq_ignore_ascii_case("default")
            {
                account.active = account.id == profile;
            }
        }
        let mut status = ProviderStatusReport {
            schema_version: SCHEMA_VERSION,
            provider: self.id().into(),
            status: ProviderAuthState::Unauthenticated,
            account: None,
            accounts,
            error: None,
        };
        if !result.is_null() {
            let field = |key: &str| {
                result["data"][key].as_str().filter(|s| {
                    !s.is_empty()
                        && s.len() <= 254
                        && !s.chars().any(char::is_whitespace)
                        && !s.chars().any(char::is_control)
                })
            };
            let email = field("email").filter(|s| s.contains('@'));
            let id = field("accountId").filter(|s| {
                s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b":-_".contains(&b))
            });
            let identity = email
                .map(|email| AccountIdentity::Email(email.into()))
                .or_else(|| id.map(|id| AccountIdentity::AccountId(id.into())))
                .ok_or_else(|| {
                    failed(
                        FailureReason::InvalidResponse,
                        "Atlassian did not return an account identity.",
                    )
                })?;
            if let Some(site) = site.as_deref().filter(|_| site_selected && !environment) {
                let mut matches = status.accounts.iter_mut().filter(|row| {
                    row.account
                        .host
                        .as_deref()
                        .is_some_and(|host| host.eq_ignore_ascii_case(site))
                        && match row.account.identity.as_ref() {
                            Some(AccountIdentity::Email(saved)) => {
                                email.is_some_and(|email| email.eq_ignore_ascii_case(saved))
                            }
                            Some(AccountIdentity::AccountId(saved)) => id == Some(saved.as_str()),
                            _ => false,
                        }
                });
                if let Some(row) = matches.next()
                    && matches.next().is_none()
                {
                    row.active = true;
                    profile = Some(row.id.clone());
                }
            }
            status.status = ProviderAuthState::Authenticated;
            status.account = Some(
                AccountInfo {
                    host: site,
                    profile,
                    credential_type: if environment {
                        CredentialType::EnvironmentToken
                    } else {
                        CredentialType::StoredToken
                    },
                    auth_method: Some("Atlassian TWG".into()),
                    ..Default::default()
                }
                .with_identity(identity),
            );
        }
        Ok(status)
    }

    async fn logout(&self, ctx: &ProviderContext, limit: Duration) -> Result<()> {
        let mut selected = ctx.clone();
        if let Some(selector) = ctx.account.as_deref() {
            let accounts = account_list(ctx, limit).await?;
            selected.account = Some(super::select_account(&accounts, selector)?.id.clone());
        }
        let result = report(&selected, "logout", limit).await?;
        if result["success"] != true
            || result["delegated"] == true
            || !(result["credentialsCleared"] == true || result["nothingToRemove"] == true)
        {
            return Err(failed(
                FailureReason::CommandFailed,
                "TWG could not remove the selected Atlassian profile.",
            ));
        }
        Ok(())
    }

    async fn start_session(
        &self,
        _: AuthMethod,
        ctx: &ProviderContext,
        limit: Duration,
    ) -> Result<Box<dyn ActiveLogin>> {
        let mut selected = ctx.clone();
        let mut new_profile = None;
        if let Some(name) = ctx.account.as_deref() {
            let accounts = account_list(ctx, limit).await?;
            if let Ok(existing) = super::select_account(&accounts, name) {
                selected.account = Some(existing.id.clone());
            } else if valid_new_profile(name) {
                // A new name creates another native TWG login profile.
                selected.account = None;
                selected
                    .extra_env
                    .insert("TWG_PROFILE".into(), String::new());
                new_profile = Some(name.to_owned());
            } else {
                return Err(AuthError::InvalidInput(format!(
                    "Profile {name:?} is not stored and is not a valid new profile name."
                )));
            }
        }
        let mut cmd = command(&selected, "login")?;
        if let Some(name) = &new_profile {
            cmd.arg("--new-profile").arg(name);
        } else if selected.account.is_some() {
            cmd.arg("--force");
        }
        cmd.args(["--oauth", "--output", "text"])
            .env("TWG_PLAIN_TUI", "1");
        if let Some(name) = new_profile {
            selected.account = Some(name);
        }
        let (term, mut child) = Terminal::spawn(cmd, "twg", super::terminal::StdinMode::Pty)
            .map_err(|e| super::launch_failed("twg", e))?;
        match timeout(limit, term.challenge()).await.unwrap_or_else(|_| {
            Err(AuthError::Timeout(
                "Atlassian device authorization. Check TWG setup and consent.".into(),
            ))
        }) {
            Ok(challenge) => Ok(Box::new(Login {
                ctx: selected,
                term,
                child,
                challenge,
            })),
            Err(e) => {
                super::stop_login(&mut child).await;
                Err(e)
            }
        }
    }
}

struct Login {
    ctx: ProviderContext,
    term: Terminal,
    child: Child,
    challenge: AuthChallenge,
}

impl Login {
    async fn complete(&mut self) -> Result<AccountInfo> {
        let mut text = String::new();
        while self.term.read(&mut text).await? {
            let plain = strip_ansi(&text);
            if plain.contains("Select your default site") || plain.contains("Site prefix") {
                return Err(failed(
                    FailureReason::Configuration,
                    "Set TWG_SITE on this machine and sign in again.",
                ));
            }
            if plain.contains("Authentication was denied") {
                return Err(failed(
                    FailureReason::AccessDenied,
                    "Atlassian access was denied.",
                ));
            }
            if plain.contains("device code has expired") || plain.contains("Login timed out") {
                return Err(failed(
                    FailureReason::CodeExpired,
                    "Atlassian device code expired. Start a new sign-in.",
                ));
            }
        }
        if !self.child.wait().await?.success() {
            return Err(failed(
                FailureReason::AuthorizationFailed,
                "Atlassian device authorization failed.",
            ));
        }
        TwgProvider
            .status(&self.ctx, Duration::from_secs(15))
            .await?
            .account
            .ok_or_else(|| {
                failed(
                    FailureReason::VerificationFailed,
                    "Atlassian sign-in could not be verified.",
                )
            })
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
        let result = super::finish_login(
            commands,
            self.complete(),
            "Approve the code on Atlassian, then wait.",
        )
        .await;
        super::stop_login(&mut self.child).await;
        result
    }
}

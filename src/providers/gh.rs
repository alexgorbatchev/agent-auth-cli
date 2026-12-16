use super::{ActiveLogin, LoginCommand, ProviderAdapter, ProviderContext, strip_ansi, take_pipe};
use crate::{
    error::{AuthError, FailureReason, Result},
    process,
    protocol::{
        AccountIdentity, AccountInfo, AuthChallenge, AuthMethod, CredentialType, ExpectedInput,
        ExpectedInputKind, ProviderAuthState, ProviderStatusReport, SCHEMA_VERSION,
    },
};
use async_trait::async_trait;
use serde_json::Value;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader, Lines},
    process::{Child, ChildStderr, Command},
    sync::mpsc,
    time::timeout,
};

pub struct GhProvider;

fn failed(reason: FailureReason, message: &str) -> AuthError {
    AuthError::ProviderFailed {
        reason,
        provider: "gh".into(),
        message: message.into(),
    }
}

fn command(ctx: &ProviderContext) -> Command {
    let mut cmd = Command::new(&ctx.binary);
    ctx.apply_env(&mut cmd);
    cmd.env("GH_BROWSER", ctx.sandbox.browser_bin())
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1")
        .env_remove("GH_DEBUG")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    cmd
}

fn selected_host() -> Option<String> {
    std::env::var("GH_HOST")
        .ok()
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
}

fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
}

fn signed_out() -> ProviderStatusReport {
    ProviderStatusReport {
        schema_version: SCHEMA_VERSION,
        provider: "gh".into(),
        status: ProviderAuthState::Unauthenticated,
        account: None,
        error: None,
    }
}

// gh exits successfully even for failed checks in JSON mode. Never relay its
// token, source path, arbitrary error strings, or inactive account details.
fn parse_status(raw: &[u8], selected: Option<&str>) -> Result<ProviderStatusReport> {
    let invalid = || {
        failed(
            FailureReason::InvalidResponse,
            "Unexpected GitHub CLI status response.",
        )
    };
    let data: Value = serde_json::from_slice(raw).map_err(|_| invalid())?;
    let hosts = data["hosts"].as_object().ok_or_else(invalid)?;
    let host = selected
        .or_else(|| {
            if hosts.len() == 1 {
                hosts.keys().next().map(String::as_str)
            } else {
                None
            }
        })
        .unwrap_or("github.com");
    if !valid_host(host) {
        return Err(invalid());
    }
    let Some(entries) = hosts.get(host) else {
        return Ok(signed_out());
    };
    let Some(entry) = entries
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .find(|e| e["active"] == true)
    else {
        return Ok(signed_out());
    };
    let source = entry["tokenSource"].as_str().filter(|s| !s.is_empty());
    let env = source.is_some_and(|s| s.ends_with("_TOKEN"));
    match entry["state"].as_str() {
        Some("success") => {}
        Some("timeout") => return Err(AuthError::Timeout("GitHub did not respond".into())),
        Some("error" | "refresh_expired") => {
            let error = entry["error"]
                .as_str()
                .unwrap_or_default()
                .to_ascii_lowercase();
            if entry["state"] == "refresh_expired"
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
                return Err(failed(
                    FailureReason::CredentialsRejected,
                    if env {
                        "GitHub rejected the environment token. Update or unset it."
                    } else {
                        "GitHub rejected the stored credentials. Sign in again."
                    },
                ));
            }
            return Err(failed(
                FailureReason::VerificationFailed,
                "Cannot verify GitHub access. Check connectivity and host configuration.",
            ));
        }
        _ => return Err(invalid()),
    }
    let login = entry["login"]
        .as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 100
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        })
        .ok_or_else(invalid)?;
    Ok(ProviderStatusReport {
        status: ProviderAuthState::Authenticated,
        account: Some(
            AccountInfo {
                credential_type: match source {
                    None => CredentialType::Unknown,
                    Some(_) if env => CredentialType::EnvironmentToken,
                    Some(_) => CredentialType::StoredToken,
                },
                host: Some(host.into()),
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
            .with_identity(AccountIdentity::Login(login.into())),
        ),
        ..signed_out()
    })
}

async fn status(
    ctx: &ProviderContext,
    host: Option<&str>,
    limit: Duration,
) -> Result<ProviderStatusReport> {
    let mut cmd = command(ctx);
    cmd.args([
        "auth",
        "status",
        "--active",
        "--json",
        "hosts",
        "--no-refresh",
    ])
    .stderr(Stdio::null());
    if let Some(host) = host {
        cmd.args(["--hostname", host]);
    }
    let child = cmd
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| super::launch_failed("gh", e))?;
    let out = timeout(limit, child.wait_with_output())
        .await
        .map_err(|_| AuthError::Timeout("GitHub status check".into()))??;
    if !out.status.success() {
        return Err(failed(
            FailureReason::CommandFailed,
            "GitHub CLI status failed. Check configuration and support for --active, --json and --no-refresh.",
        ));
    }
    parse_status(&out.stdout, host)
}

type Output = Lines<BufReader<ChildStderr>>;

async fn challenge(lines: &mut Output, selected: Option<&str>) -> Result<(String, String, String)> {
    let mut code = None;
    let mut page = None;
    while let Some(line) = lines.next_line().await? {
        let text = strip_ansi(&line);
        if text.contains("environment variable is being used for authentication") {
            return Err(failed(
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
        if let Some((_, value)) = text.split_once("Open this URL to continue in your web browser:")
        {
            let value = value.trim();
            let host = value
                .strip_prefix("https://")
                .and_then(|s| s.strip_suffix("/login/device"))
                .filter(|s| valid_host(s) && selected.is_none_or(|h| h.eq_ignore_ascii_case(s)))
                .ok_or_else(|| {
                    failed(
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
    Err(failed(
        FailureReason::AuthorizationFailed,
        "GitHub CLI exited before device authorization. Check connectivity and host support.",
    ))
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
    async fn status(&self, ctx: &ProviderContext, limit: Duration) -> Result<ProviderStatusReport> {
        status(ctx, selected_host().as_deref(), limit).await
    }
    async fn start_session(
        &self,
        _: AuthMethod,
        ctx: &ProviderContext,
        limit: Duration,
    ) -> Result<Box<dyn ActiveLogin>> {
        let mut cmd = command(ctx);
        cmd.args(["auth", "login", "--web", "--skip-ssh-key"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        process::configure_process_group(&mut cmd);
        let mut child = cmd.spawn().map_err(|e| super::launch_failed("gh", e))?;
        let mut lines = BufReader::new(take_pipe(child.stderr.take(), "gh stderr")?).lines();
        let result = timeout(limit, challenge(&mut lines, selected_host().as_deref()))
            .await
            .unwrap_or_else(|_| Err(AuthError::Timeout("GitHub device authorization".into())));
        let (code, url, host) = match result {
            Ok(r) => r,
            Err(err) => {
                super::stop_login(&mut child).await;
                return Err(err);
            }
        };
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
            host,
            challenge,
        }))
    }
}

struct DeviceLogin {
    child: Child,
    lines: Output,
    ctx: ProviderContext,
    host: String,
    challenge: AuthChallenge,
}

#[async_trait]
impl ActiveLogin for DeviceLogin {
    fn challenge(&self) -> &AuthChallenge {
        &self.challenge
    }
    async fn run(
        mut self: Box<Self>,
        commands: mpsc::Receiver<LoginCommand>,
    ) -> Result<AccountInfo> {
        let result = {
            let complete = async {
                let mut failure = None;
                while let Some(line) = self.lines.next_line().await? {
                    if let Some(error) = super::authorization_error("gh", &line) {
                        failure = Some(error);
                    }
                }
                if !self.child.wait().await?.success() {
                    return Err(failure.unwrap_or_else(|| {
                        failed(
                            FailureReason::AuthorizationFailed,
                            "GitHub device authorization failed.",
                        )
                    }));
                }
                status(&self.ctx, Some(&self.host), Duration::from_secs(15))
                    .await?
                    .account
                    .ok_or_else(|| {
                        failed(
                            FailureReason::VerificationFailed,
                            "GitHub sign-in could not be verified.",
                        )
                    })
            };
            super::finish_login(commands, complete, "Enter the code on GitHub, then wait.").await
        };
        super::stop_login(&mut self.child).await;
        result
    }
}

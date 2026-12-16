//! Atlassian Teamwork Graph CLI. Only the native CLI sees or stores credentials.
use super::{ActiveLogin, LoginCommand, ProviderAdapter, ProviderContext, strip_ansi};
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
use std::{
    fs::File,
    io::{self, Read, Write},
    os::fd::{AsRawFd, FromRawFd},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{Interest, unix::AsyncFd},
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

fn command(ctx: &ProviderContext, verb: &str) -> Result<Command> {
    // TWG 1.6 routes whoami by site but logout only by profile or default.
    if verb == "logout" && setting("TWG_SITE").is_some() && setting("TWG_PROFILE").is_none() {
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
    let mut cmd = Command::new(&ctx.binary);
    ctx.apply_env(&mut cmd);
    cmd.arg(verb)
        .kill_on_drop(true)
        .env_remove("TWG_AGENT_DEFAULTS")
        .env_remove("AGENT_AUTH_NOOP_OPENER_LOG")
        .env("NO_COLOR", "1");
    // Login distinguishes explicit site selection from a default in the environment.
    for (key, flag) in [("TWG_SITE", "--site"), ("TWG_PROFILE", "--profile")] {
        if let Some(value) = setting(key) {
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

// TWG requires an interactive terminal even when the browser prompt is declined.
// Keep all three streams on a private PTY so no prompt reaches the parent terminal.
struct Terminal(AsyncFd<File>);

impl Terminal {
    fn spawn(mut cmd: Command) -> io::Result<(Self, Child)> {
        let (mut master, mut slave) = (-1, -1);
        // SAFETY: openpty fills both descriptors on success. Optional arguments are null.
        if unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: both fresh descriptors are now exclusively owned by these files.
        let (master, slave) = unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) };
        // SAFETY: fcntl operates on the live PTY master. Its descriptor must not
        // survive exec, and AsyncFd needs nonblocking I/O.
        unsafe {
            if libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) < 0
                || libc::fcntl(slave.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) < 0
                || libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) < 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        // SAFETY: AsyncFd owns this File exclusively until deregistration.
        let term = Self(unsafe { AsyncFd::register(master) }?);
        cmd.stdin(slave.try_clone()?)
            .stdout(slave.try_clone()?)
            .stderr(slave);
        process::configure_detached_session(&mut cmd);
        // SAFETY: after setsid the only operation before exec is the controlling
        // terminal ioctl on the child's stdin, already redirected to the slave.
        unsafe {
            cmd.pre_exec(|| {
                if libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok((term, cmd.spawn()?))
    }

    async fn read(&self, text: &mut String) -> Result<bool> {
        let mut buf = [0; 2048];
        match self
            .0
            .async_io(Interest::READABLE, |mut f| f.read(&mut buf))
            .await
        {
            Ok(0) => Ok(false),
            // Linux returns EIO when the last slave closes. macOS returns EOF.
            Err(e) if e.raw_os_error() == Some(libc::EIO) => Ok(false),
            Err(e) => Err(e.into()),
            Ok(n) => {
                text.push_str(&String::from_utf8_lossy(&buf[..n]));
                if text.len() > 65536 {
                    return Err(failed(
                        FailureReason::InvalidResponse,
                        "Unexpected volume of Atlassian login output.",
                    ));
                }
                Ok(true)
            }
        }
    }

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
                self.0
                    .async_io(Interest::WRITABLE, |mut f| f.write_all(b"n\n"))
                    .await?;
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

    async fn status(&self, ctx: &ProviderContext, limit: Duration) -> Result<ProviderStatusReport> {
        let result = report(ctx, "whoami", limit).await?;
        let mut status = ProviderStatusReport {
            schema_version: SCHEMA_VERSION,
            provider: self.id().into(),
            status: ProviderAuthState::Unauthenticated,
            account: None,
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
            status.status = ProviderAuthState::Authenticated;
            status.account = Some(
                AccountInfo {
                    host: setting("TWG_SITE"),
                    profile: setting("TWG_PROFILE"),
                    credential_type: if environment_token() {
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
        let result = report(ctx, "logout", limit).await?;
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
        let mut cmd = command(ctx, "login")?;
        cmd.args(["--oauth", "--output", "text"])
            .env("TWG_PLAIN_TUI", "1");
        let (term, mut child) = Terminal::spawn(cmd).map_err(|e| super::launch_failed("twg", e))?;
        match timeout(limit, term.challenge()).await.unwrap_or_else(|_| {
            Err(AuthError::Timeout(
                "Atlassian device authorization. Check TWG setup and consent.".into(),
            ))
        }) {
            Ok(challenge) => Ok(Box::new(Login {
                ctx: ctx.clone(),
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

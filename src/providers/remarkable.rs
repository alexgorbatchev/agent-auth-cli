use super::{ActiveLogin, LoginCommand, ProviderAdapter, ProviderContext};
use crate::{
    error::{AuthError, Result},
    protocol::{
        AccountInfo, AuthChallenge, AuthMethod, ExpectedInput, ExpectedInputKind,
        ProviderAuthState, ProviderStatusReport, SCHEMA_VERSION,
    },
};
use async_trait::async_trait;
use std::{process::Stdio, time::Duration};
use tokio::{process::Command, sync::mpsc};

pub struct RemarkableProvider;

fn failed(message: &str) -> AuthError {
    AuthError::ProviderFailed {
        provider: "remarkable".into(),
        message: message.into(),
    }
}

// Native status checks cloud access, not just the presence of a local file.
// No output from either command is safe to forward.
async fn auth(ctx: &ProviderContext, args: &[&str], limit: Duration) -> Result<bool> {
    let mut cmd = Command::new(&ctx.binary);
    ctx.apply_env(&mut cmd);
    cmd.env("AGENT", "1")
        .arg("auth")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let status = tokio::time::timeout(limit, cmd.status())
        .await
        .map_err(|_| AuthError::Timeout("reMarkable Cloud did not respond".into()))??;
    match status.code() {
        Some(0) => Ok(true),
        Some(4) => Ok(false),
        Some(5) => Err(failed("Cannot reach reMarkable Cloud. Retry later.")),
        _ => Err(failed(
            "Native reMarkable authentication failed. Check configuration and connectivity.",
        )),
    }
}

fn account() -> AccountInfo {
    AccountInfo {
        auth_method: Some("Device pairing".into()),
        ..Default::default()
    }
}

#[async_trait]
impl ProviderAdapter for RemarkableProvider {
    fn id(&self) -> &'static str {
        "remarkable"
    }
    fn binary_name(&self) -> &'static str {
        self.id()
    }
    fn default_method(&self) -> AuthMethod {
        AuthMethod::Pairing
    }
    fn supported_methods(&self) -> &'static [AuthMethod] {
        &[AuthMethod::Pairing]
    }

    async fn status(&self, ctx: &ProviderContext, limit: Duration) -> Result<ProviderStatusReport> {
        let connected = auth(ctx, &["status"], limit).await?;
        Ok(ProviderStatusReport {
            schema_version: SCHEMA_VERSION,
            provider: self.id().into(),
            status: if connected {
                ProviderAuthState::Authenticated
            } else {
                ProviderAuthState::Unauthenticated
            },
            account: connected.then(account),
            error: None,
        })
    }

    async fn start_session(
        &self,
        _: AuthMethod,
        ctx: &ProviderContext,
        _: Duration,
    ) -> Result<Box<dyn ActiveLogin>> {
        Ok(Box::new(Pairing {
            ctx: ctx.clone(),
            challenge: AuthChallenge {
                auth_url: "https://my.remarkable.com/device/desktop/connect".into(),
                user_code: None, callback_origin: None,
                expected_input: ExpectedInput {
                    kind: ExpectedInputKind::Code, required: true,
                    prompt: "Enter the 8-character pairing code. Submitting it replaces any existing reMarkable credentials on this machine.".into(),
                },
            },
        }))
    }
}

struct Pairing {
    ctx: ProviderContext,
    challenge: AuthChallenge,
}

#[async_trait]
impl ActiveLogin for Pairing {
    fn challenge(&self) -> &AuthChallenge {
        &self.challenge
    }

    async fn run(
        self: Box<Self>,
        mut commands: mpsc::Receiver<LoginCommand>,
    ) -> Result<AccountInfo> {
        let code = loop {
            match commands.recv().await {
                Some(LoginCommand::Submit { input, reply }) => {
                    if input.len() == 8 && input.bytes().all(|b| b.is_ascii_alphanumeric()) {
                        let _ = reply.send(Ok(()));
                        break input;
                    }
                    let _ = reply.send(Err(AuthError::InvalidInput(
                        "Expected an 8-character pairing code.".into(),
                    )));
                }
                Some(LoginCommand::Cancel { reply }) => {
                    let _ = reply.send(Ok(()));
                    return Err(AuthError::Cancelled);
                }
                None => return Err(AuthError::Cancelled),
            }
        };
        let exchange = async {
            if !auth(&self.ctx, &["pair", &code], Duration::from_secs(30)).await? {
                return Err(failed(
                    "Pairing rejected. Check status before requesting a new code.",
                ));
            }
            if !auth(&self.ctx, &["status"], Duration::from_secs(15)).await? {
                return Err(failed(
                    "Pairing finished but cloud access could not be verified.",
                ));
            }
            Ok(account())
        };
        tokio::pin!(exchange);
        loop {
            tokio::select! {
                result = &mut exchange => return result,
                command = commands.recv() => match command {
                    Some(LoginCommand::Submit {reply,..}) => {
                        let _ = reply.send(Err(AuthError::InvalidInput("Pairing already in progress.".into())));
                    }
                    Some(LoginCommand::Cancel {reply}) => {
                        let _ = reply.send(Ok(()));
                        return Err(AuthError::Cancelled);
                    }
                    None => return Err(AuthError::Cancelled),
                }
            }
        }
    }
}

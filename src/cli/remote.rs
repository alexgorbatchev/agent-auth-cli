//! Explicit remote actions. No redirects, secrets in arguments, or fallback to a local login.
use super::{Environment, OutputFormat, render};
use crate::{
    dashboard::{
        api::{DashboardReport, HubReport},
        lease::{self, Grant},
        machines,
    },
    error::{AuthError, Result},
    protocol::{ProviderAuthState, SessionSnapshot},
    providers::{ProviderAdapter, ProviderRegistry, codex::CodexProvider},
    sandbox::Sandbox,
    session::store,
};
use clap::{Arg, ArgMatches, Command};
use reqwest::{Client, redirect};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

pub fn command() -> Command {
    let provider = || {
        Arg::new("provider")
            .required(true)
            .help("Provider ID on the selected machine")
    };
    let session = || Arg::new("id").required(true).help("Remote session ID");
    Command::new("remote")
        .subcommand(super::ssh::command(true))
        .about("Use a scoped token for remote sign-ins, SSH keys, Codex access or fleet upgrades")
        .subcommand_required(true)
        .arg(
            Arg::new("url")
                .long("url")
                .value_name("url")
                .env("AGENT_AUTH_URL")
                .required(true)
                .help("Dashboard or hub page base URL, without the access link fragment"),
        )
        .arg(
            Arg::new("token-file")
                .long("token-file")
                .env("AGENT_AUTH_TOKEN_FILE")
                .required(true)
                .value_parser(clap::value_parser!(PathBuf))
                .help("File containing a dashboard-issued CLI token"),
        )
        .arg(
            Arg::new("machine")
                .long("machine")
                .help("Enrolled name for hub actions"),
        )
        .subcommand(
            Command::new("upgrade")
                .about("Inspect or upgrade the fleet with an upgrade-only hub token")
                .subcommand_required(true)
                .subcommand(
                    Command::new("status").about("Show versions, policies and rollout progress"),
                )
                .subcommand(
                    Command::new("apply").about(
                        "Upgrade the hub and automatic machines, or include a manual --machine",
                    ),
                )
                .subcommand(
                    Command::new("policy")
                        .about("Set --machine to auto, manual or a pinned version")
                        .arg(
                            Arg::new("policy")
                                .required(true)
                                .help("auto, manual or MAJOR.MINOR.PATCH"),
                        ),
                ),
        )
        .subcommand(
            Command::new("status")
                .about("Show a remote sign-in session or the latest account check")
                .arg(provider()),
        )
        .subcommand(
            Command::new("login")
                .about("Start sign-in on the remote machine")
                .arg(provider())
                .arg(
                    Arg::new("method")
                        .long("method")
                        .value_name("name")
                        .default_value("auto")
                        .value_parser(["auto", "device", "oauth", "pairing", "api_key"])
                        .help("Authentication method; auto prefers device when supported"),
                )
                .arg(
                    Arg::new("account")
                        .long("account")
                        .value_name("selector")
                        .help("Native account or profile selector on the selected machine"),
                ),
        )
        .subcommand(
            Command::new("switch")
                .about("Switch the active account on the remote machine")
                .arg(provider())
                .arg(
                    Arg::new("account")
                        .value_name("selector")
                        .required(true)
                        .help("Account selector from remote status"),
                ),
        )
        .subcommand(
            Command::new("submit")
                .about("Read a code or callback from stdin for the remote session")
                .arg(session()),
        )
        .subcommand(
            Command::new("cancel")
                .about("Cancel a remote sign-in")
                .arg(session()),
        )
        .subcommand(
            Command::new("receive")
                .about("Sign local Codex into a hub-managed account with a handoff token")
                .arg(
                    Arg::new("follow")
                        .long("follow")
                        .action(clap::ArgAction::SetTrue)
                        .help(
                            "Keep running to renew until interrupted, revoked or replaced locally",
                        ),
                )
                .arg(
                    Arg::new("home")
                        .long("home")
                        .value_parser(clap::value_parser!(PathBuf))
                        .help("Override the local provider home"),
                )
                .arg(
                    Arg::new("provider-bin")
                        .long("provider-bin")
                        .value_parser(clap::value_parser!(PathBuf))
                        .help("Override the local Codex executable"),
                ),
        )
}

pub(super) struct Remote {
    client: Client,
    pub(super) base: String,
    key: String,
}
fn error(msg: &str) -> AuthError {
    AuthError::InvalidInput(msg.into())
}

pub(super) fn endpoint(args: &ArgMatches) -> Result<(Client, String)> {
    let url = url::Url::parse(args.get_one::<String>("url").unwrap())
        .map_err(|_| error("Invalid dashboard URL"))?;
    let loopback = match url.host() {
        Some(url::Host::Ipv4(v)) => v.is_loopback(),
        Some(url::Host::Ipv6(v)) => v.is_loopback(),
        Some(url::Host::Domain("localhost")) => true,
        _ => false,
    };
    if !(url.scheme() == "https" || url.scheme() == "http" && loopback)
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.query().is_some()
    {
        return Err(error(
            "Use an HTTPS base URL without credentials, query or fragment. HTTP requires loopback.",
        ));
    }
    let client = Client::builder()
        .redirect(redirect::Policy::none())
        .timeout(Duration::from_secs(50))
        .build()
        .map_err(|_| error("Cannot initialize the dashboard client"))?;
    Ok((client, url.as_str().trim_end_matches('/').to_owned()))
}

impl Remote {
    fn new(args: &ArgMatches) -> Result<Self> {
        let (client, base) = endpoint(args)?;
        let key = std::fs::read_to_string(args.get_one::<PathBuf>("token-file").unwrap())?
            .trim()
            .to_owned();
        if !key.starts_with("aa_") || key.len() != 67 {
            return Err(error("Use a CLI token created in the dashboard"));
        }
        Ok(Self {
            client,
            base: format!("{base}/api/cli"),
            key,
        })
    }
    pub(super) async fn request<T: DeserializeOwned>(
        &self,
        path: &str,
        body: Option<Value>,
    ) -> Result<T> {
        let url = format!("{}{path}", self.base);
        let req = match body {
            Some(data) => self.client.post(url).json(&data),
            None => self.client.get(url),
        };
        let response = req
            .bearer_auth(&self.key)
            .send()
            .await
            .map_err(|_| AuthError::Timeout("Cannot reach dashboard".into()))?;
        if response.status().is_server_error() {
            return Err(AuthError::Timeout(
                "Dashboard or fleet login unavailable".into(),
            ));
        }
        if !response.status().is_success() {
            return Err(error(match response.status().as_u16() {
                401 | 403 => "CLI token expired, revoked or lacks permission",
                409 => "A session is already active. Use remote status to continue it.",
                _ => "Dashboard rejected the request",
            }));
        }
        response
            .json()
            .await
            .map_err(|_| error("Invalid dashboard response"))
    }
}

pub async fn execute(
    args: &ArgMatches,
    env: &Environment,
    format: OutputFormat,
    stdin: &mut dyn Read,
    out: &mut dyn Write,
) -> Result<i32> {
    let remote = Remote::new(args)?;
    let (action, leaf) = args.subcommand().unwrap();
    let machine = args.get_one::<String>("machine");
    if let Some(name) = machine {
        machines::validate_name(name).map_err(AuthError::Usage)?;
    }
    if action == "ssh" {
        return super::ssh::execute(leaf, Some((&remote, machine)), format, stdin, out).await;
    }
    if action == "upgrade" {
        let body = match leaf.subcommand() {
            Some(("status", _)) if machine.is_none() => None,
            Some(("apply", _)) => Some(json!({"action":"apply","machine":machine})),
            Some(("policy", params)) if machine.is_some() => Some(
                json!({"action":"policy","machine":machine,"policy":params.get_one::<String>("policy")}),
            ),
            _ => {
                return Err(error(
                    "Use --machine for policy and omit it for fleet status",
                ));
            }
        };
        let data: Value = remote.request("/upgrades", body).await?;
        return super::token::print(&data, format, out, env.home.as_deref()).map(|_| 0);
    }
    if action == "receive" {
        if machine.is_some() {
            return Err(error("Receive targets this terminal. Omit --machine."));
        }
        return receive(&remote, leaf, env, format, out).await;
    }
    let prefix = machine
        .map(|m| format!("/machines/{m}"))
        .unwrap_or_default();
    let home = env.home.as_deref();
    if action == "switch" {
        let provider = leaf.get_one::<String>("provider").unwrap();
        let account = leaf.get_one::<String>("account").unwrap();
        let report: crate::protocol::ProviderStatusReport = remote
            .request(
                &format!("{prefix}/providers/{provider}/switch"),
                Some(json!({ "account": account })),
            )
            .await?;
        render::render_provider_status(out, &report, format, home)?;
        return Ok(0);
    }
    let id = leaf
        .get_one::<String>(if matches!(action, "login" | "status") {
            "provider"
        } else {
            "id"
        })
        .unwrap();
    store::validate_session_id(id)?;
    let mut snap: SessionSnapshot = match action {
        "status" => {
            let cards = if let Some(name) = machine {
                let hub: HubReport = remote.request("/hub", None).await?;
                hub.machines
                    .into_iter()
                    .find(|m| {
                        m.name == *name && m.state == crate::dashboard::api::MachineState::Online
                    })
                    .ok_or_else(|| error("Unknown or offline machine"))?
                    .providers
            } else {
                remote
                    .request::<DashboardReport>("/dashboard", None)
                    .await?
                    .providers
            };
            let card = cards
                .into_iter()
                .find(|c| c.descriptor.id == *id)
                .ok_or_else(|| error("Provider is not enabled on the dashboard"))?;
            if let Some(snap) = card
                .session
                .filter(|s| !s.status.is_terminal() || card.check.report.is_none())
            {
                snap
            } else {
                let report = card
                    .check
                    .report
                    .ok_or_else(|| error("Provider has no completed status check"))?;
                render::render_provider_status(out, &report, format, home)?;
                return Ok(0);
            }
        }
        "login" => {
            let method = leaf
                .get_one::<String>("method")
                .map(String::as_str)
                .unwrap_or("auto");
            let mut body = json!({"method": method});
            if let Some(account) = leaf.get_one::<String>("account") {
                body["account"] = json!(account);
            }
            remote
                .request(&format!("{prefix}/providers/{id}/login"), Some(body))
                .await?
        }
        _ => {
            let mut body = json!({});
            if action == "submit" {
                let mut input = String::new();
                stdin.read_to_string(&mut input)?;
                if input.ends_with('\n') {
                    input.pop();
                }
                if input.ends_with('\r') {
                    input.pop();
                }
                body["input"] = json!(input);
            }
            remote
                .request(&format!("{prefix}/sessions/{id}/{action}"), Some(body))
                .await?
        }
    };
    if let Some(input) = &mut snap.expected_input {
        input.prompt = if input.required {
            if input.kind == crate::protocol::ExpectedInputKind::Secret {
                format!(
                    "Pipe the API key to remote submit {} on stdin",
                    snap.session_id
                )
            } else {
                format!(
                    "Pipe the requested input to remote submit {}",
                    snap.session_id
                )
            }
        } else {
            format!("Complete approval and run remote status {}", snap.provider)
        };
    }
    if action == "cancel" {
        return super::handle_session_terminal_result(out, snap, format, home);
    }
    render::render_session_snapshot(out, &snap, format, home)?;
    Ok(0)
}

async fn receive(
    remote: &Remote,
    args: &ArgMatches,
    env: &Environment,
    format: OutputFormat,
    out: &mut dyn Write,
) -> Result<i32> {
    store::ensure_runtime_dir(&env.runtime_dir)?;
    let ctx = ProviderRegistry::new().build_context(
        &CodexProvider,
        args.get_one::<PathBuf>("provider-bin").map(|p| p.as_path()),
        args.get_one::<PathBuf>("home").cloned(),
        Arc::new(Sandbox::new_in(&env.runtime_dir, "receive")?),
    )?;
    let home = lease::home(&ctx).ok_or_else(|| error("Codex must use file storage"))?;
    let mut last = None;
    loop {
        let grant: Grant = match remote.request("/codex", Some(json!({}))).await {
            Err(AuthError::Timeout(_)) if last.is_some() && lease::managed(&home).is_some() => {
                tokio::time::sleep(Duration::from_secs(60)).await;
                continue;
            }
            result => result?,
        };
        let renew = lease::managed(&home).as_ref() == Some(&grant.group);
        if !renew
            && (last.is_some()
                || CodexProvider
                    .status(&ctx, Duration::from_secs(15))
                    .await?
                    .status
                    != ProviderAuthState::Unauthenticated)
        {
            return Err(error("Local login changed. Leaving it alone."));
        }
        let digest = machines::hash_token(&grant.access);
        if last.as_ref() != Some(&digest) {
            if !lease::install(&home, &grant, renew)? {
                return Err(error("Existing Codex login preserved"));
            }
            let result = CodexProvider.status(&ctx, Duration::from_secs(15)).await;
            if !result.as_ref().is_ok_and(lease::verified) {
                if !renew {
                    lease::rollback(&home, &grant.group)?
                }
                return Err(error("Could not verify the local Codex login"));
            }
            render::render_provider_status(out, &result?, format, env.home.as_deref())?;
            out.flush()?;
            last = Some(digest);
        }
        if !args.get_flag("follow") {
            return Ok(0);
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_unsafe_or_ambiguous_dashboard_addresses_before_reading_a_token() {
        for addr in [
            "http://example.test",
            "https://user:password@example.test",
            "file:///tmp",
            "https://example.test/?token=bad",
            "https://example.test/#token=bad",
        ] {
            let matches = command()
                .try_get_matches_from([
                    "remote",
                    "--url",
                    addr,
                    "--token-file",
                    "unused",
                    "status",
                    "gh",
                ])
                .unwrap();
            assert!(matches!(
                Remote::new(&matches),
                Err(AuthError::InvalidInput(_))
            ));
        }
    }
}

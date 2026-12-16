//! Token administration uses dashboard authority, never a delegated CLI token.
use super::{Environment, OutputFormat, remote, render};
use crate::{
    error::{AuthError, Result},
    session::store,
};
use clap::{Arg, ArgAction, ArgMatches, Command};
use reqwest::{RequestBuilder, Response, header};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    fs,
    io::{Read, Write},
    path::PathBuf,
};

pub fn command() -> Command {
    Command::new("token")
        .about("Manage CLI tokens with dashboard administrator access")
        .subcommand_required(true)
        .arg(
            Arg::new("url")
                .long("url")
                .value_name("url")
                .env("AGENT_AUTH_URL")
                .required(true)
                .help("Dashboard or hub page base URL"),
        )
        .arg(
            Arg::new("dashboard-token-file")
                .long("dashboard-token-file")
                .value_parser(clap::value_parser!(PathBuf))
                .required_unless_present("cookie-stdin")
                .conflicts_with("cookie-stdin")
                .help("Access token file used by the dashboard server"),
        )
        .arg(
            Arg::new("cookie-stdin")
                .long("cookie-stdin")
                .action(ArgAction::SetTrue)
                .help("Read the page's authenticated Cookie header value from stdin"),
        )
        .subcommand(Command::new("list").about("List active tokens and available Codex groups"))
        .subcommand(
            Command::new("create")
                .about("Save a remote sign-in, fleet upgrade or Codex receive token")
                .arg(
                    Arg::new("upgrades")
                        .long("upgrades")
                        .action(ArgAction::SetTrue)
                        .conflicts_with("group")
                        .help("Only manage fleet upgrades on a hub"),
                )
                .arg(
                    Arg::new("name")
                        .required(true)
                        .help("Unique label for the token"),
                )
                .arg(
                    Arg::new("output")
                        .long("output")
                        .required(true)
                        .value_parser(clap::value_parser!(PathBuf))
                        .help("New file for the secret (0600, never overwritten)"),
                )
                .arg(
                    Arg::new("days")
                        .long("days")
                        .default_value("30")
                        .value_parser(clap::value_parser!(u16).range(1..=365))
                        .help("Lifetime in days (1–365)"),
                )
                .arg(
                    Arg::new("group")
                        .long("group")
                        .help("Restrict to receiving Codex access for this group ID"),
                ),
        )
        .subcommand(
            Command::new("revoke")
                .about("Revoke a CLI token by ID")
                .arg(Arg::new("id").required(true)),
        )
}

#[derive(Deserialize, Serialize)]
struct Metadata {
    id: String,
    name: String,
    expires_at: i64,
    group: Option<String>,
    #[serde(default)]
    upgrades: bool,
}
#[derive(Deserialize, Serialize)]
struct Group {
    id: String,
    machines: Vec<String>,
}
#[derive(Deserialize, Serialize)]
struct Listing {
    tokens: Vec<Metadata>,
    groups: Vec<Group>,
}
#[derive(Deserialize)]
struct Issued {
    token: String,
    #[serde(flatten)]
    metadata: Metadata,
}

fn error(msg: &str) -> AuthError {
    AuthError::InvalidInput(msg.into())
}
async fn send(req: RequestBuilder, cookie: &header::HeaderValue) -> Result<Response> {
    let res = req
        .header(header::COOKIE, cookie)
        .send()
        .await
        .map_err(|_| AuthError::Timeout("Cannot reach dashboard".into()))?;
    if res.status().is_success() {
        return Ok(res);
    }
    Err(error(match res.status().as_u16() {
        300..=399 | 401 | 403 => "Dashboard administrator access required",
        409 => "Duplicate token name or unknown token ID",
        404 => "Unknown group or incompatible dashboard",
        _ => "Dashboard rejected token management request",
    }))
}
fn invalid() -> AuthError {
    error("Invalid dashboard token response")
}

pub async fn execute(
    args: &ArgMatches,
    env: &Environment,
    format: OutputFormat,
    stdin: &mut dyn Read,
    out: &mut dyn Write,
) -> Result<()> {
    let (client, base) = remote::endpoint(args)?;
    let url = format!("{base}/api/tokens");
    let value = if let Some(file) = args.get_one::<PathBuf>("dashboard-token-file") {
        let key = fs::read_to_string(file)?;
        let key = key.trim();
        if key.is_empty() || key.starts_with("aa_") || key.contains(';') {
            return Err(error(
                "Use the dashboard access token file, not a CLI token",
            ));
        }
        format!("agent_auth_dashboard={key}")
    } else {
        let mut value = String::new();
        stdin.read_to_string(&mut value)?;
        if !value.contains('=') {
            return Err(error("Expected a dashboard cookie on stdin"));
        }
        value.trim().to_owned()
    };
    let mut cookie =
        header::HeaderValue::from_str(&value).map_err(|_| error("Invalid dashboard cookie"))?;
    cookie.set_sensitive(true);
    let (action, leaf) = args.subcommand().unwrap();
    let revoke = |id: &str| {
        send(
            client.post(format!("{url}/{id}/revoke")).json(&json!({})),
            &cookie,
        )
    };
    let mut report = match action {
        "list" => {
            let data = send(client.get(url), &cookie)
                .await?
                .json::<Listing>()
                .await
                .map_err(|_| invalid())?;
            json!(data)
        }
        "create" => {
            let path = leaf.get_one::<PathBuf>("output").unwrap();
            if path.symlink_metadata().is_ok() {
                return Err(error("Output already exists"));
            }
            let mut file = tempfile::NamedTempFile::new_in(
                path.parent().unwrap_or_else(|| std::path::Path::new(".")),
            )?;
            let payload = json!({"name":leaf.get_one::<String>("name"),"days":leaf.get_one::<u16>("days"),"group":leaf.get_one::<String>("group"),"upgrades":leaf.get_flag("upgrades")});
            let issued = send(client.post(&url).json(&payload), &cookie)
                .await?
                .json::<Issued>()
                .await
                .map_err(|_| invalid())?;
            store::validate_session_id(&issued.metadata.id)?;
            if !issued
                .token
                .strip_prefix("aa_")
                .is_some_and(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                return Err(invalid());
            }
            let saved = writeln!(file, "{}", issued.token)
                .and_then(|_| file.as_file().sync_all())
                .and_then(|_| file.persist_noclobber(path).map_err(|e| e.error));
            if let Err(err) = saved {
                if revoke(&issued.metadata.id).await.is_err() {
                    return Err(error(
                        "Could not save or revoke the new token. List tokens and revoke it by ID.",
                    ));
                }
                return Err(err.into());
            }
            json!(issued.metadata)
        }
        "revoke" => {
            let id = leaf.get_one::<String>("id").unwrap();
            store::validate_session_id(id)?;
            revoke(id).await?;
            json!({"revoked":id})
        }
        _ => unreachable!(),
    };
    report["schema_version"] = json!(1);
    print(&report, format, out, env.home.as_deref())
}

pub(super) fn print(
    report: &serde_json::Value,
    format: OutputFormat,
    out: &mut dyn Write,
    home: Option<&std::path::Path>,
) -> Result<()> {
    let text = match format {
        OutputFormat::Json => serde_json::to_string(&report)?,
        OutputFormat::Agent => report
            .as_object()
            .ok_or_else(invalid)?
            .iter()
            .map(|(k, v)| format!("{k}: {v}"))
            .collect::<Vec<_>>()
            .join("\n"),
        OutputFormat::Human => serde_json::to_string_pretty(&report)?,
    };
    render::write_folded(out, &format!("{text}\n"), home)
}

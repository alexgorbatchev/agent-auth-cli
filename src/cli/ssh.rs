use super::{OutputFormat, remote::Remote};
use crate::{
    AuthError, Result,
    dashboard::{
        api::{HubReport, MachineState},
        machines,
    },
    ssh::{Agent, Inventory, envelope, invalid, lifetime},
};
use clap::{Arg, ArgAction, ArgMatches, Command};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read, Write},
    path::PathBuf,
};
use zeroize::Zeroizing;

pub fn command(remote: bool) -> Command {
    let key = || {
        Arg::new("key")
            .required(true)
            .help("Name or unique SHA256 fingerprint prefix")
    };
    let target = |cmd: Command| {
        if remote {
            cmd.arg(
                Arg::new("machine")
                    .long("machine")
                    .action(ArgAction::Append)
                    .conflicts_with("all-machines")
                    .help("Enrolled machine, repeat to select several"),
            )
            .arg(
                Arg::new("all-machines")
                    .long("all-machines")
                    .action(ArgAction::SetTrue)
                    .help("Select all eligible hub machines"),
            )
            .arg(
                Arg::new("standalone")
                    .long("standalone")
                    .action(ArgAction::SetTrue)
                    .conflicts_with_all(["machine", "all-machines"])
                    .help("Target a standalone dashboard"),
            )
        } else {
            cmd
        }
    };
    let cmd = Command::new("ssh")
        .about("Manage OpenSSH agent identities")
        .subcommand_required(true)
        .subcommand(target(
            Command::new("list").about("Group public identities by fingerprint"),
        ))
        .subcommand(target(
            Command::new("add")
                .about("Load a private key into selected agents")
                .arg(key())
                .arg(
                    Arg::new("passphrase-stdin")
                        .long("passphrase-stdin")
                        .action(ArgAction::SetTrue)
                        .help("Read one passphrase from stdin"),
                )
                .arg(
                    Arg::new("lifetime")
                        .long("lifetime")
                        .default_value("0")
                        .help("Seconds, 30m, 8h or 1d. Zero uses agent default"),
                ),
        ))
        .subcommand(target(
            Command::new("remove")
                .about("Unload one identity without deleting its file")
                .arg(key()),
        ))
        .subcommand(target(
            Command::new("name")
                .about("Assign a friendly name")
                .arg(key())
                .arg(Arg::new("name").required(true)),
        ));
    if remote {
        cmd.subcommand(target(
            Command::new("request")
                .about("Ask a person to unlock a key in the dashboard")
                .arg(key()),
        ))
        .subcommand(
            Command::new("trust")
                .about("Pin a machine's independently verified SSH unlock identity")
                .arg(Arg::new("target").required(true))
                .arg(
                    Arg::new("replace")
                        .long("replace")
                        .action(ArgAction::SetTrue)
                        .help("Replace an existing pin after independent verification"),
                )
                .arg(Arg::new("pin").required(true)),
        )
    } else {
        cmd.subcommand(
            Command::new("identity").about("Print this machine's public unlock identity"),
        )
    }
}

fn read_secret(leaf: &ArgMatches, stdin: &mut dyn Read) -> Result<Zeroizing<Vec<u8>>> {
    if leaf.get_flag("passphrase-stdin") {
        let mut bytes = Zeroizing::new(Vec::new());
        stdin.take(1026).read_to_end(&mut bytes)?;
        if bytes.last() == Some(&10) {
            bytes.pop();
            if bytes.last() == Some(&13) {
                bytes.pop();
            }
        }
        if bytes.len() > 1023 || bytes.iter().any(|b| matches!(b, 0 | 10 | 13)) {
            return Err(invalid("Expected a single passphrase up to 1023 bytes"));
        }
        Ok(bytes)
    } else {
        let term = console::Term::stderr();
        if !term.is_term() || !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
            return Err(invalid("Use a terminal or --passphrase-stdin"));
        }
        term.write_str("SSH key passphrase: ")?;
        Ok(Zeroizing::new(term.read_secure_line()?.into_bytes()))
    }
}

fn trust_path(r: &Remote, target: &str) -> Result<PathBuf> {
    machines::validate_name(target).map_err(AuthError::Usage)?;
    let home = dirs::home_dir().ok_or_else(|| invalid("No home directory"))?;
    let dir = crate::ssh::data(&home)
        .join("trust")
        .join(machines::hash_token(&r.base));
    crate::session::store::ensure_runtime_dir(&dir)?;
    Ok(dir.join(target))
}

fn emit(out: &mut dyn Write, format: OutputFormat, value: Value, human: &str) -> Result<()> {
    match format {
        OutputFormat::Human => writeln!(
            out,
            "{}",
            human
                .chars()
                .filter(|c| !c.is_control() || *c == '\n')
                .collect::<String>()
        )?,
        OutputFormat::Json => writeln!(out, "{value}")?,
        OutputFormat::Agent => writeln!(out, "ssh:{value}")?,
    }
    Ok(())
}

struct Target<'a> {
    name: String,
    remote: Option<&'a Remote>,
    path: String,
    inventory: Inventory,
}

impl Target<'_> {
    async fn apply(
        &self,
        action: &str,
        fp: &str,
        name: Option<&String>,
        seconds: u32,
        secret: &[u8],
    ) -> Result<()> {
        if let Some(remote) = self.remote {
            let mut body = json!({"action":action,"fingerprint":fp});
            if let Some(name) = name {
                body["name"] = json!(name)
            }
            if action == "add" {
                let pin = fs::read_to_string(trust_path(remote, &self.name)?)
                    .map_err(|_| invalid("Pin this machine with remote ssh trust first"))?;
                body["machine"] = json!(self.name);
                body["seconds"] = json!(seconds);
                body["action"] = json!("challenge");
                let challenge = remote.request(&self.path, Some(body.clone())).await?;
                let sealed =
                    envelope::seal(challenge, pin.trim(), &self.name, fp, seconds, secret)?;
                body["action"] = json!("add");
                body["sealed"] = serde_json::to_value(sealed)?;
            }
            let reply: Value = remote.request(&self.path, Some(body)).await?;
            let expected = if action == "request" {
                "awaiting_user"
            } else {
                "ok"
            };
            if reply["status"] != expected || reply["fingerprint"] != fp {
                return Err(invalid("Invalid SSH response"));
            }
            return Ok(());
        }
        let agent = Agent::open(false)?;
        if let Some(name) = name {
            return agent.rename(fp, name);
        }
        agent
            .change(fp, (action == "add").then_some(secret), seconds)
            .await
    }
}

pub async fn execute(
    args: &ArgMatches,
    remote: Option<(&Remote, Option<&String>)>,
    format: OutputFormat,
    stdin: &mut dyn Read,
    out: &mut dyn Write,
) -> Result<i32> {
    let (action, leaf) = args.subcommand().unwrap();
    let arg = |id: &str| leaf.get_one::<String>(id).unwrap();
    if action == "identity" {
        let home = dirs::home_dir().ok_or_else(|| invalid("No home directory"))?;
        let pin = envelope::pin(&home)?;
        emit(out, format, json!({"schema_version":1,"pin":pin}), &pin)?;
        return Ok(0);
    }
    let mut targets = Vec::new();
    let mut disabled = BTreeSet::new();
    let mut errors = BTreeMap::new();
    let mut all = false;
    if let Some((r, parent)) = remote {
        if action == "trust" {
            use base64::Engine;
            let path = trust_path(r, arg("target"))?;
            let pin = arg("pin");
            if base64::engine::general_purpose::STANDARD
                .decode(pin)
                .map_or(true, |b| b.len() != 32)
            {
                return Err(invalid("Expected a public pin from ssh identity"));
            }
            let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
            file.write_all(pin.as_bytes())?;
            if leaf.get_flag("replace") {
                file.persist(path).map_err(|e| e.error)?;
            } else if fs::read_to_string(&path).ok().as_ref() != Some(pin) {
                file.persist_noclobber(path).map_err(|_| {
                    invalid("Cannot save pin. Verify any change before using --replace")
                })?;
            }
            emit(
                out,
                format,
                json!({"schema_version":1,"status":"pinned"}),
                "Pinned",
            )?;
            return Ok(0);
        }
        let standalone = leaf.get_flag("standalone");
        let mut names: BTreeSet<String> = leaf
            .get_many::<String>("machine")
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        if let Some(machine) = parent {
            if standalone || leaf.get_flag("all-machines") {
                return Err(invalid("Conflicting machine selection"));
            }
            names.insert(machine.clone());
        }
        all = leaf.get_flag("all-machines") || action == "name" && names.is_empty() && !standalone;
        if standalone {
            names.insert("local".into());
        } else if names.is_empty() {
            if !all && action != "list" {
                return Err(invalid("Select --machine, --all-machines or --standalone"));
            }
            let report: HubReport = r.request("/hub", None).await?;
            for machine in report.machines {
                if machine.state != MachineState::Online {
                    errors.insert(machine.name, "Offline".into());
                } else if !machine.ssh_enabled {
                    disabled.insert(machine.name);
                } else {
                    names.insert(machine.name);
                }
            }
        }
        use futures_util::{StreamExt, stream};
        let mut inventories = stream::iter(names)
            .map(|machine| async move {
                machines::validate_name(&machine).map_err(AuthError::Usage)?;
                let path = if standalone {
                    "/ssh".into()
                } else {
                    format!("/machines/{machine}/ssh")
                };
                let reply = r.request(&path, Some(json!({"action":"list"}))).await;
                Ok::<_, AuthError>((machine, path, reply))
            })
            .buffered(8);
        while let Some(result) = inventories.next().await {
            let (machine, path, reply) = result?;
            match reply {
                Ok(inventory) => targets.push(Target {
                    name: machine,
                    remote: Some(r),
                    path,
                    inventory,
                }),
                Err(_) => {
                    errors.insert(machine, "Offline or SSH unavailable".to_owned());
                }
            }
        }
    } else {
        targets.push(Target {
            name: "local".into(),
            remote: None,
            path: String::new(),
            inventory: Agent::open(false)?.list().await,
        });
    }
    let mut groups = crate::ssh::Groups::new();
    let mut agents = BTreeMap::new();
    let mut matches = BTreeSet::new();
    for t in &targets {
        agents.insert(
            &t.name,
            json!({"socket":t.inventory.socket,"available":t.inventory.available}),
        );
        if action == "list" {
            t.inventory.group(&t.name, &mut groups);
        } else {
            for key in &t.inventory.keys {
                let fp = &key.fingerprint;
                let selector = arg("key");
                if !selector.is_empty()
                    && (key.name.as_ref() == Some(selector)
                        || selector.starts_with("SHA256:")
                            && selector.len() > 7
                            && fp.starts_with(selector)
                        || fp
                            .strip_prefix("SHA256:")
                            .is_some_and(|s| s.starts_with(selector)))
                {
                    matches.insert(fp.clone());
                }
            }
        }
    }
    let mut lines = Vec::new();
    let mut results = BTreeMap::new();
    if action == "list" {
        for machine in &disabled {
            lines.push(format!("{machine}  SSH disabled"));
        }
        for (machine, agent) in &agents {
            lines.push(format!(
                "{}  {}  {}",
                machine,
                agent["socket"].as_str().unwrap(),
                if agent["available"] == true {
                    "connected"
                } else {
                    "unavailable"
                }
            ))
        }
        for (fp, rows) in &groups {
            lines.push(format!(
                "{}  {fp}",
                rows[0]["key"]["algorithm"].as_str().unwrap()
            ));
            for row in rows {
                let status = match row["status"].as_str().unwrap() {
                    "not_loaded" if row["key"]["requested"] == true => "unlock requested",
                    "not_loaded" => "not loaded",
                    s => s,
                };
                let file = row["key"]["file"]
                    .as_str()
                    .map(|file| format!("~/.ssh/{file}"))
                    .unwrap_or_else(|| "agent only".into());
                let label = row["key"]["name"]
                    .as_str()
                    .map(|name| format!("{name}  ({file})"))
                    .unwrap_or(file);
                lines.push(format!(
                    "  {}  {status}  {label}",
                    row["machine"].as_str().unwrap()
                ))
            }
        }
    } else {
        if targets.is_empty() && !errors.is_empty() {
            return Err(invalid(
                "No selected machine reported SSH identities. Check remote ssh list.",
            ));
        }
        if matches.len() != 1 {
            return Err(invalid(
                "Expected one matching SSH identity. Check ssh list and use a unique fingerprint.",
            ));
        }
        let fp = matches.first().unwrap();
        let seconds = if action == "add" {
            lifetime(arg("lifetime"))?
        } else {
            0
        };
        let mut secret = None;
        for t in &targets {
            let Some(key) = t.inventory.keys.iter().find(|key| &key.fingerprint == fp) else {
                if !all {
                    errors.insert(t.name.clone(), "Missing key".into());
                }
                continue;
            };
            if action != "name" && !t.inventory.available {
                errors.insert(t.name.clone(), "Agent unavailable".into());
                continue;
            }
            if matches!(action, "add" | "request") && key.loaded
                || action == "remove" && !key.loaded
            {
                results.insert(&t.name, "unchanged");
                continue;
            }
            if action == "add"
                && let Some(r) = t.remote
                && !trust_path(r, &t.name)?.is_file()
            {
                errors.insert(
                    t.name.clone(),
                    "Pin this machine with remote ssh trust first".into(),
                );
                continue;
            }
            if action == "add" && secret.is_none() {
                secret = Some(read_secret(leaf, stdin)?)
            }
            match t
                .apply(
                    action,
                    fp,
                    (action == "name").then(|| arg("name")),
                    seconds,
                    secret.as_deref().map_or(&[], |s| s.as_slice()),
                )
                .await
            {
                Ok(()) => {
                    results.insert(
                        &t.name,
                        if action == "request" {
                            "awaiting_user"
                        } else {
                            "ok"
                        },
                    );
                }
                Err(e) => {
                    errors.insert(
                        t.name.clone(),
                        super::render::fold_text(&e.to_string(), dirs::home_dir().as_deref()),
                    );
                }
            }
        }
        for (machine, status) in &results {
            lines.push(format!("{machine}  {status}"))
        }
    }
    for (machine, message) in &errors {
        lines.push(format!("{machine}  {message}"))
    }
    let report = json!({"schema_version":1,"agents":agents,"disabled":disabled,"groups":groups,"results":results,"errors":errors});
    emit(out, format, report, &lines.join("\n"))?;
    Ok(i32::from(!errors.is_empty()))
}

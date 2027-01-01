pub mod command;
mod remote;
pub mod render;
mod ssh;
mod token;

pub use command::{command, help_options};

use crate::{
    dashboard::{
        AuthMode, BoundDashboard, BoundHub, DashboardSettings, HubLink, HubOptions, ServeOptions,
        api::{DashboardStatusReport, DashboardUrlReport, EnrollReport},
        config, hub, machines, probe, runtime,
    },
    error::{AuthError, FailureReason, Result},
    protocol::{
        AuthMethod, AuthMethodChoice, ProviderAuthState, ProviderListReport, ProviderLogoutReport,
        ProviderStatusListReport, ProviderStatusReport, ProviderUsageListReport,
        ProviderUsageReport, ProviderUsageState, SCHEMA_VERSION, SessionListReport, SessionState,
    },
    providers::ProviderRegistry,
    sandbox::{self, Sandbox},
    session::{
        client, store,
        worker::{self, StartSessionOptions, WorkerArgs},
    },
};
use clap::Command;
use cli_command_kit::Mode;
use render::OutputFormat;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    io::{Read, Write},
    net::SocketAddr,
    path::PathBuf,
    str::FromStr,
    sync::Arc,
    time::Duration,
};
use tokio::signal::unix::SignalKind;

#[derive(Clone, Debug)]
pub struct Environment {
    pub mode: Mode,
    pub home: Option<PathBuf>,
    pub runtime_dir: PathBuf,
    pub worker_exe: PathBuf,
}

impl Environment {
    pub fn read() -> Result<Self> {
        Ok(Self {
            mode: Mode::from_env(),
            home: dirs::home_dir(),
            runtime_dir: store::default_runtime_dir(),
            worker_exe: std::env::current_exe()?,
        })
    }

    pub fn display(&self, value: &str) -> String {
        render::fold_text(value, self.home.as_deref())
    }
}

pub async fn run_from_env() -> i32 {
    if let Some(code) = crate::ssh::askpass() {
        return code;
    }
    let args: Vec<OsString> = std::env::args_os().collect();
    let wants_json = args.iter().any(|a| a == "--json");
    let environment = match Environment::read() {
        Ok(env) => env,
        Err(err) => {
            let format = OutputFormat::resolve(Mode::from_env(), wants_json);
            let _ =
                render::render_error(&mut std::io::stderr(), &err.to_detail(None), format, None);
            return err.exit_code();
        }
    };

    let mut stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let mut stderr = std::io::stderr();
    match execute_with_io(args, &environment, &mut stdin, &mut stdout).await {
        Ok(code) => code,
        Err(AuthError::Pending(_)) => 3,
        Err(AuthError::Parse(err)) => {
            let text = environment.display(&err.to_string());
            let _ = stderr.write_all(text.as_bytes());
            2
        }
        Err(err) => {
            let format = OutputFormat::resolve(environment.mode, wants_json);
            let detail = err.to_detail(environment.home.as_deref());
            let _ = render::render_error(&mut stderr, &detail, format, environment.home.as_deref());
            err.exit_code()
        }
    }
}

pub async fn execute<I, T>(
    args: I,
    environment: &Environment,
    output: &mut impl Write,
) -> Result<i32>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let mut empty_stdin = std::io::empty();
    execute_with_io(args, environment, &mut empty_stdin, output).await
}

pub async fn execute_with_io<I, T>(
    args: I,
    environment: &Environment,
    stdin: &mut impl Read,
    output: &mut impl Write,
) -> Result<i32>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let argv: Vec<OsString> = args.into_iter().map(Into::into).collect();
    execute_inner(argv, environment, stdin, output).await
}

async fn execute_inner(
    args: Vec<OsString>,
    environment: &Environment,
    stdin: &mut dyn Read,
    output: &mut dyn Write,
) -> Result<i32> {
    let mut cmd = command(environment.mode);
    let matches = match cmd.try_get_matches_from_mut(args) {
        Ok(m) => m,
        Err(err) if !err.use_stderr() => {
            render::write_folded(output, &err.to_string(), environment.home.as_deref())?;
            return Ok(0);
        }
        Err(err) => return Err(err.into()),
    };

    if matches.get_flag("version") {
        writeln!(output, "{}", env!("CARGO_PKG_VERSION"))?;
        return Ok(0);
    }

    let mut skill_buf = Vec::new();
    if cli_command_kit::write_skill(&cmd, &matches, &help_options(), &mut skill_buf)? {
        output.write_all(&skill_buf)?;
        return Ok(0);
    }

    let format = OutputFormat::resolve(environment.mode, matches.get_flag("json"));
    let runtime_dir = matches
        .get_one::<PathBuf>("runtime-dir")
        .cloned()
        .unwrap_or_else(|| environment.runtime_dir.clone());
    let home_ref = environment.home.as_deref();
    let registry = ProviderRegistry::new();

    match matches.subcommand() {
        Some(("token", args)) => token::execute(args, environment, format, stdin, output)
            .await
            .map(|_| 0),
        Some(("ssh", args)) => ssh::execute(args, None, format, stdin, output).await,
        Some(("remote", args)) => remote::execute(args, environment, format, stdin, output).await,
        Some(("__noop-opener", sub)) => {
            let extra: Vec<OsString> = sub
                .get_many::<String>("args")
                .map(|vals| vals.map(OsString::from).collect())
                .unwrap_or_default();
            Ok(sandbox::run_noop_opener(&extra))
        }
        Some(("__worker", sub)) => {
            let method = AuthMethod::from_str(sub.get_one::<String>("method").unwrap())
                .map_err(AuthError::InvalidInput)?;
            let worker_args = WorkerArgs {
                session_id: sub.get_one::<String>("session").unwrap().clone(),
                runtime_dir,
                provider: sub.get_one::<String>("provider").unwrap().clone(),
                method,
                ttl_secs: *sub.get_one::<u64>("ttl").unwrap(),
                start_timeout_secs: *sub.get_one::<u64>("start-timeout").unwrap(),
                provider_bin: sub.get_one::<PathBuf>("provider-bin").cloned(),
                home: sub.get_one::<PathBuf>("home").cloned(),
                claude_console: sub.get_flag("console"),
                claude_sso: sub.get_flag("sso"),
                claude_email: sub.get_one::<String>("email").cloned(),
                account: sub.get_one::<String>("account").cloned(),
            };
            Ok(worker::run_worker(worker_args).await)
        }
        Some(("mcp", subject)) => match subject.subcommand() {
            Some(("serve", leaf)) => {
                let mut provider_bins = BTreeMap::new();
                for (name, path) in leaf
                    .get_many::<(String, PathBuf)>("provider-bin")
                    .into_iter()
                    .flatten()
                {
                    let adapter = registry.get(name)?;
                    provider_bins.insert(adapter.id().to_owned(), path.clone());
                }
                let config = crate::mcp::McpConfig {
                    runtime_dir,
                    worker_exe: environment.worker_exe.clone(),
                    fold_home: environment.home.clone(),
                    provider_home: leaf.get_one::<PathBuf>("home").cloned(),
                    provider_bins,
                    url: leaf.get_one::<url::Url>("url").map(|u| u.to_string()),
                    token_file: leaf.get_one::<PathBuf>("token-file").cloned(),
                    dashboard_token_file: leaf.get_one::<PathBuf>("dashboard-token-file").cloned(),
                    trusted_user: leaf.get_one::<(String, String)>("trusted-user").cloned(),
                    allow_insecure_http: leaf.get_flag("allow-insecure-http"),
                };
                if let Some(&listen) = leaf.get_one::<SocketAddr>("listen") {
                    let auth = AuthMode::from_str(leaf.get_one::<String>("auth").unwrap())
                        .map_err(AuthError::Usage)?;
                    runtime::validate_auth_mode(auth, &listen)?;
                    let token = match (auth, leaf.get_one::<PathBuf>("mcp-token-file")) {
                        (AuthMode::Token, Some(path)) => Some(runtime::load_or_create_token(path)?),
                        (AuthMode::Token, None) => std::env::var("AGENT_AUTH_MCP_TOKEN")
                            .ok()
                            .map(|s| s.trim().to_owned())
                            .filter(|s| !s.is_empty()),
                        _ => None,
                    };
                    let mut sigterm = tokio::signal::unix::signal(SignalKind::terminate())?;
                    let bound =
                        crate::mcp::http::BoundHttpMcp::bind(crate::mcp::http::HttpMcpOptions {
                            listen,
                            auth,
                            token,
                            config,
                        })
                        .await?;
                    let report = serde_json::json!({
                        "schema_version": SCHEMA_VERSION,
                        "status": "running",
                        "transport": "streamable_http",
                        "listen": bound.local_addr().to_string(),
                        "auth": bound.auth_mode(),
                        "endpoint": format!("http://{}/mcp", bound.local_addr()),
                    });
                    render::write_folded(output, &format!("{report}\n"), home_ref)?;
                    output.flush()?;
                    bound
                        .run(async move {
                            tokio::select! {
                                _ = tokio::signal::ctrl_c() => {}
                                _ = sigterm.recv() => {}
                            }
                        })
                        .await?;
                    Ok(0)
                } else {
                    crate::mcp::serve_io(stdin, output, config).await?;
                    Ok(0)
                }
            }
            _ => unreachable!(),
        },
        Some(("completion", subject)) => {
            use clap_complete::Generator;
            let leaf = subject.subcommand().unwrap().1;
            let shell: clap_complete::Shell = leaf
                .get_one::<String>("shell")
                .unwrap()
                .parse()
                .map_err(AuthError::InvalidInput)?;
            let mut tree = if leaf.get_flag("no-descriptions") {
                without_descriptions(cmd)
            } else {
                cmd
            };
            tree.set_bin_name("agent-auth");
            tree.build();
            shell.try_generate(&tree, output)?;
            Ok(0)
        }
        Some(("provider", subject)) => match subject.subcommand() {
            Some(("list", _)) => {
                let report = ProviderListReport {
                    schema_version: SCHEMA_VERSION,
                    providers: registry.descriptors(&BTreeMap::new()),
                };
                render::render_provider_list(output, &report, format, home_ref)?;
                Ok(0)
            }
            Some(("status", leaf)) => {
                let explicit_bin = leaf
                    .get_one::<PathBuf>("provider-bin")
                    .map(PathBuf::as_path);
                let home_override = leaf.get_one::<PathBuf>("home").cloned();
                let timeout = Duration::from_secs(*leaf.get_one::<u64>("timeout").unwrap());
                store::ensure_runtime_dir(&runtime_dir)?;
                let sandbox = Arc::new(Sandbox::new_for_exe(
                    &runtime_dir,
                    "status",
                    &environment.worker_exe,
                )?);

                if let Some(provider_id) = leaf.get_one::<String>("provider") {
                    let adapter = registry.get(provider_id)?;
                    let account = leaf.get_one::<String>("account").cloned();
                    crate::providers::require_account_support(
                        adapter.as_ref(),
                        account.as_deref(),
                    )?;
                    let mut ctx = registry.build_context(
                        adapter.as_ref(),
                        explicit_bin,
                        home_override,
                        sandbox,
                    )?;
                    ctx.account = account;
                    let report = adapter.status(&ctx, timeout).await?;
                    render::render_provider_status(output, &report, format, home_ref)?;
                    Ok(0)
                } else {
                    if explicit_bin.is_some() {
                        return Err(AuthError::InvalidInput(
                            "--provider-bin requires naming a single provider".into(),
                        ));
                    }
                    let mut reports = Vec::new();
                    for adapter in registry.all() {
                        let report = match registry.build_context(
                            adapter.as_ref(),
                            None,
                            home_override.clone(),
                            Arc::clone(&sandbox),
                        ) {
                            Ok(ctx) => match adapter.status(&ctx, timeout).await {
                                Ok(r) => r,
                                Err(err) => ProviderStatusReport {
                                    schema_version: SCHEMA_VERSION,
                                    provider: adapter.id().to_owned(),
                                    status: ProviderAuthState::Error,
                                    account: None,
                                    accounts: Vec::new(),
                                    error: Some(err.to_detail(home_ref)),
                                },
                            },
                            Err(AuthError::ProviderNotFound { .. }) => continue,
                            Err(err) => ProviderStatusReport {
                                schema_version: SCHEMA_VERSION,
                                provider: adapter.id().to_owned(),
                                status: ProviderAuthState::Error,
                                account: None,
                                accounts: Vec::new(),
                                error: Some(err.to_detail(home_ref)),
                            },
                        };
                        reports.push(report);
                    }
                    let list = ProviderStatusListReport {
                        schema_version: SCHEMA_VERSION,
                        providers: reports,
                    };
                    render::render_provider_status_list(output, &list, format, home_ref)?;
                    Ok(0)
                }
            }
            Some(("usage", leaf)) => {
                let explicit_bin = leaf
                    .get_one::<PathBuf>("provider-bin")
                    .map(PathBuf::as_path);
                let home_override = leaf.get_one::<PathBuf>("home").cloned();
                let timeout = Duration::from_secs(*leaf.get_one::<u64>("timeout").unwrap());
                store::ensure_runtime_dir(&runtime_dir)?;
                let sandbox = Arc::new(Sandbox::new_for_exe(
                    &runtime_dir,
                    "usage",
                    &environment.worker_exe,
                )?);

                if let Some(provider_id) = leaf.get_one::<String>("provider") {
                    let adapter = registry.get(provider_id)?;
                    if !adapter.supports_usage() {
                        return Err(adapter.unsupported("usage"));
                    }
                    let account = leaf.get_one::<String>("account").cloned();
                    crate::providers::require_account_support(
                        adapter.as_ref(),
                        account.as_deref(),
                    )?;
                    let mut ctx = registry.build_context(
                        adapter.as_ref(),
                        explicit_bin,
                        home_override,
                        sandbox,
                    )?;
                    ctx.account = account;
                    let report = adapter.usage(&ctx, timeout).await?;
                    render::render_provider_usage(output, &report, format, home_ref)?;
                    Ok(0)
                } else {
                    if explicit_bin.is_some() {
                        return Err(AuthError::InvalidInput(
                            "--provider-bin requires naming a single provider".into(),
                        ));
                    }
                    let mut set = tokio::task::JoinSet::new();
                    let fold_home = environment.home.clone();
                    for (idx, adapter) in registry.all().iter().cloned().enumerate() {
                        let ctx_res = registry.build_context(
                            adapter.as_ref(),
                            None,
                            home_override.clone(),
                            Arc::clone(&sandbox),
                        );
                        if matches!(ctx_res, Err(AuthError::ProviderNotFound { .. })) {
                            continue;
                        }
                        let fold_home = fold_home.clone();
                        set.spawn(async move {
                            let report = match ctx_res {
                                Ok(ctx) => adapter.usage(&ctx, timeout).await,
                                Err(err) => Err(err),
                            }
                            .unwrap_or_else(|err| {
                                ProviderUsageReport {
                                    schema_version: SCHEMA_VERSION,
                                    provider: adapter.id().to_owned(),
                                    status: if matches!(err, AuthError::UnsupportedOperation { .. })
                                    {
                                        ProviderUsageState::Unavailable
                                    } else {
                                        ProviderUsageState::Error
                                    },
                                    plan: None,
                                    buckets: Vec::new(),
                                    extra_usage: None,
                                    error: Some(err.to_detail(fold_home.as_deref())),
                                }
                            });
                            (idx, report)
                        });
                    }
                    let mut indexed = Vec::new();
                    while let Some(res) = set.join_next().await {
                        if let Ok(pair) = res {
                            indexed.push(pair);
                        }
                    }
                    indexed.sort_by_key(|(idx, _)| *idx);
                    let list = ProviderUsageListReport {
                        schema_version: SCHEMA_VERSION,
                        providers: indexed.into_iter().map(|(_, r)| r).collect(),
                    };
                    render::render_provider_usage_list(output, &list, format, home_ref)?;
                    Ok(0)
                }
            }
            Some(("login", leaf)) => {
                let provider_id = leaf.get_one::<String>("provider").unwrap();
                let adapter = registry.get(provider_id)?;
                let choice = AuthMethodChoice::from_str(leaf.get_one::<String>("method").unwrap())
                    .map_err(AuthError::InvalidInput)?;
                let method = adapter.resolve_method(choice)?;
                let account = leaf.get_one::<String>("account").cloned();
                crate::providers::require_account_support(adapter.as_ref(), account.as_deref())?;
                let opts = StartSessionOptions {
                    worker_exe: environment.worker_exe.clone(),
                    runtime_dir,
                    provider: adapter.id().to_owned(),
                    method,
                    ttl_secs: *leaf.get_one::<u64>("ttl").unwrap(),
                    start_timeout_secs: *leaf.get_one::<u64>("start-timeout").unwrap(),
                    provider_bin: leaf.get_one::<PathBuf>("provider-bin").cloned(),
                    home: leaf.get_one::<PathBuf>("home").cloned(),
                    claude_console: leaf.get_flag("console"),
                    claude_sso: leaf.get_flag("sso"),
                    claude_email: leaf.get_one::<String>("email").cloned(),
                    account,
                };
                let snapshot = worker::start_detached_session(&opts).await?;
                render::render_session_snapshot(output, &snapshot, format, home_ref)?;
                Ok(0)
            }
            Some(("logout", leaf)) => {
                let provider_id = leaf.get_one::<String>("provider").unwrap();
                let adapter = registry.get(provider_id)?;
                if !adapter.supports_logout() {
                    return Err(adapter.unsupported("logout"));
                }
                let account = leaf.get_one::<String>("account").cloned();
                crate::providers::require_account_support(adapter.as_ref(), account.as_deref())?;
                let explicit_bin = leaf
                    .get_one::<PathBuf>("provider-bin")
                    .map(PathBuf::as_path);
                let home_override = leaf.get_one::<PathBuf>("home").cloned();
                let timeout = Duration::from_secs(*leaf.get_one::<u64>("timeout").unwrap());
                store::ensure_runtime_dir(&runtime_dir)?;
                let sandbox = Arc::new(Sandbox::new_for_exe(
                    &runtime_dir,
                    "logout",
                    &environment.worker_exe,
                )?);
                let mut ctx = registry.build_context(
                    adapter.as_ref(),
                    explicit_bin,
                    home_override,
                    sandbox,
                )?;
                ctx.account = account;
                adapter.logout(&ctx, timeout).await?;
                let report = ProviderLogoutReport {
                    schema_version: SCHEMA_VERSION,
                    provider: adapter.id().to_owned(),
                    status: "logged_out".into(),
                };
                render::render_provider_logout(output, &report, format, home_ref)?;
                Ok(0)
            }
            Some(("switch", leaf)) => {
                let provider_id = leaf.get_one::<String>("provider").unwrap();
                let adapter = registry.get(provider_id)?;
                if !adapter.supports_account_switch() {
                    return Err(adapter.unsupported("switch"));
                }
                let account = leaf.get_one::<String>("account").unwrap();
                let explicit_bin = leaf
                    .get_one::<PathBuf>("provider-bin")
                    .map(PathBuf::as_path);
                let home_override = leaf.get_one::<PathBuf>("home").cloned();
                let timeout = Duration::from_secs(*leaf.get_one::<u64>("timeout").unwrap());
                store::ensure_runtime_dir(&runtime_dir)?;
                let sandbox = Arc::new(Sandbox::new_for_exe(
                    &runtime_dir,
                    "switch",
                    &environment.worker_exe,
                )?);
                let ctx = registry.build_context(
                    adapter.as_ref(),
                    explicit_bin,
                    home_override,
                    sandbox,
                )?;
                let _github = if adapter.id() == "gh" {
                    Some(store::lock_github_operation(&runtime_dir, timeout).await?)
                } else {
                    None
                };
                adapter.switch_account(&ctx, account, timeout).await?;
                let report = adapter.status(&ctx, timeout).await?;
                render::render_provider_status(output, &report, format, home_ref)?;
                Ok(0)
            }
            _ => unreachable!(),
        },
        Some(("dashboard", subject)) => match subject.subcommand() {
            Some(("serve", leaf)) => {
                let listen = *leaf.get_one::<SocketAddr>("listen").unwrap();
                let auth = AuthMode::from_str(leaf.get_one::<String>("auth").unwrap())
                    .map_err(AuthError::Usage)?;
                runtime::validate_auth_mode(auth, &listen)?;
                let providers = config::providers(
                    leaf.get_one::<PathBuf>("config").map(PathBuf::as_path),
                    home_ref,
                )?
                .unwrap_or_else(|| {
                    let hosted = leaf.contains_id("hub")
                        || leaf.contains_id("public-url")
                        || !listen.ip().is_loopback();
                    if hosted {
                        Vec::new()
                    } else {
                        registry.all().iter().map(|a| a.id().to_owned()).collect()
                    }
                });
                let mut provider_bins = BTreeMap::new();
                for (name, path) in leaf
                    .get_many::<(String, PathBuf)>("provider-bin")
                    .into_iter()
                    .flatten()
                {
                    let adapter = registry.get(name)?;
                    provider_bins.insert(adapter.id().to_owned(), path.clone());
                }
                let token = match (auth, leaf.get_one::<PathBuf>("token-file")) {
                    (AuthMode::Token, Some(path)) => Some(runtime::load_or_create_token(path)?),
                    _ => None,
                };
                let hub = match (
                    leaf.get_one::<url::Url>("hub"),
                    leaf.get_one::<PathBuf>("hub-token-file"),
                ) {
                    (Some(url), Some(path)) => {
                        let mut link = HubLink::new(url, machines::read_token(path)?)?;
                        link.display_name = leaf.get_one::<String>("display-name").cloned();
                        Some(link)
                    }
                    _ => None,
                };
                let opts = ServeOptions {
                    listen,
                    public_url: leaf.get_one::<url::Url>("public-url").cloned(),
                    token,
                    hub,
                    settings: DashboardSettings {
                        auth,
                        providers,
                        runtime_dir,
                        worker_exe: environment.worker_exe.clone(),
                        provider_home: leaf.get_one::<PathBuf>("home").cloned(),
                        provider_bins,
                        fold_home: environment.home.clone(),
                    },
                };
                let mut sigterm = tokio::signal::unix::signal(SignalKind::terminate())?;
                let bound = BoundDashboard::bind(opts).await?;
                let mut report = DashboardStatusReport::running(bound.state());
                report.url = Some(bound.state().access_url());
                render::render_dashboard_status(output, &report, format, home_ref)?;
                output.flush()?;
                bound
                    .run(async move {
                        tokio::select! {
                            _ = tokio::signal::ctrl_c() => {}
                            _ = sigterm.recv() => {}
                        }
                    })
                    .await?;
                Ok(0)
            }
            Some(("hub", leaf)) => {
                let listen = *leaf.get_one::<SocketAddr>("listen").unwrap();
                let auth = AuthMode::from_str(leaf.get_one::<String>("auth").unwrap())
                    .map_err(AuthError::Usage)?;
                let user_header = leaf
                    .get_one::<axum::http::HeaderName>("trusted-user-header")
                    .cloned();
                hub::validate_hub_auth(auth, &listen, user_header.as_ref())?;
                let mut machines = match leaf.get_one::<PathBuf>("machines") {
                    Some(path) => machines::load_machines(path)?,
                    None => Vec::new(),
                };
                machines.extend(
                    leaf.get_many::<machines::MachineEntry>("machine")
                        .into_iter()
                        .flatten()
                        .cloned(),
                );
                machines::check_unique(&machines)?;
                let token = match (auth, leaf.get_one::<PathBuf>("token-file")) {
                    (AuthMode::Token, Some(path)) => Some(runtime::load_or_create_token(path)?),
                    _ => None,
                };
                let opts = HubOptions {
                    runtime_dir,
                    codex_bin: leaf.get_one::<PathBuf>("provider-bin").cloned(),
                    listen,
                    connect_listen: *leaf.get_one::<SocketAddr>("connect-listen").unwrap(),
                    public_url: leaf.get_one::<url::Url>("public-url").cloned(),
                    auth,
                    token,
                    user_header,
                    machines,
                };
                let mut sigterm = tokio::signal::unix::signal(SignalKind::terminate())?;
                let bound = BoundHub::bind(opts).await?;
                render::render_hub_status(output, bound.report(), format, home_ref)?;
                output.flush()?;
                bound
                    .run(async move {
                        tokio::select! {
                            _ = tokio::signal::ctrl_c() => {}
                            _ = sigterm.recv() => {}
                        }
                    })
                    .await?;
                Ok(0)
            }
            Some(("enroll", leaf)) => {
                let name = leaf.get_one::<String>("name").unwrap();
                let path = leaf.get_one::<PathBuf>("token-file").unwrap();
                let token = runtime::load_or_create_token(path)?;
                let entry = machines::MachineEntry {
                    name: name.clone(),
                    token_sha256: machines::hash_token(&token),
                };
                let report = EnrollReport {
                    schema_version: SCHEMA_VERSION,
                    name: name.clone(),
                    token_file: path.display().to_string(),
                    machines_line: entry.line(),
                    machine_flag: entry.flag(),
                };
                render::render_enroll(output, &report, format, home_ref)?;
                Ok(0)
            }
            Some(("probe", leaf)) => {
                let url = leaf.get_one::<url::Url>("url").unwrap();
                let secs = *leaf.get_one::<u64>("timeout").unwrap();
                let status = probe::probe(url, Duration::from_secs(secs)).await?;
                render::render_probe(output, url.as_str(), status, format, home_ref)?;
                Ok(0)
            }
            Some(("status", _)) => {
                let report = match runtime::read_live_state(&runtime_dir) {
                    Some(state) => DashboardStatusReport::running(&state),
                    None => DashboardStatusReport::stopped(),
                };
                render::render_dashboard_status(output, &report, format, home_ref)?;
                Ok(0)
            }
            Some(("url", _)) => {
                let state =
                    runtime::read_live_state(&runtime_dir).ok_or(AuthError::DashboardNotRunning)?;
                let report = DashboardUrlReport {
                    schema_version: SCHEMA_VERSION,
                    url: state.access_url(),
                };
                render::render_dashboard_url(output, &report, format, home_ref)?;
                Ok(0)
            }
            _ => unreachable!(),
        },
        Some(("session", subject)) => match subject.subcommand() {
            Some(("submit", leaf)) => {
                let session_id = leaf.get_one::<String>("session-id").unwrap();
                let timeout_secs = *leaf.get_one::<u64>("timeout").unwrap();
                let expected_kind = client::query_status(&runtime_dir, session_id)
                    .await
                    .ok()
                    .and_then(|snapshot| snapshot.expected_input)
                    .map(|expected| expected.kind);
                let input = if leaf.get_flag("input-stdin") {
                    let mut buf = String::new();
                    stdin.read_to_string(&mut buf)?;
                    if expected_kind == Some(crate::protocol::ExpectedInputKind::Secret) {
                        if buf.ends_with('\n') {
                            buf.pop();
                        }
                        if buf.ends_with('\r') {
                            buf.pop();
                        }
                    }
                    Some(buf)
                } else {
                    if expected_kind == Some(crate::protocol::ExpectedInputKind::Secret) {
                        return Err(AuthError::InvalidInput(
                            "API keys cannot be passed as command arguments. Use --input-stdin or the dashboard input.".into(),
                        ));
                    }
                    leaf.get_one::<String>("input").cloned()
                };
                let snapshot =
                    client::submit_input(&runtime_dir, session_id, input, timeout_secs).await?;
                handle_session_terminal_result(output, snapshot, format, home_ref)
            }
            Some(("wait", leaf)) => {
                let session_id = leaf.get_one::<String>("session-id").unwrap();
                let timeout_secs = *leaf.get_one::<u64>("timeout").unwrap();
                let snapshot = client::wait_session(&runtime_dir, session_id, timeout_secs).await?;
                handle_session_terminal_result(output, snapshot, format, home_ref)
            }
            Some(("status", leaf)) => {
                let session_id = leaf.get_one::<String>("session-id").unwrap();
                let snapshot = client::query_status(&runtime_dir, session_id).await?;
                render::render_session_snapshot(output, &snapshot, format, home_ref)?;
                Ok(0)
            }
            Some(("list", _)) => {
                let sessions = store::list_active_sessions(&runtime_dir).await?;
                let report = SessionListReport {
                    schema_version: SCHEMA_VERSION,
                    sessions,
                };
                render::render_session_list(output, &report, format, home_ref)?;
                Ok(0)
            }
            Some(("cancel", leaf)) => {
                let session_id = leaf.get_one::<String>("session-id").unwrap();
                let snapshot = client::cancel_session(&runtime_dir, session_id).await?;
                handle_session_terminal_result(output, snapshot, format, home_ref)
            }
            _ => unreachable!(),
        },
        _ => unreachable!(),
    }
}

fn handle_session_terminal_result(
    output: &mut dyn Write,
    snapshot: crate::protocol::SessionSnapshot,
    format: OutputFormat,
    home: Option<&std::path::Path>,
) -> Result<i32> {
    match snapshot.status {
        SessionState::Authenticated | SessionState::Cancelled => {
            render::render_session_snapshot(output, &snapshot, format, home)?;
            Ok(0)
        }
        SessionState::Failed => {
            Err(snapshot
                .error
                .map(AuthError::from_detail)
                .unwrap_or_else(|| AuthError::ProviderFailed {
                    provider: snapshot.provider,
                    reason: FailureReason::AuthorizationFailed,
                    message: "Authentication failed.".into(),
                }))
        }
        SessionState::Expired => Err(AuthError::SessionExpired(snapshot.session_id)),
        SessionState::Starting | SessionState::AwaitingInput | SessionState::Exchanging => {
            render::render_session_snapshot(output, &snapshot, format, home)?;
            Err(AuthError::Pending(Box::new(snapshot)))
        }
    }
}

fn without_descriptions(command: Command) -> Command {
    command
        .about(None::<&'static str>)
        .long_about(None::<&'static str>)
        .mut_args(|argument| {
            argument
                .help(None::<&'static str>)
                .long_help(None::<&'static str>)
        })
        .mut_subcommands(without_descriptions)
}

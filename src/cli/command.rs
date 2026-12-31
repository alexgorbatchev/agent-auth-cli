use clap::{Arg, ArgAction, Command};
use cli_command_kit::{HelpOptions, Mode, SkillSource};
use std::{net::SocketAddr, path::PathBuf};

fn parse_public_url(value: &str) -> Result<url::Url, String> {
    let url = url::Url::parse(value).map_err(|err| format!("invalid URL {value:?}: {err}"))?;
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
        return Err(format!("expected an http or https URL, got {value:?}"));
    }
    Ok(url)
}

fn parse_trusted_user(value: &str) -> Result<(String, String), String> {
    let Some((name, val)) = value.split_once('=') else {
        return Err(format!(
            "expected HEADER=VALUE for --trusted-user, got {value:?}"
        ));
    };
    let name = name.trim();
    let val = val.trim();
    axum::http::HeaderName::from_bytes(name.as_bytes())
        .map_err(|_| format!("invalid header name {name:?}"))?;
    if val.is_empty() || axum::http::HeaderValue::from_str(val).is_err() {
        return Err(format!("invalid header value {val:?}"));
    }
    Ok((name.to_owned(), val.to_owned()))
}

fn parse_header_name(value: &str) -> Result<axum::http::HeaderName, String> {
    axum::http::HeaderName::from_bytes(value.trim().as_bytes())
        .map_err(|_| format!("invalid header name {value:?}"))
}

pub fn help_options() -> HelpOptions {
    HelpOptions {
        disable_completion: true,
        skill: Some(
            SkillSource::new("alexgorbatchev/agent-auth-cli", "main")
                .expect("the fixed skill source names a GitHub repository"),
        ),
        ..Default::default()
    }
}

pub fn command(mode: Mode) -> Command {
    let provider_bin_arg = || {
        Arg::new("provider-bin")
            .long("provider-bin")
            .value_name("path")
            .value_parser(clap::value_parser!(PathBuf))
            .help("Override the provider CLI executable path")
    };
    let home_arg = || {
        Arg::new("home")
            .long("home")
            .value_name("dir")
            .value_parser(clap::value_parser!(PathBuf))
            .help("Override the provider home directory")
    };

    let root = Command::new("agent-auth")
        .about("Non-blocking sign-in for command-line tools")
        .disable_version_flag(true)
        .arg_required_else_help(true)
        .arg(
            Arg::new("version")
                .long("version")
                .global(true)
                .action(ArgAction::SetTrue)
                .help("Print the raw version string"),
        )
        .arg(
            Arg::new("json")
                .long("json")
                .global(true)
                .action(ArgAction::SetTrue)
                .help("Print machine-readable JSON output"),
        )
        .arg(
            Arg::new("runtime-dir")
                .long("runtime-dir")
                .value_name("dir")
                .env("AGENT_AUTH_RUNTIME_DIR")
                .global(true)
                .value_parser(clap::value_parser!(PathBuf))
                .help("Override the per-user runtime socket directory"),
        )
        .subcommand(
            Command::new("provider")
                .about("Inspect and manage supported authentication providers")
                .subcommand_required(true)
                .subcommand(
                    Command::new("list")
                        .about("List supported providers, methods, and binary availability"),
                )
                .subcommand(
                    Command::new("status")
                        .about("Check authentication status for one provider or all installed providers")
                        .arg(
                            Arg::new("provider")
                                .value_name("name")
                                .help("Provider ID to inspect (see provider list); omit to check installed tools"),
                        )
                        .arg(provider_bin_arg())
                        .arg(home_arg())
                        .arg(
                            Arg::new("account")
                                .long("account")
                                .value_name("selector")
                                .help("Native account or profile selector from provider status (providers that support accounts)"),
                        )
                        .arg(
                            Arg::new("timeout")
                                .long("timeout")
                                .value_name("sec")
                                .default_value("15")
                                .value_parser(clap::value_parser!(u64))
                                .help("Status check timeout in seconds"),
                        ),
                )
                .subcommand(
                    Command::new("usage")
                        .about("Show quotas where supported for one provider or all installed providers")
                        .arg(
                            Arg::new("provider")
                                .value_name("name")
                                .help("Provider ID to inspect (see provider list); omit to check installed tools"),
                        )
                        .arg(provider_bin_arg())
                        .arg(home_arg())
                        .arg(
                            Arg::new("account")
                                .long("account")
                                .value_name("selector")
                                .help("Native account or profile selector from provider status (providers that support accounts)"),
                        )
                        .arg(
                            Arg::new("timeout")
                                .long("timeout")
                                .value_name("sec")
                                .default_value("15")
                                .value_parser(clap::value_parser!(u64))
                                .help("Usage fetch timeout in seconds"),
                        ),
                )
                .subcommand(
                    Command::new("login")
                        .about("Start a non-blocking sign-in session and return the auth URL")
                        .arg(
                            Arg::new("provider")
                                .value_name("name")
                                .required(true)
                                .help("Provider ID to sign in (see provider list). For twg, set TWG_SITE and optionally TWG_PROFILE on this machine"),
                        )
                        .arg(
                            Arg::new("method")
                                .long("method")
                                .value_name("name")
                                .default_value("auto")
                                .value_parser(["auto", "device", "oauth", "pairing", "api_key"])
                                .help("Authentication method; auto prefers device when supported"),
                        )
                        .arg(
                            Arg::new("ttl")
                                .long("ttl")
                                .value_name("sec")
                                .default_value("900")
                                .value_parser(clap::value_parser!(u64))
                                .help("Maximum session lifetime in seconds"),
                        )
                        .arg(
                            Arg::new("start-timeout")
                                .long("start-timeout")
                                .value_name("sec")
                                .default_value("20")
                                .value_parser(clap::value_parser!(u64))
                                .help("Startup timeout in seconds while waiting for the auth URL"),
                        )
                        .arg(provider_bin_arg())
                        .arg(home_arg())
                        .arg(
                            Arg::new("account")
                                .long("account")
                                .value_name("selector")
                                .help("Native account or profile selector from provider status (providers that support accounts)"),
                        )
                        .arg(
                            Arg::new("console")
                                .long("console")
                                .action(ArgAction::SetTrue)
                                .help("Use Anthropic Console API billing (claude only)"),
                        )
                        .arg(
                            Arg::new("sso")
                                .long("sso")
                                .action(ArgAction::SetTrue)
                                .help("Use SSO sign-in (claude only)"),
                        )
                        .arg(
                            Arg::new("email")
                                .long("email")
                                .value_name("addr")
                                .help("Prefill email address on the login page (claude only)"),
                        ),
                )
                .subcommand(
                    Command::new("logout")
                        .about("Sign out of a provider using its native logout")
                        .arg(
                            Arg::new("provider")
                                .value_name("name")
                                .required(true)
                                .help("Provider ID to sign out. For twg this removes the selected profile and all its local tokens"),
                        )
                        .arg(provider_bin_arg())
                        .arg(home_arg())
                        .arg(
                            Arg::new("account")
                                .long("account")
                                .value_name("selector")
                                .help("Native account or profile selector from provider status (providers that support accounts)"),
                        )
                        .arg(
                            Arg::new("timeout")
                                .long("timeout")
                                .value_name("sec")
                                .default_value("15")
                                .value_parser(clap::value_parser!(u64))
                                .help("Logout timeout in seconds"),
                        ),
                )
                .subcommand(
                    Command::new("switch")
                        .about("Select the active account for a provider with native account switching")
                        .arg(
                            Arg::new("provider")
                                .value_name("name")
                                .required(true)
                                .help("Provider ID whose active account changes"),
                        )
                        .arg(
                            Arg::new("account")
                                .value_name("selector")
                                .required(true)
                                .help("Account selector from provider status"),
                        )
                        .arg(provider_bin_arg())
                        .arg(home_arg())
                        .arg(
                            Arg::new("timeout")
                                .long("timeout")
                                .value_name("sec")
                                .default_value("15")
                                .value_parser(clap::value_parser!(u64))
                                .help("Switch timeout in seconds"),
                        ),
                ),
        )
        .subcommand(
            Command::new("session")
                .about("Manage active OAuth sign-in sessions")
                .subcommand_required(true)
                .subcommand(
                    Command::new("submit")
                        .about("Submit user code or callback URL and wait for authentication")
                        .arg(
                            Arg::new("session-id")
                                .value_name("id")
                                .required(true)
                                .help("Active session identifier"),
                        )
                        .arg(
                            Arg::new("input")
                                .long("input")
                                .value_name("text")
                                .conflicts_with("input-stdin")
                                .help("Authorization code or callback URL from the user"),
                        )
                        .arg(
                            Arg::new("input-stdin")
                                .long("input-stdin")
                                .action(ArgAction::SetTrue)
                                .conflicts_with("input")
                                .help("Read authorization code or callback URL from stdin"),
                        )
                        .arg(
                            Arg::new("timeout")
                                .long("timeout")
                                .value_name("sec")
                                .default_value("120")
                                .value_parser(clap::value_parser!(u64))
                                .help("Completion wait timeout in seconds"),
                        ),
                )
                .subcommand(
                    Command::new("wait")
                        .about("Wait for an active session to complete without pasting input")
                        .arg(
                            Arg::new("session-id")
                                .value_name("id")
                                .required(true)
                                .help("Active session identifier"),
                        )
                        .arg(
                            Arg::new("timeout")
                                .long("timeout")
                                .value_name("sec")
                                .default_value("300")
                                .value_parser(clap::value_parser!(u64))
                                .help("Wait timeout in seconds"),
                        ),
                )
                .subcommand(
                    Command::new("status")
                        .about("Inspect the current state of an active session")
                        .arg(
                            Arg::new("session-id")
                                .value_name("id")
                                .required(true)
                                .help("Active session identifier"),
                        ),
                )
                .subcommand(Command::new("list").about("List active authentication sessions"))
                .subcommand(
                    Command::new("cancel")
                        .about("Cancel an active authentication session")
                        .arg(
                            Arg::new("session-id")
                                .value_name("id")
                                .required(true)
                                .help("Active session identifier"),
                        ),
                ),
        )
        .subcommand(
            super::token::command(),
        )
        .subcommand(
            super::ssh::command(false)).subcommand(
            super::remote::command(),
        )
        .subcommand(
            Command::new("dashboard")
                .about("Run and inspect the web sign-in dashboard")
                .subcommand_required(true)
                .subcommand(
                    Command::new("serve")
                        .about("Serve the dashboard in the foreground until SIGINT or SIGTERM")
                        .arg(
                            Arg::new("config")
                                .long("config")
                                .value_name("path")
                                .value_parser(clap::value_parser!(PathBuf))
                                .help("Read optional dashboard.providers allowlist from TOML (default: $XDG_CONFIG_HOME/agent-auth/config.toml or ~/.config/agent-auth/config.toml; use [\"*\"] to enable all registered tools; when omitted, discover installed tools on standalone loopback and enable none with --hub, --public-url or a non-loopback listener)"),
                        )
                        .arg(
                            Arg::new("listen")
                                .long("listen")
                                .value_name("addr:port")
                                .default_value("127.0.0.1:7878")
                                .value_parser(clap::value_parser!(SocketAddr))
                                .help("Socket address to listen on"),
                        )
                        .arg(
                            Arg::new("public-url")
                                .long("public-url")
                                .value_name("url")
                                .value_parser(parse_public_url)
                                .help("External base URL for printed links and the allowed Origin"),
                        )
                        .arg(
                            Arg::new("auth")
                                .long("auth")
                                .value_name("mode")
                                .default_value("token")
                                .value_parser(["token", "none"])
                                .help("Access control; none is allowed only on a loopback listener"),
                        )
                        .arg(
                            Arg::new("token-file")
                                .long("token-file")
                                .value_name("path")
                                .value_parser(clap::value_parser!(PathBuf))
                                .help("Read the access token from this file, creating it (0600) when missing"),
                        )
                        .arg(home_arg())
                        .arg(
                            Arg::new("provider-bin")
                                .long("provider-bin")
                                .value_name("name=path")
                                .action(ArgAction::Append)
                                .value_parser(crate::dashboard::runtime::parse_provider_bin)
                                .help("Override one provider CLI executable path (repeatable)"),
                        )
                        .arg(
                            Arg::new("hub")
                                .long("hub")
                                .value_name("url")
                                .requires("hub-token-file")
                                .value_parser(parse_public_url)
                                .help("Connect to a hub's connector address (https://, or http:// on loopback)"),
                        )
                        .arg(
                            Arg::new("display-name")
                                .long("display-name")
                                .value_name("name")
                                .requires("hub")
                                .value_parser(crate::dashboard::machines::parse_display_name)
                                .help("Human-readable host label on the hub (1–80 characters; defaults to enrolled name)"),
                        )
                        .arg(
                            Arg::new("hub-token-file")
                                .long("hub-token-file")
                                .value_name("path")
                                .requires("hub")
                                .value_parser(clap::value_parser!(PathBuf))
                                .help("This machine's hub token, created by `dashboard enroll`"),
                        ),
                )
                .subcommand(
                    Command::new("hub")
                        .arg(provider_bin_arg().help("Override the hub Codex executable for fleet sign-in"))
                        .about("Serve one page for every enrolled machine until SIGINT or SIGTERM")
                        .arg(
                            Arg::new("machines")
                                .long("machines")
                                .value_name("path")
                                .required_unless_present("machine")
                                .value_parser(clap::value_parser!(PathBuf))
                                .help("File of `<name> sha256:<hex>` lines printed by `dashboard enroll`"),
                        )
                        .arg(
                            Arg::new("machine")
                                .long("machine")
                                .value_name("name=sha256:hex")
                                .action(ArgAction::Append)
                                .value_parser(crate::dashboard::machines::parse_machine_flag)
                                .help("Enroll one machine, as printed by `dashboard enroll` (repeatable)"),
                        )
                        .arg(
                            Arg::new("listen")
                                .long("listen")
                                .value_name("addr:port")
                                .default_value("127.0.0.1:7880")
                                .value_parser(clap::value_parser!(SocketAddr))
                                .help("Socket address for the page"),
                        )
                        .arg(
                            Arg::new("connect-listen")
                                .long("connect-listen")
                                .value_name("addr:port")
                                .default_value("127.0.0.1:7881")
                                .value_parser(clap::value_parser!(SocketAddr))
                                .help("Socket address machines connect to"),
                        )
                        .arg(
                            Arg::new("public-url")
                                .long("public-url")
                                .value_name("url")
                                .value_parser(parse_public_url)
                                .help("External base URL of the page for printed links and the allowed Origin"),
                        )
                        .arg(
                            Arg::new("auth")
                                .long("auth")
                                .value_name("mode")
                                .default_value("token")
                                .value_parser(["token", "none"])
                                .help("Access control for the page; none off loopback needs --trusted-user-header"),
                        )
                        .arg(
                            Arg::new("token-file")
                                .long("token-file")
                                .value_name("path")
                                .value_parser(clap::value_parser!(PathBuf))
                                .help("Read the page's access token from this file, creating it (0600) when missing"),
                        )
                        .arg(
                            Arg::new("trusted-user-header")
                                .long("trusted-user-header")
                                .value_name("name")
                                .value_parser(parse_header_name)
                                .help("Serve only requests carrying this header, set by the authenticating proxy"),
                        ),
                )
                .subcommand(
                    Command::new("enroll")
                        .about("Create a machine's hub token and print the line for the hub's machines file")
                        .arg(
                            Arg::new("name")
                                .value_name("name")
                                .required(true)
                                .value_parser(|v: &str| {
                                    crate::dashboard::machines::validate_name(v).map(|()| v.to_owned())
                                })
                                .help("Machine name shown on the hub"),
                        )
                        .arg(
                            Arg::new("token-file")
                                .long("token-file")
                                .value_name("path")
                                .required(true)
                                .value_parser(clap::value_parser!(PathBuf))
                                .help("Where this machine keeps its token, created (0600) when missing"),
                        ),
                )
                .subcommand(
                    Command::new("probe")
                        .about("Exit 0 when a local dashboard or hub address answers, for health checks")
                        .arg(
                            Arg::new("url")
                                .value_name("url")
                                .required(true)
                                .value_parser(parse_public_url)
                                .help("http:// address to request, for example http://127.0.0.1:7881/health"),
                        )
                        .arg(
                            Arg::new("timeout")
                                .long("timeout")
                                .value_name("sec")
                                .default_value("5")
                                .value_parser(clap::value_parser!(u64).range(1..))
                                .help("Request timeout in seconds"),
                        ),
                )
                .subcommand(
                    Command::new("status")
                        .about("Show whether a dashboard is running for the runtime directory"),
                )
                .subcommand(
                    Command::new("url").about("Print the running dashboard's access link"),
                ),
        )
        .subcommand(
            Command::new("mcp")
                .about("Run the Model Context Protocol (MCP) server for AI agents")
                .subcommand_required(true)
                .subcommand(
                    Command::new("serve")
                        .about("Serve agent-auth capabilities over MCP stdio or Streamable HTTP (JSON-RPC 2.0)")
                        .arg(
                            Arg::new("listen")
                                .long("listen")
                                .value_name("addr:port")
                                .value_parser(clap::value_parser!(SocketAddr))
                                .help("Serve Streamable HTTP MCP on POST /mcp and GET /health instead of stdio"),
                        )
                        .arg(
                            Arg::new("auth")
                                .long("auth")
                                .value_name("mode")
                                .default_value("token")
                                .value_parser(["token", "none"])
                                .help("Access control for --listen; none is allowed only on loopback"),
                        )
                        .arg(
                            Arg::new("mcp-token-file")
                                .long("mcp-token-file")
                                .value_name("path")
                                .env("AGENT_AUTH_MCP_TOKEN_FILE")
                                .value_parser(clap::value_parser!(PathBuf))
                                .help("Bearer token file for --listen, created (0600) when missing"),
                        )
                        .arg(
                            Arg::new("url")
                                .long("url")
                                .value_name("url")
                                .env("AGENT_AUTH_URL")
                                .value_parser(parse_public_url)
                                .help("Default dashboard or hub base URL for remote, token, and fleet tools"),
                        )
                        .arg(
                            Arg::new("token-file")
                                .long("token-file")
                                .value_name("path")
                                .env("AGENT_AUTH_TOKEN_FILE")
                                .value_parser(clap::value_parser!(PathBuf))
                                .help("Default scoped CLI token file for remote tools"),
                        )
                        .arg(
                            Arg::new("dashboard-token-file")
                                .long("dashboard-token-file")
                                .value_name("path")
                                .env("AGENT_AUTH_DASHBOARD_TOKEN_FILE")
                                .value_parser(clap::value_parser!(PathBuf))
                                .help("Default dashboard or hub administrator token file for token and fleet tools"),
                        )
                        .arg(
                            Arg::new("trusted-user")
                                .long("trusted-user")
                                .value_name("header=value")
                                .env("AGENT_AUTH_TRUSTED_USER")
                                .value_parser(parse_trusted_user)
                                .help("Trusted proxy user header (HEADER=VALUE) for --auth none hubs on a private network"),
                        )
                        .arg(
                            Arg::new("allow-insecure-http")
                                .long("allow-insecure-http")
                                .action(ArgAction::SetTrue)
                                .help("Allow plain http:// --url for private internal networks (e.g. Docker Compose sidecars)"),
                        )
                        .arg(home_arg())
                        .arg(
                            Arg::new("provider-bin")
                                .long("provider-bin")
                                .value_name("name=path")
                                .action(ArgAction::Append)
                                .value_parser(crate::dashboard::runtime::parse_provider_bin)
                                .help("Override one provider CLI executable path (repeatable)"),
                        ),
                ),
        )
        .subcommand(
            Command::new("completion")
                .about("Generate shell completion scripts")
                .subcommand_required(true)
                .subcommand(
                    Command::new("script")
                        .about("Print a completion script for the selected shell")
                        .arg(
                            Arg::new("shell")
                                .value_name("shell")
                                .required(true)
                                .value_parser(["bash", "zsh", "fish", "powershell"])
                                .help("Target shell name"),
                        )
                        .arg(
                            Arg::new("no-descriptions")
                                .long("no-descriptions")
                                .action(ArgAction::SetTrue)
                                .help("Omit completion descriptions"),
                        ),
                ),
        )
        .subcommand(
            Command::new("__worker")
                .hide(true)
                .arg(Arg::new("session").long("session").required(true))
                .arg(Arg::new("provider").long("provider").required(true))
                .arg(Arg::new("method").long("method").required(true))
                .arg(
                    Arg::new("ttl")
                        .long("ttl")
                        .default_value("900")
                        .value_parser(clap::value_parser!(u64)),
                )
                .arg(
                    Arg::new("start-timeout")
                        .long("start-timeout")
                        .default_value("20")
                        .value_parser(clap::value_parser!(u64)),
                )
                .arg(provider_bin_arg())
                .arg(home_arg())
                .arg(
                    Arg::new("console")
                        .long("console")
                        .action(ArgAction::SetTrue),
                )
                .arg(Arg::new("sso").long("sso").action(ArgAction::SetTrue))
                .arg(Arg::new("email").long("email"))
                .arg(Arg::new("account").long("account")),
        )
        .subcommand(
            Command::new("__noop-opener").hide(true).arg(
                Arg::new("args")
                    .num_args(0..)
                    .trailing_var_arg(true)
                    .allow_hyphen_values(true),
            ),
        );

    cli_command_kit::setup(root, mode, &help_options()).expect("fixed command tree is valid")
}

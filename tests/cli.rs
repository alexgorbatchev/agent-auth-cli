use agent_auth_cli::{
    AuthError,
    cli::{self, Environment},
    protocol::{ErrorDetail, SCHEMA_VERSION},
};
use cli_command_kit::Mode;
use std::path::PathBuf;

fn test_env(mode: Mode, dir: &std::path::Path) -> Environment {
    Environment {
        mode,
        home: Some(dir.to_path_buf()),
        runtime_dir: dir.join("rt"),
        worker_exe: PathBuf::from(env!("CARGO_BIN_EXE_agent-auth")),
    }
}

#[test]
fn help_paths_include_agent_alert_and_human_tree_glyphs() {
    for mode in [Mode::Human, Mode::Agent] {
        for path in [
            vec![],
            vec!["provider"],
            vec!["provider", "list"],
            vec!["provider", "status"],
            vec!["provider", "usage"],
            vec!["provider", "login"],
            vec!["provider", "logout"],
            vec!["session"],
            vec!["session", "submit"],
            vec!["session", "wait"],
            vec!["session", "status"],
            vec!["session", "list"],
            vec!["session", "cancel"],
            vec!["dashboard"],
            vec!["dashboard", "serve"],
            vec!["dashboard", "status"],
            vec!["dashboard", "url"],
            vec!["completion"],
            vec!["completion", "script"],
            vec!["skill"],
            vec!["help"],
            vec!["help", "session"],
        ] {
            let is_help_sub = path.first() == Some(&"help");
            let mut args = vec!["agent-auth"];
            args.extend(path);
            if !is_help_sub {
                args.push("--help");
            }
            let err = cli::command(mode)
                .try_get_matches_from(args.clone())
                .unwrap_err();
            assert!(!err.use_stderr(), "{args:?}: {err}");
            let rendered = err.to_string();
            assert_eq!(
                rendered.starts_with("ALERT: Agents must read `AGENT=1 agent-auth skill`"),
                mode == Mode::Agent
            );
            if mode == Mode::Human && args == vec!["agent-auth", "--help"] {
                assert!(rendered.contains("├─") || rendered.contains("╰─"));
                assert!(rendered.contains("skill"));
                assert!(!rendered.contains("__worker"));
                assert!(!rendered.contains("__noop-opener"));
            }
        }
    }
}

#[tokio::test]
async fn provider_list_and_completion_render_cleanly_in_all_modes() {
    let tmp = tempfile::tempdir().unwrap();
    for mode in [Mode::Human, Mode::Agent] {
        let env = test_env(mode, tmp.path());
        let mut out = Vec::new();
        let rc = cli::execute(["agent-auth", "provider", "list"], &env, &mut out)
            .await
            .unwrap();
        assert_eq!(rc, 0);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("codex"));
        assert!(text.contains("claude"));
        assert!(text.contains("agy"));

        let mut json_out = Vec::new();
        cli::execute(
            ["agent-auth", "provider", "list", "--json"],
            &env,
            &mut json_out,
        )
        .await
        .unwrap();
        let val: serde_json::Value = serde_json::from_slice(&json_out).unwrap();
        assert_eq!(val["schema_version"], SCHEMA_VERSION);
        assert_eq!(val["providers"].as_array().unwrap().len(), 18);
        assert_eq!(val["providers"][0]["id"], "codex");
        assert_eq!(val["providers"][0]["default_method"], "device");
        assert_eq!(val["providers"][2]["id"], "agy");
        for descriptor in &val["providers"].as_array().unwrap()[..3] {
            assert_eq!(descriptor["supports_usage"], true);
            assert_eq!(descriptor["supports_logout"], true);
        }
        assert_eq!(val["providers"][2]["aliases"][0], "antigravity");
        assert!(text.contains("antigravity"));
        let opencode = val["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|provider| provider["id"] == "opencode")
            .unwrap();
        assert_eq!(opencode["binary"], "opencode");
        assert_eq!(opencode["default_method"], "device");
        assert_eq!(
            opencode["supported_methods"],
            serde_json::json!(["device", "api_key"])
        );
        assert_eq!(opencode["supports_usage"], true);
        assert_eq!(opencode["supports_logout"], true);

        let remote = cli::command(Mode::Agent)
            .try_get_matches_from([
                "agent-auth",
                "remote",
                "--url",
                "https://example.test",
                "--token-file",
                "/tmp/token",
                "login",
                "opencode",
                "--method",
                "api_key",
            ])
            .unwrap();
        let login = remote
            .subcommand_matches("remote")
            .unwrap()
            .subcommand_matches("login")
            .unwrap();
        assert_eq!(login.get_one::<String>("method").unwrap(), "api_key");
    }

    let env = test_env(Mode::Human, tmp.path());
    for extra in [vec![], vec!["--no-descriptions"]] {
        let mut out = Vec::new();
        let mut args = vec!["agent-auth", "completion", "script", "zsh"];
        args.extend(extra);
        let rc = cli::execute(args, &env, &mut out).await.unwrap();
        assert_eq!(rc, 0);
        assert!(!out.is_empty());
    }
}

#[tokio::test]
async fn error_handling_and_argument_validation() {
    let tmp = tempfile::tempdir().unwrap();
    let env = test_env(Mode::Agent, tmp.path());

    // Unsupported provider
    let err = cli::execute(
        ["agent-auth", "provider", "login", "nonexistent"],
        &env,
        &mut Vec::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code(), "unsupported_provider");
    assert_eq!(err.exit_code(), 1);

    // Unsupported method (device on claude)
    let err = cli::execute(
        [
            "agent-auth",
            "provider",
            "login",
            "claude",
            "--method",
            "device",
        ],
        &env,
        &mut Vec::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code(), "unsupported_method");

    // --provider-bin requires a single provider on provider status and provider usage
    for sub in ["status", "usage"] {
        let err = cli::execute(
            ["agent-auth", "provider", sub, "--provider-bin", "/bin/true"],
            &env,
            &mut Vec::new(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "invalid_input");
    }

    // Conflicting submit flags
    let err = cli::execute(
        [
            "agent-auth",
            "session",
            "submit",
            "0123456789abcdef",
            "--input",
            "abc",
            "--input-stdin",
        ],
        &env,
        &mut Vec::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.exit_code(), 2);

    // Missing session
    let err = cli::execute(
        ["agent-auth", "session", "status", "0123456789abcdef"],
        &env,
        &mut Vec::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code(), "session_not_found");

    // Agy (and its `antigravity` alias) logout reports a missing binary before launching it.
    // Always pass --provider-bin here: a real `agy` on PATH would sign the developer out.
    for name in ["agy", "antigravity"] {
        let err = cli::execute(
            [
                "agent-auth",
                "provider",
                "logout",
                name,
                "--provider-bin",
                "/nonexistent/agy",
            ],
            &env,
            &mut Vec::new(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "provider_not_found");
    }

    // ErrorDetail roundtrip conversions
    for code in [
        "provider_not_found",
        "unsupported_provider",
        "unsupported_method",
        "unsupported_operation",
        "session_not_found",
        "session_expired",
        "invalid_input",
        "callback_port_in_use",
        "timeout",
        "cancelled",
        "protocol_error",
        "provider_failed",
        "io_error",
        "json_error",
        "invalid_arguments",
        "future_code",
    ] {
        let converted = AuthError::from_detail(ErrorDetail {
            reason: Some("future_reason".into()),
            code: code.into(),
            message: "msg".into(),
            retryable: true,
            hint: Some("hint".into()),
        });
        assert_eq!(converted.code(), code);
        let detail = converted.to_detail(Some(tmp.path()));
        assert_eq!(detail.code, code);
        assert_eq!(detail.reason.as_deref(), Some("future_reason"));
        assert_eq!(detail.hint.as_deref(), Some("hint"));
        assert_eq!(detail.message, "msg");
        assert!(detail.retryable);
    }
}

#[test]
fn earlier_workers_can_omit_normalized_fields() {
    let account: agent_auth_cli::protocol::AccountInfo =
        serde_json::from_str(r#"{"email":"user@example.com"}"#).unwrap();
    assert!(account.identity.is_none());
    assert_eq!(account.credential_type.as_str(), "unknown");
    let detail: ErrorDetail =
        serde_json::from_str(r#"{"code":"provider_failed","message":"failure","retryable":false}"#)
            .unwrap();
    assert!(detail.reason.is_none());
}

#[test]
fn skill_install_help_and_existing_completion_work() {
    let binary = env!("CARGO_BIN_EXE_agent-auth");
    let install = std::process::Command::new(binary)
        .env("AGENT", "0")
        .args(["skill", "install", "--help"])
        .output()
        .unwrap();
    assert!(
        install.status.success(),
        "{}",
        String::from_utf8_lossy(&install.stderr)
    );
    assert!(String::from_utf8(install.stdout).unwrap().contains("<dir>"));

    let parent = std::path::Path::new(binary).parent().unwrap();
    let collision = std::process::Command::new(binary)
        .env("AGENT", "0")
        .args(["skill", "install"])
        .arg(parent)
        .output()
        .unwrap();
    assert!(!collision.status.success());
    let diagnostics = [collision.stdout, collision.stderr].concat();
    assert!(
        String::from_utf8(diagnostics)
            .unwrap()
            .contains("skill destination already exists")
    );

    let completion = std::process::Command::new(binary)
        .env("AGENT", "0")
        .args(["completion", "script", "bash"])
        .output()
        .unwrap();
    assert!(
        completion.status.success(),
        "{}",
        String::from_utf8_lossy(&completion.stderr)
    );
    assert!(
        String::from_utf8(completion.stdout)
            .unwrap()
            .contains("complete ")
    );
}

#[test]
fn provider_capabilities_round_trip_independently_of_installation() {
    use agent_auth_cli::protocol::ProviderDescriptor;
    let legacy = serde_json::json!({
        "id":"example","binary":"example","aliases":[],"available":false,
        "default_method":"device","supported_methods":["device"],"supports_logout":true
    });
    let original: ProviderDescriptor = serde_json::from_value(legacy).unwrap();
    assert!(original.supports_usage);
    for supports_usage in [false, true] {
        for supports_logout in [false, true] {
            let descriptor = ProviderDescriptor {
                supports_usage,
                supports_logout,
                ..original.clone()
            };
            let json = serde_json::to_string(&descriptor).unwrap();
            assert_eq!(
                serde_json::from_str::<ProviderDescriptor>(&json).unwrap(),
                descriptor
            );
        }
    }
}

mod common;

use agent_auth_cli::{
    cli::{self, Environment},
    dashboard::{
        AuthMode, BoundDashboard, BoundHub, DashboardSettings, HubLink, HubOptions, ServeOptions,
        machines::{self, MachineEntry},
    },
    mcp::{McpConfig, handle_line, serve_io},
    providers::ProviderRegistry,
};
use cli_command_kit::Mode;
use common::write_executable;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::{BufRead, BufReader, Cursor, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use tokio::sync::oneshot;

fn write_exec(path: &Path, body: &str) {
    write_executable(path, body.as_bytes());
}

fn write_fake_codex(dir: &Path) -> PathBuf {
    let path = dir.join("fake-codex");
    let script = r#"#!/usr/bin/env python3
import json, os, sys, threading

state_dir = os.environ.get("CODEX_HOME") or os.path.join(os.environ["HOME"], ".codex")
# Codex refuses to start when CODEX_HOME names a missing directory.
if "CODEX_HOME" in os.environ and not os.path.isdir(state_dir):
    sys.exit("CODEX_HOME does not exist")
os.makedirs(state_dir, exist_ok=True)
auth_file = os.path.join(state_dir, "auth.json")
delay_file = os.path.join(state_dir, "device_delay")

if len(sys.argv) >= 2 and sys.argv[1] == "logout":
    if os.path.exists(auth_file):
        os.remove(auth_file)
    sys.exit(0)

if len(sys.argv) >= 2 and sys.argv[1] == "app-server":
    out_lock = threading.Lock()
    def send(obj):
        with out_lock:
            sys.stdout.write(json.dumps(obj) + "\n")
            sys.stdout.flush()

    cancelled = threading.Event()
    for raw in sys.stdin:
        raw = raw.strip()
        if not raw:
            continue
        msg = json.loads(raw)
        method = msg.get("method")
        req_id = msg.get("id")
        if method == "initialize":
            send({"id": req_id, "result": {"codexHome": state_dir, "platformFamily": "unix", "platformOs": "linux", "userAgent": "fake"}})
        elif method == "getAuthStatus":
            if os.path.exists(auth_file):
                import base64
                hdr = base64.urlsafe_b64encode(b'{"alg":"none"}').decode().rstrip("=")
                pay = base64.urlsafe_b64encode(json.dumps({
                    "exp": 4102444800,
                    "https://api.openai.com/auth": {"chatgpt_account_id": "acct-fleet"}
                }).encode()).decode().rstrip("=")
                tok = f"{hdr}.{pay}.sig"
                send({"id": req_id, "result": {"authMethod": "chatgpt", "authToken": tok}})
            else:
                send({"id": req_id, "result": {"authMethod": None, "authToken": None}})
        elif method == "account/read":
            acct = json.load(open(auth_file)) if os.path.exists(auth_file) else None
            if acct and acct.get("auth_mode") in ("chatgpt", "chatgptAuthTokens"):
                acct = {"type": "chatgpt", "email": "fleet@example.test", "planType": "pro"}
            send({"id": req_id, "result": {"account": acct, "requiresOpenaiAuth": True}})
        elif method == "account/rateLimits/read":
            send({
                "id": req_id,
                "result": {
                    "ordinaryUsageAllowed": True,
                    "rateLimits": {
                        "limitId": "codex",
                        "limitName": None,
                        "planType": "pro",
                        "primary": {"usedPercent": 40, "windowDurationMins": 300, "resetsAt": 1795400000},
                        "credits": {"hasCredits": False, "unlimited": False, "balance": "0"}
                    },
                    "rateLimitsByLimitId": {}
                }
            })
        elif method == "account/login/start":
            login_id = "login-mcp"
            cancelled.clear()
            send({
                "id": req_id,
                "result": {
                    "type": "chatgptDeviceCode",
                    "loginId": login_id,
                    "verificationUrl": "https://auth.openai.com/codex/device",
                    "userCode": "MCP-1234",
                },
            })
            delay = float(open(delay_file).read().strip()) if os.path.exists(delay_file) else 0.1
            def finish():
                if cancelled.wait(delay):
                    return
                with open(auth_file, "w") as f:
                    if os.environ.get("AGENT_AUTH_FLEET_OWNER") == "1":
                        import base64
                        hdr = base64.urlsafe_b64encode(b'{"alg":"none"}').decode().rstrip("=")
                        pay = base64.urlsafe_b64encode(json.dumps({
                            "exp": 4102444800,
                            "https://api.openai.com/auth": {"chatgpt_account_id": "acct-fleet"}
                        }).encode()).decode().rstrip("=")
                        json.dump({
                            "auth_mode": "chatgpt",
                            "tokens": {
                                "access_token": f"{hdr}.{pay}.sig",
                                "account_id": "acct-fleet",
                                "refresh_token": "refresh-secret"
                            }
                        }, f)
                    else:
                        json.dump({"type": "chatgpt", "email": "mcp@example.test", "planType": "pro"}, f)
                send({"method": "account/login/completed", "params": {"loginId": login_id, "success": True, "error": None}})
            threading.Thread(target=finish, daemon=True).start()
        elif method == "account/login/cancel":
            cancelled.set()
            send({"id": req_id, "result": {"status": "canceled"}})
    sys.exit(0)
sys.exit(2)
"#;
    write_exec(&path, script);
    path
}

fn write_fake_claude(dir: &Path) -> PathBuf {
    let path = dir.join("fake-claude");
    let script = r#"#!/usr/bin/env python3
import json, os, sys

home = os.environ["HOME"]
state = os.path.join(home, ".claude-auth.json")
args = sys.argv[1:]

if args[:2] == ["auth", "status"]:
    if os.path.exists(state):
        sys.stdout.write(open(state).read())
    else:
        sys.stdout.write('{"loggedIn":false,"authMethod":"none"}')
    sys.exit(0)

if args[:2] == ["auth", "logout"]:
    if os.path.exists(state):
        os.remove(state)
    sys.exit(0)

if args[:2] == ["auth", "login"]:
    sys.stdout.write("If the browser didn't open, visit: https://claude.com/cai/oauth/authorize?code=true&state=s123\n")
    sys.stdout.write("Paste code here if prompted > ")
    sys.stdout.flush()
    code = sys.stdin.readline().strip()
    if code == "good-code#s123":
        with open(state, "w") as f:
            json.dump({"loggedIn": True, "authMethod": "claudeai", "email": "claude@example.test", "subscriptionType": "max"}, f)
        sys.exit(0)
    sys.stderr.write("Invalid authorization code.\n")
    sys.exit(1)

sys.exit(2)
"#;
    write_exec(&path, script);
    path
}

fn short_tempdir() -> tempfile::TempDir {
    // Short system-temp paths keep Unix socket paths under the platform limit.
    tempfile::Builder::new()
        .prefix("aam-")
        .tempdir_in("/tmp")
        .unwrap()
}

fn write_fake_gh_accounts(root: &Path) -> PathBuf {
    let path = root.join("fake-gh-accounts");
    let script = r#"#!/bin/sh
case "$1 $2" in
  "auth status")
    /bin/cat "$HOME/gh-accounts" ;;
  "auth switch")
    case "$*" in
      *"--user alt"*) echo '{"hosts":{"github.com":[{"active":false,"state":"success","login":"dana"},{"active":true,"state":"success","login":"alt"}]}}' > "$HOME/gh-accounts" ;;
      *"--user dana"*) echo '{"hosts":{"github.com":[{"active":true,"state":"success","login":"dana"},{"active":false,"state":"success","login":"alt"}]}}' > "$HOME/gh-accounts" ;;
      *) exit 1 ;;
    esac ;;
  *) exit 1 ;;
esac
"#;
    write_exec(&path, script);
    path
}

fn write_gh_accounts_state(home: &Path) {
    fs::create_dir_all(home).unwrap();
    fs::write(
        home.join("gh-accounts"),
        r#"{"hosts":{"github.com":[{"active":true,"state":"success","login":"dana"},{"active":false,"state":"success","login":"alt"}]}}"#,
    )
    .unwrap();
}

fn test_config(tmp: &Path) -> McpConfig {
    McpConfig {
        runtime_dir: tmp.join("rt"),
        worker_exe: PathBuf::from(env!("CARGO_BIN_EXE_agent-auth")),
        fold_home: Some(tmp.to_path_buf()),
        provider_home: Some(tmp.join("home")),
        provider_bins: BTreeMap::new(),
        url: None,
        token_file: None,
        dashboard_token_file: None,
        trusted_user: None,
        allow_insecure_http: false,
    }
}

async fn call_tool(cfg: &McpConfig, name: &str, args: Value) -> Value {
    let req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": name,
            "arguments": args
        }
    });
    let resp = handle_line(cfg, &req.to_string()).await.unwrap();
    assert!(
        resp.error.is_none(),
        "unexpected JSON-RPC error: {:?}",
        resp.error
    );
    resp.result.unwrap()
}

#[tokio::test]
async fn mcp_protocol_lifecycle_and_error_handling() {
    let tmp = short_tempdir();
    let cfg = test_config(tmp.path());

    let input = [
        "",
        "not json",
        &json!({"jsonrpc": "1.0", "id": 1, "method": "ping"}).to_string(),
        &json!({"jsonrpc": "2.0", "id": 2, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}).to_string(),
        &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string(),
        &json!({"jsonrpc": "2.0", "id": 3, "method": "ping"}).to_string(),
        &json!({"jsonrpc": "2.0", "id": 4, "method": "tools/list"}).to_string(),
        &json!({"jsonrpc": "2.0", "id": 5, "method": "unknown/method"}).to_string(),
        &json!({"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {"name": "no_such_tool"}}).to_string(),
        &json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": "bad"}).to_string(),
        &json!({"jsonrpc": "2.0", "id": 8, "method": "tools/call", "params": {"name": "provider_list", "arguments": "bad"}}).to_string(),
    ]
    .join("\n");

    let mut reader = Cursor::new(input.into_bytes());
    let mut out = Vec::new();
    serve_io(&mut reader, &mut out, cfg).await.unwrap();

    let lines: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    // 9 responses (empty line and notification produce none)
    assert_eq!(lines.len(), 9);
    assert_eq!(lines[0]["error"]["code"], -32700);
    assert_eq!(lines[1]["error"]["code"], -32600);
    assert_eq!(lines[2]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(lines[2]["result"]["serverInfo"]["name"], "agent-auth");
    assert!(lines[2]["result"]["capabilities"]["tools"].is_object());
    assert_eq!(lines[3]["result"], json!({}));

    let tools = lines[4]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 34);
    let unlock_request = tools
        .iter()
        .find(|tool| tool["name"] == "remote_ssh_request")
        .unwrap();
    let unlock_guidance = unlock_request["description"].as_str().unwrap();
    assert!(unlock_guidance.contains("Before requesting"));
    assert!(unlock_guidance.contains("browser trust"));
    assert!(unlock_guidance.contains("verified public pin"));
    assert!(unlock_guidance.contains("trusted terminal"));
    let names: HashSet<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 34);
    for name in &names {
        let entry = format!("`{name}`");
        assert!(
            include_str!("../docs/mcp.md").contains(&entry),
            "missing MCP reference for {name}"
        );
        assert!(
            include_str!("../skills/agent-auth/references/commands.md").contains(&entry),
            "missing embedded reference for {name}"
        );
    }
    for (name, read_only, destructive) in [
        ("ssh_list", true, false),
        ("remote_ssh_list", true, false),
        ("remote_ssh_request", false, false),
        ("remote_ssh_name", false, false),
        ("remote_ssh_remove", false, true),
    ] {
        let tool = tools.iter().find(|t| t["name"] == name).unwrap();
        assert_eq!(tool["annotations"]["readOnlyHint"], read_only);
        assert_eq!(tool["annotations"]["destructiveHint"], destructive);
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        assert!(
            tool["inputSchema"]["properties"]
                .as_object()
                .unwrap()
                .keys()
                .all(|k| matches!(k.as_str(), "machine" | "fingerprint" | "name"))
        );
    }
    assert!(names.contains("read_skill_doc"));
    assert!(names.contains("provider_status"));
    assert!(names.contains("provider_usage"));
    assert!(names.contains("provider_login"));
    assert!(names.contains("provider_switch"));
    assert!(names.contains("remote_switch"));
    assert!(names.contains("session_wait"));
    for tool_name in ["provider_login", "remote_login"] {
        let tool = tools.iter().find(|tool| tool["name"] == tool_name).unwrap();
        let methods = tool["inputSchema"]["properties"]["method"]["enum"]
            .as_array()
            .unwrap();
        assert!(methods.contains(&json!("api_key")), "{tool_name}: {tool}");
    }
    for tool_name in ["session_submit", "remote_submit"] {
        let tool = tools.iter().find(|tool| tool["name"] == tool_name).unwrap();
        assert!(tool["description"].as_str().unwrap().contains("API-key"));
    }
    assert!(names.contains("token_create"));
    assert!(names.contains("remote_receive"));
    assert!(names.contains("fleet_codex_start"));
    assert!(names.contains("fleet_sync"));

    assert_eq!(lines[5]["error"]["code"], -32601);
    assert_eq!(lines[6]["error"]["code"], -32602);
    assert_eq!(lines[7]["error"]["code"], -32602);
    assert_eq!(lines[8]["error"]["code"], -32602);
}

#[tokio::test]
async fn mcp_local_provider_and_session_lifecycle() {
    let tmp = short_tempdir();
    let codex_bin = write_fake_codex(tmp.path());
    let claude_bin = write_fake_claude(tmp.path());
    let mut cfg = test_config(tmp.path());
    // The unnamed status and usage calls below must never run installed tools.
    for provider in ProviderRegistry::new().all() {
        cfg.provider_bins
            .insert(provider.id().into(), tmp.path().join("missing"));
    }
    cfg.provider_bins.insert("codex".into(), codex_bin);
    cfg.provider_bins.insert("claude".into(), claude_bin);
    // Always exercise the named-account path, even with inherited account overrides.
    let tracker = tmp.path().join("home/.config/issue-tracker");
    fs::create_dir_all(&tracker).unwrap();
    fs::write(tracker.join("config.toml"), "account = 'offline'").unwrap();
    fs::write(tmp.path().join("home/named"), "").unwrap();
    let helper = tmp.path().join("fake-gh");
    write_exec(&helper, include_str!("fixtures/issue-tracker-gh"));
    cfg.provider_bins.insert("issue-tracker".into(), helper);
    write_gh_accounts_state(&tmp.path().join("home"));
    cfg.provider_bins
        .insert("gh".into(), write_fake_gh_accounts(tmp.path()));

    // 1. provider_list
    let list = call_tool(&cfg, "provider_list", json!({})).await;
    assert_ne!(list["isError"], json!(true));
    assert!(
        list["structuredContent"]["providers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == "codex" && p["available"] == true)
    );

    // 2. provider_status (unauthenticated)
    let status = call_tool(&cfg, "provider_status", json!({"provider": "codex"})).await;
    assert_ne!(status["isError"], json!(true));
    assert_eq!(status["structuredContent"]["status"], "unauthenticated");

    // 2b. provider_switch + account-scoped status on a multi-account provider.
    let gh_status = call_tool(&cfg, "provider_status", json!({"provider": "gh"})).await;
    assert_eq!(
        gh_status["structuredContent"]["accounts"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let switched = call_tool(
        &cfg,
        "provider_switch",
        json!({"provider": "gh", "account": "alt"}),
    )
    .await;
    assert_eq!(
        switched["structuredContent"]["account"]["login"], "alt",
        "{switched}"
    );
    let bad_switch = call_tool(
        &cfg,
        "provider_switch",
        json!({"provider": "gh", "account": "missing"}),
    )
    .await;
    assert_eq!(
        bad_switch["structuredContent"]["error"]["code"],
        "invalid_input"
    );
    let unsupported_switch = call_tool(
        &cfg,
        "provider_switch",
        json!({"provider": "codex", "account": "x"}),
    )
    .await;
    assert_eq!(
        unsupported_switch["structuredContent"]["error"]["code"],
        "unsupported_operation"
    );
    let unsupported_logout = call_tool(
        &cfg,
        "provider_logout",
        json!({"provider": "android-fleet", "account": "work"}),
    )
    .await;
    assert_eq!(
        unsupported_logout["structuredContent"]["error"]["code"],
        "invalid_input"
    );

    // 3. provider_login (device code) -> session_list -> session_status -> session_wait
    let login = call_tool(&cfg, "provider_login", json!({"provider": "codex"})).await;
    assert_ne!(login["isError"], json!(true));
    let session_id = login["structuredContent"]["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(login["structuredContent"]["user_code"], "MCP-1234");

    let sessions = call_tool(&cfg, "session_list", json!({})).await;
    assert_ne!(sessions["isError"], json!(true));

    let s_status = call_tool(&cfg, "session_status", json!({"session_id": &session_id})).await;
    assert_ne!(s_status["isError"], json!(true));

    let waited = call_tool(
        &cfg,
        "session_wait",
        json!({"session_id": &session_id, "timeout_secs": 10}),
    )
    .await;
    assert_ne!(waited["isError"], json!(true));
    assert_eq!(waited["structuredContent"]["status"], "authenticated");

    // 4. provider_usage
    let usage = call_tool(&cfg, "provider_usage", json!({"provider": "codex"})).await;
    assert_ne!(usage["isError"], json!(true));
    assert_eq!(usage["structuredContent"]["status"], "available");
    assert_eq!(usage["structuredContent"]["plan"], "pro");
    assert!(
        !usage["structuredContent"]["buckets"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // 5. provider_logout
    let logout = call_tool(&cfg, "provider_logout", json!({"provider": "codex"})).await;
    assert_ne!(logout["isError"], json!(true));
    assert_eq!(logout["structuredContent"]["status"], "logged_out");

    let after_logout = call_tool(&cfg, "provider_status", json!({"provider": "codex"})).await;
    assert_eq!(
        after_logout["structuredContent"]["status"],
        "unauthenticated"
    );

    // 6. claude OAuth submit flow
    let claude_login = call_tool(&cfg, "provider_login", json!({"provider": "claude"})).await;
    assert_ne!(claude_login["isError"], json!(true));
    let claude_sid = claude_login["structuredContent"]["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let submitted = call_tool(
        &cfg,
        "session_submit",
        json!({"session_id": &claude_sid, "input": "good-code#s123", "timeout_secs": 10}),
    )
    .await;
    assert_ne!(submitted["isError"], json!(true));
    assert_eq!(submitted["structuredContent"]["status"], "authenticated");

    // 7. session_cancel flow
    let codex_home = tmp.path().join("home").join(".codex");
    fs::create_dir_all(&codex_home).unwrap();
    fs::write(codex_home.join("device_delay"), "30").unwrap();
    let cancel_login = call_tool(&cfg, "provider_login", json!({"provider": "codex"})).await;
    let cancel_sid = cancel_login["structuredContent"]["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let cancelled = call_tool(&cfg, "session_cancel", json!({"session_id": &cancel_sid})).await;
    assert_ne!(cancelled["isError"], json!(true));
    assert_eq!(cancelled["structuredContent"]["status"], "cancelled");

    // 8. dashboard_status (stopped) and read_skill_doc
    let dash = call_tool(&cfg, "dashboard_status", json!({})).await;
    assert_ne!(dash["isError"], json!(true));
    assert_eq!(dash["structuredContent"]["status"], "stopped");

    for doc_path in [
        "SKILL.md",
        "references/commands.md",
        "references/providers.md",
        "references/help.md",
    ] {
        let doc = call_tool(&cfg, "read_skill_doc", json!({"path": doc_path})).await;
        assert_ne!(doc["isError"], json!(true));
        assert!(
            !doc["structuredContent"]["content"]
                .as_str()
                .unwrap()
                .is_empty()
        );
    }
    let bad_doc = call_tool(&cfg, "read_skill_doc", json!({"path": "nope.md"})).await;
    assert_eq!(bad_doc["isError"], json!(true));

    // 8b. All-providers status and usage scans (omitting `provider`)
    let tracker = call_tool(
        &cfg,
        "provider_status",
        json!({"provider": "issue-tracker-cli"}),
    )
    .await;
    assert_eq!(
        tracker["structuredContent"]["provider"], "issue-tracker",
        "{tracker}"
    );
    assert_eq!(tracker["structuredContent"]["status"], "unauthenticated");
    let all_status = call_tool(&cfg, "provider_status", json!({})).await;
    assert_ne!(all_status["isError"], json!(true));
    let reports = all_status["structuredContent"]["providers"]
        .as_array()
        .unwrap();
    assert_eq!(reports.len(), 4);
    assert!(reports.contains(&tracker["structuredContent"]));

    let all_usage = call_tool(&cfg, "provider_usage", json!({})).await;
    assert_ne!(all_usage["isError"], json!(true));
    assert_eq!(
        all_usage["structuredContent"]["providers"]
            .as_array()
            .unwrap()
            .len(),
        4
    );

    // 9. Error cases: unsupported usage/logout, provider_bin without provider, validation errors
    let bad_usage = call_tool(&cfg, "provider_usage", json!({"provider": "gh"})).await;
    assert_eq!(bad_usage["isError"], json!(true));
    assert_eq!(
        bad_usage["structuredContent"]["error"]["code"],
        "unsupported_operation"
    );

    let bad_bin = call_tool(
        &cfg,
        "provider_status",
        json!({"provider_bin": "/nonexistent"}),
    )
    .await;
    assert_eq!(bad_bin["isError"], json!(true));
    assert_eq!(
        bad_bin["structuredContent"]["error"]["code"],
        "invalid_input"
    );

    for (tool_name, bad_args) in [
        ("provider_usage", json!({"provider_bin": "/nonexistent"})),
        ("provider_status", json!({"provider": 123})),
        ("provider_status", json!({"timeout_secs": 0})),
        (
            "provider_login",
            json!({"provider": "codex", "console": "yes"}),
        ),
        ("provider_logout", json!({"provider": "gh"})),
        ("token_list", json!({})),
        ("remote_status", json!({})),
        ("fleet_codex_start", json!({"machines": []})),
        ("fleet_codex_start", json!({"machines": [123]})),
        (
            "fleet_sync",
            json!({"provider": "gh", "source": "a", "targets": []}),
        ),
    ] {
        let err = call_tool(&cfg, tool_name, bad_args).await;
        assert_eq!(
            err["isError"],
            json!(true),
            "expected error for {tool_name}"
        );
    }
}

#[tokio::test]
async fn mcp_tokens_remote_and_fleet_end_to_end() {
    let tmp = short_tempdir();
    let codex_bin = write_fake_codex(tmp.path());
    let claude_bin = write_fake_claude(tmp.path());

    // Start a hub and one enrolled machine dashboard on loopback.
    let hub_rt = tmp.path().join("hub-rt");
    let machine_rt = tmp.path().join("machine-rt");
    let machine_home = tmp.path().join("machine-home");
    let receive_home = tmp.path().join("receive-home");
    fs::create_dir_all(&machine_home).unwrap();
    fs::create_dir_all(&receive_home).unwrap();

    let machine_token = "m".repeat(32);
    let hub_admin_token = "h".repeat(32);
    let hub_admin_file = tmp.path().join("hub-admin-token");
    fs::write(&hub_admin_file, format!("{hub_admin_token}\n")).unwrap();

    let bound_hub = BoundHub::bind(HubOptions {
        runtime_dir: hub_rt.clone(),
        codex_bin: Some(codex_bin.clone()),
        listen: "127.0.0.1:0".parse().unwrap(),
        connect_listen: "127.0.0.1:0".parse().unwrap(),
        public_url: None,
        auth: AuthMode::Token,
        token: Some(hub_admin_token.clone()),
        user_header: None,
        machines: vec![MachineEntry {
            name: "workstation".into(),
            token_sha256: machines::hash_token(&machine_token),
        }],
    })
    .await
    .unwrap();
    let hub_url = format!("http://{}", bound_hub.report().listen);
    let connect_url =
        url::Url::parse(&format!("http://{}", bound_hub.report().connect_listen)).unwrap();
    let (hub_stop_tx, hub_stop_rx) = oneshot::channel::<()>();
    let hub_task = tokio::spawn(async move {
        let _ = bound_hub
            .run(async move {
                let _ = hub_stop_rx.await;
            })
            .await;
    });

    write_gh_accounts_state(&machine_home);
    let mut dash_bins = BTreeMap::new();
    dash_bins.insert("codex".into(), codex_bin.clone());
    dash_bins.insert("claude".into(), claude_bin.clone());
    dash_bins.insert("gh".into(), write_fake_gh_accounts(tmp.path()));
    let bound_dash = BoundDashboard::bind(ServeOptions {
        listen: "127.0.0.1:0".parse().unwrap(),
        public_url: None,
        token: Some("d".repeat(32)),
        hub: Some(HubLink::new(&connect_url, machine_token).unwrap()),
        settings: DashboardSettings {
            auth: AuthMode::Token,
            providers: vec!["codex".into(), "claude".into(), "gh".into()],
            runtime_dir: machine_rt.clone(),
            worker_exe: PathBuf::from(env!("CARGO_BIN_EXE_agent-auth")),
            provider_home: Some(machine_home.clone()),
            provider_bins: dash_bins,
            fold_home: Some(tmp.path().to_path_buf()),
        },
    })
    .await
    .unwrap();
    let (dash_stop_tx, dash_stop_rx) = oneshot::channel::<()>();
    let dash_task = tokio::spawn(async move {
        let _ = bound_dash
            .run(async move {
                let _ = dash_stop_rx.await;
            })
            .await;
    });

    let mut cfg = test_config(tmp.path());
    cfg.url = Some(hub_url.clone());
    cfg.dashboard_token_file = Some(hub_admin_file.clone());
    cfg.provider_bins.insert("codex".into(), codex_bin.clone());

    // Create a control CLI token via MCP (must write 0600 file and NEVER leak secret in output).
    let control_key = tmp.path().join("control.key");
    let created = call_tool(
        &cfg,
        "token_create",
        json!({
            "name": "mcp-control",
            "output": control_key.to_str().unwrap(),
            "days": 7
        }),
    )
    .await;
    assert_ne!(created["isError"], json!(true), "token_create: {created}");
    let token_id = created["structuredContent"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let secret = fs::read_to_string(&control_key).unwrap();
    assert!(secret.trim().starts_with("aa_"));
    assert!(!created.to_string().contains(secret.trim()));

    // Refuses overwriting existing token file and conflicting/out-of-range options.
    for bad in [
        json!({"name": "dup", "output": control_key.to_str().unwrap(), "days": 7}),
        json!({"name": "bad-days", "output": tmp.path().join("x.key").to_str().unwrap(), "days": 999}),
        json!({"name": "both", "output": tmp.path().join("y.key").to_str().unwrap(), "upgrades": true, "group": "abc"}),
    ] {
        let err = call_tool(&cfg, "token_create", bad).await;
        assert_eq!(err["isError"], json!(true));
    }

    // List tokens via MCP.
    let listed = call_tool(&cfg, "token_list", json!({})).await;
    assert_ne!(listed["isError"], json!(true));
    assert_eq!(listed["structuredContent"]["tokens"][0]["id"], token_id);

    cfg.token_file = Some(control_key.clone());

    // Wait briefly for workstation to connect and finish initial provider checks.
    let mut online = false;
    for _ in 0..40 {
        let overview = call_tool(&cfg, "remote_status", json!({})).await;
        let machine = &overview["structuredContent"]["machines"][0];
        // Checks finish in any order, and the calls below need every one of them.
        if machine["state"] == "online"
            && machine["providers"].as_array().is_some_and(|providers| {
                providers.len() == 3 && providers.iter().all(|p| p["check"]["report"].is_object())
            })
        {
            online = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(online, "workstation did not connect to hub in time");

    let remote_switch = call_tool(
        &cfg,
        "remote_switch",
        json!({"machine": "workstation", "provider": "gh", "account": "alt"}),
    )
    .await;
    assert_eq!(
        remote_switch["structuredContent"]["account"]["login"], "alt",
        "{remote_switch}"
    );

    // Remote status (machine overview + single provider), login, submit on workstation for claude.
    let m_overview = call_tool(&cfg, "remote_status", json!({"machine": "workstation"})).await;
    assert_ne!(m_overview["isError"], json!(true));
    assert_eq!(m_overview["structuredContent"]["name"], "workstation");

    let r_status = call_tool(
        &cfg,
        "remote_status",
        json!({"machine": "workstation", "provider": "claude"}),
    )
    .await;
    assert_ne!(r_status["isError"], json!(true));
    assert_eq!(r_status["structuredContent"]["status"], "unauthenticated");

    let r_login = call_tool(
        &cfg,
        "remote_login",
        json!({"machine": "workstation", "provider": "claude"}),
    )
    .await;
    assert_ne!(r_login["isError"], json!(true));
    let r_sid = r_login["structuredContent"]["session_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let r_submit = call_tool(
        &cfg,
        "remote_submit",
        json!({"machine": "workstation", "session_id": &r_sid, "input": "good-code#s123"}),
    )
    .await;
    assert_ne!(r_submit["isError"], json!(true));
    // Reap the detached worker cleanly so it does not linger for POST_COMPLETION_GRACE.
    let _ = agent_auth_cli::session::client::wait_session(&machine_rt, &r_sid, 10).await;

    // Fleet Codex approval via MCP -> poll until completed -> create receive token -> remote_receive!
    let fleet_start = call_tool(
        &cfg,
        "fleet_codex_start",
        json!({"machines": ["workstation"]}),
    )
    .await;
    assert_ne!(
        fleet_start["isError"],
        json!(true),
        "fleet_codex_start: {fleet_start}"
    );
    let fleet_id = fleet_start["structuredContent"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let mut last_fleet_status = Value::Null;
    let mut fleet_done = false;
    for _ in 0..40 {
        let f_status = call_tool(&cfg, "fleet_codex_status", json!({"id": &fleet_id})).await;
        last_fleet_status = f_status.clone();
        if f_status["structuredContent"]["status"] == "complete" {
            fleet_done = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        fleet_done,
        "fleet codex job did not finish: {last_fleet_status}"
    );

    // Create a group-scoped Receive Codex token and run remote_receive.
    let group_id = loop {
        let listing = call_tool(&cfg, "token_list", json!({})).await;
        if let Some(gid) = listing["structuredContent"]["groups"][0]["id"].as_str() {
            break gid.to_owned();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let receive_key = tmp.path().join("receive.key");
    let rec_token = call_tool(
        &cfg,
        "token_create",
        json!({
            "name": "mcp-receive",
            "output": receive_key.to_str().unwrap(),
            "group": group_id
        }),
    )
    .await;
    assert_ne!(rec_token["isError"], json!(true));

    let received = call_tool(
        &cfg,
        "remote_receive",
        json!({
            "token_file": receive_key.to_str().unwrap(),
            "home": receive_home.to_str().unwrap()
        }),
    )
    .await;
    assert_ne!(
        received["isError"],
        json!(true),
        "remote_receive: {received}"
    );
    assert_eq!(received["structuredContent"]["status"], "authenticated");

    // Upgrade token -> remote_upgrade_status & remote_upgrade_policy.
    let upgrade_key = tmp.path().join("upgrade.key");
    let upg_token = call_tool(
        &cfg,
        "token_create",
        json!({
            "name": "mcp-upgrade",
            "output": upgrade_key.to_str().unwrap(),
            "upgrades": true
        }),
    )
    .await;
    assert_ne!(upg_token["isError"], json!(true));

    let upg_status = call_tool(
        &cfg,
        "remote_upgrade_status",
        json!({"token_file": upgrade_key.to_str().unwrap()}),
    )
    .await;
    assert_ne!(upg_status["isError"], json!(true));

    let upg_policy = call_tool(
        &cfg,
        "remote_upgrade_policy",
        json!({
            "token_file": upgrade_key.to_str().unwrap(),
            "machine": "workstation",
            "policy": "manual"
        }),
    )
    .await;
    assert_ne!(upg_policy["isError"], json!(true));

    // Also exercise remote_upgrade_apply, fleet_codex_cancel (not found), and fleet_sync (validation/error path).
    let upg_apply = call_tool(
        &cfg,
        "remote_upgrade_apply",
        json!({"token_file": upgrade_key.to_str().unwrap()}),
    )
    .await;
    assert_eq!(upg_apply["isError"], json!(true));

    let f_cancel = call_tool(
        &cfg,
        "fleet_codex_cancel",
        json!({"id": "0123456789abcdef"}),
    )
    .await;
    assert_eq!(f_cancel["isError"], json!(true));

    let f_sync = call_tool(
        &cfg,
        "fleet_sync",
        json!({"provider": "gh", "source": "workstation", "targets": ["workstation"]}),
    )
    .await;
    assert_eq!(f_sync["isError"], json!(true));

    // Remote cancel flow on claude.
    let r_login2 = call_tool(
        &cfg,
        "remote_login",
        json!({"machine": "workstation", "provider": "claude"}),
    )
    .await;
    assert_ne!(r_login2["isError"], json!(true));
    let r_sid2 = r_login2["structuredContent"]["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r_cancel = call_tool(
        &cfg,
        "remote_cancel",
        json!({"machine": "workstation", "session_id": &r_sid2}),
    )
    .await;
    assert_ne!(r_cancel["isError"], json!(true));
    assert_eq!(r_cancel["structuredContent"]["status"], "cancelled");

    // Revoke control token and verify remote_status is now rejected.
    let revoked = call_tool(&cfg, "token_revoke", json!({"id": &token_id})).await;
    assert_ne!(revoked["isError"], json!(true));
    assert_eq!(revoked["structuredContent"]["revoked"], token_id);

    let rejected = call_tool(&cfg, "remote_status", json!({})).await;
    assert_eq!(rejected["isError"], json!(true));

    let _ = dash_stop_tx.send(());
    let _ = hub_stop_tx.send(());
    let _ = dash_task.await;
    let _ = hub_task.await;
}

#[tokio::test]
async fn cli_mcp_serve_and_binary_stdio_roundtrip() {
    let tmp = short_tempdir();
    // 1. In-process via cli::execute_with_io
    let env = Environment {
        mode: Mode::Agent,
        home: Some(tmp.path().to_path_buf()),
        runtime_dir: tmp.path().join("rt"),
        worker_exe: PathBuf::from(env!("CARGO_BIN_EXE_agent-auth")),
    };
    let req = format!(
        "{}\n{}\n",
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"dashboard_status","arguments":{}}})
    );
    let mut stdin = Cursor::new(req.into_bytes());
    let mut stdout = Vec::new();
    let rc = cli::execute_with_io(
        ["agent-auth", "mcp", "serve"],
        &env,
        &mut stdin,
        &mut stdout,
    )
    .await
    .unwrap();
    assert_eq!(rc, 0);
    let out_str = String::from_utf8(stdout).unwrap();
    let resps: Vec<Value> = out_str
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(resps.len(), 2);
    assert_eq!(resps[0]["result"]["serverInfo"]["name"], "agent-auth");
    assert_eq!(resps[1]["result"]["structuredContent"]["status"], "stopped");

    // 2. Real binary over stdio pipes
    let mut child = Command::new(env!("CARGO_BIN_EXE_agent-auth"))
        .args([
            "--runtime-dir",
            tmp.path().join("bin-rt").to_str().unwrap(),
            "mcp",
            "serve",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut child_in = child.stdin.take().unwrap();
        writeln!(
            child_in,
            "{}",
            json!({"jsonrpc":"2.0","id":1,"method":"ping"})
        )
        .unwrap();
        writeln!(
            child_in,
            "{}",
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"provider_list"}})
        )
        .unwrap();
    }
    let child_out = child.stdout.take().unwrap();
    let lines: Vec<Value> = BufReader::new(child_out)
        .lines()
        .map(|l| serde_json::from_str(&l.unwrap()).unwrap())
        .collect();
    let status = child.wait().unwrap();
    assert!(status.success());
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["result"], json!({}));
    assert!(lines[1]["result"]["structuredContent"]["providers"].is_array());
}

#[tokio::test]
async fn streamable_http_mcp_auth_health_and_jsonrpc() {
    use agent_auth_cli::mcp::http::{BoundHttpMcp, HttpMcpOptions};

    let tmp = short_tempdir();
    let cfg = test_config(tmp.path());

    // Non-loopback with --auth none must be rejected.
    let rejected = BoundHttpMcp::bind(HttpMcpOptions {
        listen: "0.0.0.0:0".parse().unwrap(),
        auth: AuthMode::None,
        token: None,
        config: cfg.clone(),
    })
    .await;
    assert!(rejected.is_err());

    let token = "mcp-secret-token-0123456789abcdef".to_owned();
    let bound = BoundHttpMcp::bind(HttpMcpOptions {
        listen: "127.0.0.1:0".parse().unwrap(),
        auth: AuthMode::Token,
        token: Some(token.clone()),
        config: cfg,
    })
    .await
    .unwrap();
    let addr = bound.local_addr();
    assert_eq!(bound.auth_mode(), AuthMode::Token);
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let _ = bound
            .run(async move {
                let _ = stop_rx.await;
            })
            .await;
    });

    let client = reqwest::Client::new();
    let base = format!("http://{addr}");

    // Health works without auth.
    let health = client.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(health.status(), 200);
    assert_eq!(health.text().await.unwrap(), "ok\n");

    // Missing or wrong bearer token gets 401 on POST and DELETE.
    let unauth = client
        .post(format!("{base}/mcp"))
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"ping"}))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), 401);

    let wrong = client
        .delete(format!("{base}/mcp"))
        .bearer_auth("wrong-token")
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), 401);

    // Valid bearer token: initialize, notification (202), batch, tool call, DELETE (204).
    let init = client
        .post(format!("{base}/mcp"))
        .bearer_auth(&token)
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}))
        .send()
        .await
        .unwrap();
    assert_eq!(init.status(), 200);
    let init_body: Value = init.json().await.unwrap();
    assert_eq!(init_body["result"]["serverInfo"]["name"], "agent-auth");

    let notif = client
        .post(format!("{base}/mcp"))
        .bearer_auth(&token)
        .json(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .send()
        .await
        .unwrap();
    assert_eq!(notif.status(), 202);

    let batch = client
        .post(format!("{base}/mcp"))
        .bearer_auth(&token)
        .json(&json!([
            {"jsonrpc":"2.0","id":2,"method":"ping"},
            {"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"dashboard_status","arguments":{}}}
        ]))
        .send()
        .await
        .unwrap();
    assert_eq!(batch.status(), 200);
    let batch_body: Value = batch.json().await.unwrap();
    assert_eq!(batch_body.as_array().unwrap().len(), 2);
    assert_eq!(
        batch_body[1]["result"]["structuredContent"]["status"],
        "stopped"
    );

    // Empty body, empty batch, invalid UTF-8, and oversized body return 400 / 413.
    let empty = client
        .post(format!("{base}/mcp"))
        .bearer_auth(&token)
        .body("   ")
        .send()
        .await
        .unwrap();
    assert_eq!(empty.status(), 400);

    let empty_batch = client
        .post(format!("{base}/mcp"))
        .bearer_auth(&token)
        .body("[]")
        .send()
        .await
        .unwrap();
    assert_eq!(empty_batch.status(), 400);

    let bad_utf8 = client
        .post(format!("{base}/mcp"))
        .bearer_auth(&token)
        .body(vec![0xff, 0xfe])
        .send()
        .await
        .unwrap();
    assert_eq!(bad_utf8.status(), 400);

    let huge = client
        .post(format!("{base}/mcp"))
        .bearer_auth(&token)
        .body(vec![b' '; 1024 * 1024 + 1])
        .send()
        .await
        .unwrap();
    assert_eq!(huge.status(), 413);

    let del = client
        .delete(format!("{base}/mcp"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), 204);

    let _ = stop_tx.send(());
    let _ = server.await;
}

#[tokio::test]
async fn mcp_trusted_user_header_auth_against_auth_none_hub() {
    let tmp = short_tempdir();
    let bound_hub = BoundHub::bind(HubOptions {
        runtime_dir: tmp.path().join("hub-rt"),
        codex_bin: None,
        listen: "127.0.0.1:0".parse().unwrap(),
        connect_listen: "127.0.0.1:0".parse().unwrap(),
        public_url: None,
        auth: AuthMode::None,
        token: None,
        user_header: Some(axum::http::HeaderName::from_static("x-forwarded-user")),
        machines: vec![MachineEntry {
            name: "workstation".into(),
            token_sha256: machines::hash_token(&"m".repeat(32)),
        }],
    })
    .await
    .unwrap();
    let hub_url = format!("http://{}", bound_hub.report().listen);
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let hub_task = tokio::spawn(async move {
        let _ = bound_hub
            .run(async move {
                let _ = stop_rx.await;
            })
            .await;
    });

    let mut cfg = test_config(tmp.path());
    cfg.url = Some(hub_url);
    cfg.trusted_user = Some(("X-Forwarded-User".into(), "executor".into()));
    cfg.allow_insecure_http = true;

    let overview = call_tool(&cfg, "remote_status", json!({})).await;
    assert_ne!(overview["isError"], json!(true), "overview: {overview}");
    assert_eq!(
        overview["structuredContent"]["machines"][0]["name"],
        "workstation"
    );

    let inventory = call_tool(&cfg, "remote_ssh_list", json!({})).await;
    assert_eq!(
        inventory["structuredContent"]["errors"]["workstation"],
        "Offline"
    );
    assert_eq!(inventory["structuredContent"]["groups"], json!({}));
    for (tool, args) in [
        ("remote_ssh_list", json!({"machine":"workstation"})),
        ("remote_ssh_request", json!({"machine":"workstation"})),
        ("remote_ssh_name", json!({"fingerprint":"SHA256:missing"})),
        (
            "remote_ssh_remove",
            json!({"machine":"../invalid","fingerprint":"SHA256:missing"}),
        ),
        ("remote_ssh_list", json!({"url":"http://example.invalid"})),
    ] {
        let rejected = call_tool(&cfg, tool, args).await;
        assert_eq!(rejected["isError"], true, "{tool} should fail");
    }

    let tokens = call_tool(&cfg, "token_list", json!({})).await;
    assert_ne!(tokens["isError"], json!(true), "tokens: {tokens}");
    assert!(tokens["structuredContent"]["tokens"].is_array());

    let _ = stop_tx.send(());
    let _ = hub_task.await;
}

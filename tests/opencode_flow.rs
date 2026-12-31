mod common;

use agent_auth_cli::{
    dashboard::{AuthMode, BoundDashboard, DashboardSettings, ServeOptions},
    mcp::{McpConfig, handle_line},
};
use common::write_executable;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

const SECRET: &str = "valid-SECRET-key-123";

fn write_fake_opencode(dir: &Path) -> PathBuf {
    let path = dir.join("fake-opencode");
    let script = r#"#!/usr/bin/env python3
import json, os, subprocess, sys, termios, time

home = os.environ.get("HOME") or os.getcwd()
fake = os.path.join(home, "opencode-fake")
os.makedirs(fake, exist_ok=True)

def append(name, text):
    with open(os.path.join(fake, name), "a") as f:
        f.write(text)

def record_call():
    append("calls.log", json.dumps({
        "args": sys.argv[1:],
        "cwd": os.getcwd(),
        "browser": os.environ.get("BROWSER", ""),
        "no_browser": os.environ.get("NO_BROWSER", ""),
        "path_head": (os.environ.get("PATH", "").split(":") or [""])[0],
    }) + "\n")

record_call()
append("providers.log", f"{os.getpid()}\n")
args = sys.argv[1:]
if "--standalone" not in args:
    sys.stderr.write("missing --standalone\n")
    sys.exit(97)

child = subprocess.Popen(["sleep", "300"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
append("children.log", f"{child.pid}\n")

state_path = os.path.join(fake, "state.json")

def read_state():
    if os.path.exists(state_path):
        try:
            return json.load(open(state_path))
        except Exception:
            return []
    return []

def write_state(connections):
    with open(state_path, "w") as f:
        json.dump([{"id": "opencode", "name": "OpenCode", "connections": connections}], f)

if args[:2] == ["--version", "--standalone"]:
    version = "opencode v2.7.0"
    version_path = os.path.join(fake, "version.txt")
    if os.path.exists(version_path):
        version = open(version_path).read().strip()
    print(version)
    sys.exit(0)

if args[:4] == ["auth", "list", "--format", "json"] and "--standalone" in args:
    delay = os.path.join(fake, "delay_auth_list")
    if os.path.exists(delay):
        time.sleep(float(open(delay).read().strip()))
    sys.stdout.write(json.dumps(read_state()))
    sys.exit(0)

if args[:3] == ["api", "--standalone", "GET"] and len(args) >= 4 and args[3] == "/api/experimental/usage/limits":
    delay = os.path.join(fake, "delay_api")
    if os.path.exists(delay):
        time.sleep(float(open(delay).read().strip()))
    if os.path.exists(os.path.join(fake, "usage_fail")):
        sys.stderr.write("HTTP 401 Unauthorized: not signed in\n")
        sys.exit(1)
    path = os.path.join(fake, "usage.json")
    if os.path.exists(path):
        sys.stdout.write(open(path).read())
    else:
        sys.stdout.write("null")
    sys.exit(0)

if args[:4] == ["auth", "login", "opencode", "--method"] and len(args) >= 6 and "--standalone" in args:
    method = args[4]
    if method == "device":
        mode_path = os.path.join(fake, "device_mode")
        mode = open(mode_path).read().strip() if os.path.exists(mode_path) else "ok"
        if mode == "exit_early":
            sys.stderr.write("could not start device login\n")
            sys.exit(1)
        if os.path.exists(os.path.join(fake, "device_delay_challenge")):
            time.sleep(float(open(os.path.join(fake, "device_delay_challenge")).read().strip()))
        sys.stdout.write("\x1b[?25l┌  Connect an integration\n◒  Starting authorization\x1b[999D\x1b[J◇  Authorization started\n●  Enter code: ABCD-EFGH\n●  https://opencode.ai/console/device?user_code=ABCD-EFGH&client_id=opencode-cli\n◇  Waiting for authorization...\n")
        sys.stdout.flush()
        if mode == "fail_after":
            time.sleep(0.2)
            sys.stderr.write("Authorization failed: access_denied SECRET\n")
            sys.exit(1)
        approved = os.path.join(fake, "approved")
        while not os.path.exists(approved):
            time.sleep(0.05)
        write_state([{"type": "credential", "id": "cred_device", "label": "device@example.test", "method": "oauth"}])
        sys.exit(0)
    if method == "key":
        if not sys.stdin.isatty():
            sys.stderr.write("API key input requires an interactive terminal\n")
            sys.exit(1)
        attrs = termios.tcgetattr(0)
        attrs[3] &= ~termios.ECHO
        termios.tcsetattr(0, termios.TCSANOW, attrs)
        append("events.log", "prompt\n")
        sys.stdout.write("◆  API key (service account)\n│  _\n")
        sys.stdout.flush()
        line = sys.stdin.readline()
        if not line:
            sys.exit(1)
        key = line.rstrip("\n")
        with open(os.path.join(fake, "key_check.json"), "w") as f:
            json.dump({
                "key_in_argv": any(key in a for a in sys.argv),
                "key_in_env": any(key in v for v in os.environ.values()),
            }, f)
        delay = os.path.join(fake, "key_delay")
        if os.path.exists(delay):
            time.sleep(float(open(delay).read().strip()))
        if os.path.exists(os.path.join(fake, "key_echo")):
            sys.stdout.write("Echo: " + key + "\n")
            sys.stdout.flush()
        if key.startswith("bad-"):
            sys.stderr.write("Invalid API key: " + key + "\n")
            sys.exit(1)
        if os.path.exists(os.path.join(fake, "key_no_save")):
            sys.stdout.write("Connected\n")
            sys.exit(0)
        write_state([{"type": "credential", "id": "cred_key", "label": "Key account", "method": "key"}])
        sys.stdout.write("Connected\n")
        sys.exit(0)
    sys.exit(2)

if args[:3] == ["auth", "logout", "opencode"] and len(args) >= 4 and "--standalone" in args:
    if os.path.exists(os.path.join(fake, "logout_fail")):
        sys.stderr.write("logout failed\n")
        sys.exit(1)
    credential = args[3]
    state = read_state()
    connections = []
    if state:
        connections = state[0].get("connections", [])
    remaining = [c for c in connections if not (c.get("type") == "credential" and c.get("id") == credential)]
    with open(state_path, "w") as f:
        json.dump([{"id": "opencode", "name": "OpenCode", "connections": remaining}], f)
    sys.exit(0)

sys.stderr.write("unexpected opencode invocation: " + " ".join(args) + "\n")
sys.exit(2)
"#;
    write_executable(&path, script.as_bytes());
    path
}

struct Fixture {
    _temp: tempfile::TempDir,
    home: PathBuf,
    rt: PathBuf,
    fake_dir: PathBuf,
    bin: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let mut pids = Vec::new();
        for log in ["children.log", "providers.log"] {
            if let Ok(text) = fs::read_to_string(self.fake_dir.join(log)) {
                for line in text.lines() {
                    if let Ok(pid) = line.trim().parse::<i32>() {
                        pids.push(pid);
                    }
                }
            }
        }
        if let Ok(entries) = fs::read_dir(&self.rt) {
            for entry in entries.flatten() {
                if entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.ends_with(".meta.json"))
                    && let Ok(text) = fs::read_to_string(entry.path())
                    && let Ok(meta) = serde_json::from_str::<Value>(&text)
                    && let Some(pid) = meta["worker_pid"]
                        .as_i64()
                        .and_then(|pid| i32::try_from(pid).ok())
                {
                    pids.push(pid);
                }
            }
        }
        for pid in pids {
            if pid > 1 {
                // SAFETY: only signals processes recorded by this fixture or its fake provider.
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                }
            }
        }
    }
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::Builder::new()
            .prefix("aao-")
            .tempdir_in("/tmp")
            .unwrap();
        let home = temp.path().join("home");
        let rt = temp.path().join("rt");
        let fake_dir = home.join("opencode-fake");
        fs::create_dir_all(&fake_dir).unwrap();
        let bin = write_fake_opencode(temp.path());
        Self {
            _temp: temp,
            home,
            rt,
            fake_dir,
            bin,
        }
    }

    fn base_cmd(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_agent-auth"));
        cmd.env_remove("OPENCODE_API_KEY")
            .env("HOME", &self.home)
            .arg("--json")
            .arg("--runtime-dir")
            .arg(&self.rt);
        cmd
    }

    fn provider_cmd(&self, verb: &str, extra: &[&str]) -> Command {
        let mut cmd = self.base_cmd();
        cmd.arg("provider")
            .arg(verb)
            .arg("opencode")
            .arg("--provider-bin")
            .arg(&self.bin)
            .arg("--home")
            .arg(&self.home);
        for arg in extra {
            cmd.arg(arg);
        }
        cmd
    }

    fn run_cmd(mut cmd: Command, input: Option<&str>) -> (bool, String, String) {
        cmd.stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        if let Some(input) = input {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.as_bytes())
                .unwrap();
        }
        let out = child.wait_with_output().unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    fn provider_json(&self, verb: &str, extra: &[&str]) -> (bool, Value, String) {
        let (ok, out, err) = Self::run_cmd(self.provider_cmd(verb, extra), None);
        let text = if ok { &out } else { &err };
        let value: Value = serde_json::from_str(text.trim()).unwrap_or_else(|_| {
            panic!("not JSON (ok={ok}): stdout={out:?} stderr={err:?}");
        });
        (ok, value, format!("{out}{err}"))
    }

    fn session_json(
        &self,
        verb: &str,
        id: &str,
        extra: &[&str],
        input: Option<&str>,
    ) -> (bool, Value, String) {
        let mut cmd = self.base_cmd();
        cmd.arg("session").arg(verb).arg(id);
        for arg in extra {
            cmd.arg(arg);
        }
        let (ok, out, err) = Self::run_cmd(cmd, input);
        let text = if ok { &out } else { &err };
        let value: Value = serde_json::from_str(text.trim()).unwrap_or_else(|_| {
            panic!("not JSON (ok={ok}): stdout={out:?} stderr={err:?}");
        });
        (ok, value, format!("{out}{err}"))
    }

    fn set_state(&self, connections: Value) {
        fs::write(
            self.fake_dir.join("state.json"),
            serde_json::to_vec(&json!([{
                "id": "opencode",
                "name": "OpenCode",
                "connections": connections
            }]))
            .unwrap(),
        )
        .unwrap();
    }

    fn state(&self) -> Value {
        serde_json::from_slice(&fs::read(self.fake_dir.join("state.json")).unwrap()).unwrap()
    }

    fn calls(&self) -> Vec<Value> {
        fs::read_to_string(self.fake_dir.join("calls.log"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn clear_calls(&self) {
        let _ = fs::remove_file(self.fake_dir.join("calls.log"));
        let _ = fs::remove_file(self.fake_dir.join("events.log"));
    }

    fn child_pids(&self) -> Vec<i32> {
        fs::read_to_string(self.fake_dir.join("children.log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.trim().parse().ok())
            .collect()
    }

    fn children_dead(&self) {
        for pid in self.child_pids() {
            for _ in 0..80 {
                // SAFETY: signal 0 checks this fixture's recorded child.
                if unsafe { libc::kill(pid, 0) } != 0 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            // SAFETY: signal 0 checks this fixture's recorded child.
            assert_ne!(
                unsafe { libc::kill(pid, 0) },
                0,
                "child {pid} is still alive"
            );
        }
    }

    fn assert_secret_absent(&self, secret: &str) {
        fn visit(path: &Path, secret: &str) {
            if path.is_dir() {
                if let Ok(entries) = fs::read_dir(path) {
                    for entry in entries.flatten() {
                        visit(&entry.path(), secret);
                    }
                }
            } else if let Ok(bytes) = fs::read(path) {
                assert!(
                    !bytes
                        .windows(secret.len())
                        .any(|window| window == secret.as_bytes()),
                    "secret leaked into {}",
                    path.display()
                );
            }
        }
        visit(&self.home, secret);
        visit(&self.rt, secret);
    }

    fn set_usage(&self, value: &Value) {
        fs::write(
            self.fake_dir.join("usage.json"),
            serde_json::to_vec(value).unwrap(),
        )
        .unwrap();
    }
}

#[test]
fn provider_list_and_status_cover_all_states_and_compatibility() {
    let fx = Fixture::new();
    let mut list = fx.base_cmd();
    list.arg("provider").arg("list");
    let (ok, out, err) = Fixture::run_cmd(list, None);
    assert!(ok, "{err}");
    let list: Value = serde_json::from_str(out.trim()).unwrap();
    let opencode = list["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == "opencode")
        .unwrap();
    assert_eq!(opencode["binary"], "opencode");
    assert_eq!(opencode["default_method"], "device");
    assert_eq!(opencode["supported_methods"], json!(["device", "api_key"]));
    assert_eq!(opencode["supports_usage"], true);
    assert_eq!(opencode["supports_logout"], true);

    fx.set_state(json!([{
        "type": "env", "name": "OPENCODE_API_KEY"
    }, {
        "type": "credential", "id": "cred_oauth", "label": "user@example.test", "method": "oauth"
    }]));
    let (ok, status, raw) = fx.provider_json("status", &["--timeout", "5"]);
    assert!(ok && !raw.contains(SECRET));
    assert_eq!(status["status"], "authenticated");
    assert_eq!(status["account"]["credential_type"], "oauth");
    assert_eq!(status["account"]["email"], "user@example.test");
    assert_eq!(status["account"]["identity"]["kind"], "email");
    let calls = fx.calls();
    assert!(!calls.is_empty());
    for call in &calls {
        let args = call["args"].as_array().unwrap();
        assert!(args.iter().any(|arg| arg == "--standalone"), "{call}");
        let cwd = call["cwd"].as_str().unwrap();
        assert!(
            !cwd.contains("agent-auth-cli-10099"),
            "neutral cwd leaked: {cwd}"
        );
        assert!(call["browser"].as_str().unwrap().ends_with("/browser-noop"));
        assert_eq!(call["no_browser"], "1");
        assert!(call["path_head"].as_str().unwrap().ends_with(".shims"));
    }
    fx.children_dead();

    fx.set_state(
        json!([{"type":"credential","id":"cred_key","label":"Service account","method":"key"}]),
    );
    let (ok, status, _) = fx.provider_json("status", &["--timeout", "5"]);
    assert!(ok);
    assert_eq!(status["account"]["credential_type"], "api_key");
    assert!(status["account"]["identity"].is_null());

    fx.set_state(json!([{"type":"env","name":"OPENCODE_API_KEY"}]));
    let (ok, status, _) = fx.provider_json("status", &["--timeout", "5"]);
    assert!(ok);
    assert_eq!(status["status"], "authenticated");
    assert_eq!(status["account"]["credential_type"], "environment_token");

    fx.set_state(json!([{"type":"credential","id":"cred_1","label":"user@example.test","method":"oauth","status":{"status":"needs_auth","message":"The sign-in expired"}}]));
    let (ok, status, _) = fx.provider_json("status", &["--timeout", "5"]);
    assert!(ok);
    assert_eq!(status["status"], "unauthenticated");
    assert_eq!(status["error"]["reason"], "credentials_rejected");
    assert_eq!(status["error"]["message"], "The sign-in expired");

    fx.set_state(json!([]));
    let (ok, status, _) = fx.provider_json("status", &["--timeout", "5"]);
    assert!(ok);
    assert_eq!(status["status"], "unauthenticated");
    assert!(status["account"].is_null());

    fx.clear_calls();
    fs::write(fx.fake_dir.join("version.txt"), "opencode v1.9.1\n").unwrap();
    let (ok, err, _) = fx.provider_json("status", &["--timeout", "5"]);
    assert!(!ok);
    assert_eq!(err["error"]["code"], "provider_failed");
    assert_eq!(err["error"]["reason"], "configuration");
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap()
            .contains("OpenCode 2")
    );
    let calls = fx.calls();
    assert_eq!(
        calls.len(),
        1,
        "v1 must not read stored credentials: {calls:?}"
    );
    assert!(calls[0]["args"][0] == "--version");
    fx.children_dead();
}

#[test]
fn device_login_captures_challenge_verifies_and_cancels() {
    let fx = Fixture::new();
    let (ok, snapshot, raw) = fx.provider_json("login", &["--start-timeout", "5", "--ttl", "30"]);
    assert!(ok, "{raw}");
    assert_eq!(snapshot["status"], "awaiting_input");
    assert_eq!(snapshot["method"], "device");
    assert_eq!(snapshot["user_code"], "ABCD-EFGH");
    assert_eq!(snapshot["expected_input"]["kind"], "none");
    assert_eq!(snapshot["expected_input"]["required"], false);
    assert!(
        snapshot["auth_url"]
            .as_str()
            .unwrap()
            .starts_with("https://opencode.ai/console/device?")
    );
    let session_id = snapshot["session_id"].as_str().unwrap().to_owned();
    let calls = fx.calls();
    assert!(calls.iter().any(|call| {
        call["args"]
            .as_array()
            .unwrap()
            .iter()
            .any(|arg| arg == "device")
    }));

    fs::write(fx.fake_dir.join("approved"), "").unwrap();
    let (ok, done, raw) = fx.session_json("wait", &session_id, &["--timeout", "10"], None);
    assert!(ok, "{raw}");
    assert_eq!(done["status"], "authenticated");
    assert_eq!(done["account"]["credential_type"], "oauth");
    assert_eq!(done["account"]["email"], "device@example.test");
    fx.children_dead();

    // Cancellation and start timeout kill the whole process group.
    fs::remove_file(fx.fake_dir.join("approved")).unwrap();
    let (ok, snapshot, _) = fx.provider_json("login", &["--start-timeout", "5", "--ttl", "30"]);
    assert!(ok);
    let id = snapshot["session_id"].as_str().unwrap();
    let (ok, cancelled, _) = fx.session_json("cancel", id, &[], None);
    assert!(ok);
    assert_eq!(cancelled["status"], "cancelled");
    fx.children_dead();

    let (ok, err, _) = fx.provider_json("login", &["--start-timeout", "1", "--ttl", "30"]);
    assert!(ok);
    let id = err["session_id"].as_str().unwrap();
    let _ = fx.session_json("cancel", id, &[], None);
    fx.children_dead();
    fs::write(fx.fake_dir.join("device_delay_challenge"), "5").unwrap();
    let (ok, err, _) = fx.provider_json("login", &["--start-timeout", "1"]);
    assert!(!ok);
    assert_eq!(err["error"]["code"], "timeout");
    fx.children_dead();
    fs::remove_file(fx.fake_dir.join("device_delay_challenge")).unwrap();

    fs::write(fx.fake_dir.join("device_mode"), "fail_after").unwrap();
    let (ok, snapshot, _) = fx.provider_json("login", &["--start-timeout", "5", "--ttl", "30"]);
    assert!(ok);
    let id = snapshot["session_id"].as_str().unwrap();
    let (ok, failed, raw) = fx.session_json("wait", id, &["--timeout", "10"], None);
    assert!(!ok, "{raw}");
    assert_eq!(failed["error"]["code"], "provider_failed");
    assert_eq!(failed["error"]["reason"], "access_denied");
    assert!(!raw.contains("SECRET"));
    fx.children_dead();

    fs::write(fx.fake_dir.join("device_mode"), "exit_early").unwrap();
    let (ok, err, raw) = fx.provider_json("login", &["--start-timeout", "5"]);
    assert!(!ok);
    assert_eq!(err["error"]["code"], "provider_failed");
    assert!(!raw.contains("could not start"));
    fx.children_dead();
}

#[test]
fn api_key_login_waits_for_prompt_validates_one_secret_and_never_leaks_it() {
    let fx = Fixture::new();
    let (ok, snapshot, raw) = fx.provider_json(
        "login",
        &["--method", "api_key", "--start-timeout", "5", "--ttl", "30"],
    );
    assert!(ok, "{raw}");
    assert_eq!(snapshot["method"], "api_key");
    assert_eq!(snapshot["status"], "awaiting_input");
    assert_eq!(snapshot["expected_input"]["kind"], "secret");
    assert_eq!(snapshot["expected_input"]["required"], true);
    assert!(
        snapshot["auth_url"]
            .as_str()
            .unwrap()
            .starts_with("https://opencode.ai/console")
    );
    let session_id = snapshot["session_id"].as_str().unwrap().to_owned();
    assert!(
        fs::read_to_string(fx.fake_dir.join("events.log"))
            .unwrap()
            .contains("prompt")
    );

    let bad_inputs = [
        ("", "Enter an API key."),
        ("bad\nkey", "unsupported characters"),
    ];
    for (input, expected) in bad_inputs {
        let (ok, err, raw) = fx.session_json(
            "submit",
            &session_id,
            &["--input-stdin", "--timeout", "2"],
            Some(input),
        );
        assert!(!ok, "{raw}");
        assert_eq!(err["error"]["code"], "invalid_input");
        assert!(
            err["error"]["message"].as_str().unwrap().contains(expected),
            "{err}"
        );
        assert!(!raw.contains("bad\nkey"));
        let (ok, status, _) = fx.session_json("status", &session_id, &[], None);
        assert!(ok);
        assert_eq!(status["status"], "awaiting_input");
    }

    let (ok, err, raw) = fx.session_json(
        "submit",
        &session_id,
        &["--input", SECRET, "--timeout", "2"],
        None,
    );
    assert!(!ok, "{raw}");
    assert_eq!(err["error"]["code"], "invalid_input");
    assert!(!raw.contains(SECRET));
    fx.assert_secret_absent(SECRET);

    let stdin = format!("{SECRET}\n");
    let (ok, done, raw) = fx.session_json(
        "submit",
        &session_id,
        &["--input-stdin", "--timeout", "10"],
        Some(&stdin),
    );
    assert!(ok, "{raw}");
    assert_eq!(done["status"], "authenticated");
    assert_eq!(done["account"]["credential_type"], "api_key");
    assert!(!raw.contains(SECRET));
    fx.assert_secret_absent(SECRET);
    let key_check: Value =
        serde_json::from_slice(&fs::read(fx.fake_dir.join("key_check.json")).unwrap()).unwrap();
    assert_eq!(key_check["key_in_argv"], false);
    assert_eq!(key_check["key_in_env"], false);
    fx.children_dead();

    // Duplicate submission while the first key is in flight.
    let fx = Fixture::new();
    fs::write(fx.fake_dir.join("key_delay"), "1").unwrap();
    let (ok, snapshot, _) = fx.provider_json(
        "login",
        &["--method", "api_key", "--start-timeout", "5", "--ttl", "30"],
    );
    assert!(ok);
    let session_id = snapshot["session_id"].as_str().unwrap().to_owned();
    let mut first = fx.base_cmd();
    first
        .arg("session")
        .arg("submit")
        .arg(&session_id)
        .arg("--input-stdin")
        .arg("--timeout")
        .arg("10");
    first
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = first.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(SECRET.as_bytes())
        .unwrap();
    for _ in 0..100 {
        let (ok, status, _) = fx.session_json("status", &session_id, &[], None);
        assert!(ok);
        if status["status"] == "exchanging" {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let (ok, err, raw) = fx.session_json(
        "submit",
        &session_id,
        &["--input-stdin", "--timeout", "2"],
        Some(SECRET),
    );
    assert!(!ok, "{raw}");
    assert_eq!(err["error"]["code"], "invalid_input");
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap()
            .contains("already submitted")
    );
    assert!(!raw.contains(SECRET));
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let done: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(done["status"], "authenticated");
    fx.assert_secret_absent(SECRET);
    fx.children_dead();

    // Echoed and rejected keys are scrubbed from every surface and session path.
    let fx = Fixture::new();
    fs::write(fx.fake_dir.join("key_echo"), "").unwrap();
    let (ok, snapshot, _) = fx.provider_json(
        "login",
        &["--method", "api_key", "--start-timeout", "5", "--ttl", "30"],
    );
    assert!(ok);
    let id = snapshot["session_id"].as_str().unwrap().to_owned();
    let (ok, err, raw) = fx.session_json(
        "submit",
        &id,
        &["--input-stdin", "--timeout", "10"],
        Some("bad-key-SECRET-999"),
    );
    assert!(!ok, "{raw}");
    assert_eq!(err["error"]["code"], "provider_failed");
    assert!(!raw.contains("bad-key-SECRET-999"));
    fx.assert_secret_absent("bad-key-SECRET-999");
    fx.children_dead();

    let fx = Fixture::new();
    let (ok, snapshot, _) = fx.provider_json(
        "login",
        &["--method", "api_key", "--start-timeout", "5", "--ttl", "30"],
    );
    assert!(ok);
    let id = snapshot["session_id"].as_str().unwrap().to_owned();
    fs::write(fx.fake_dir.join("key_no_save"), "").unwrap();
    let (ok, err, raw) = fx.session_json(
        "submit",
        &id,
        &["--input-stdin", "--timeout", "10"],
        Some(SECRET),
    );
    assert!(!ok, "{raw}");
    assert_eq!(err["error"]["code"], "provider_failed");
    assert_eq!(err["error"]["reason"], "verification_failed");
    assert!(!raw.contains(SECRET));
    fx.assert_secret_absent(SECRET);
    fx.children_dead();

    let fx = Fixture::new();
    let (ok, snapshot, _) = fx.provider_json(
        "login",
        &["--method", "api_key", "--start-timeout", "5", "--ttl", "30"],
    );
    assert!(ok);
    let id = snapshot["session_id"].as_str().unwrap().to_owned();
    let (ok, cancelled, _) = fx.session_json("cancel", &id, &[], None);
    assert!(ok);
    assert_eq!(cancelled["status"], "cancelled");
    fx.assert_secret_absent(SECRET);
    fx.children_dead();
}

#[test]
fn usage_maps_meters_budgets_null_errors_and_timeouts() {
    let fx = Fixture::new();
    fx.set_usage(&json!({
        "workspace": {"id": "ws", "name": "Acme"},
        "go": {
            "rolling": {"percent": 25.0, "limited": false, "resetsAt": 1795400000000_i64},
            "weekly": {"percent": 90.0, "limited": true, "resetsAt": 1795400000000_i64},
            "monthly": {"percent": 50.0, "limited": false}
        },
        "budgets": [
            {"id": "budget_1", "limit": 10.0, "spent": 12.0, "scope": "models", "per": "month", "resetsAt": 1795400000000_i64},
            {"id": "budget_2", "limit": 0.0, "spent": 1.0, "scope": "all"}
        ]
    }));
    let (ok, report, _) = fx.provider_json("usage", &["--timeout", "5"]);
    assert!(ok);
    assert_eq!(report["status"], "available");
    assert_eq!(report["plan"], "Acme");
    assert_eq!(report["buckets"].as_array().unwrap().len(), 5);
    assert_eq!(report["buckets"][0]["window"], "5-hour");
    assert_eq!(report["buckets"][0]["remaining_fraction"], 0.75);
    assert!(report["buckets"][0]["reset_time"].is_string());
    assert_eq!(report["buckets"][1]["window"], "weekly");
    assert_eq!(report["buckets"][1]["remaining_fraction"], 0.0);
    assert!(
        report["buckets"][3]["label"]
            .as_str()
            .unwrap()
            .contains("budget_1")
    );
    assert_eq!(report["buckets"][3]["remaining_fraction"], 0.0);
    assert!(report["buckets"][4]["used_fraction"].is_null());
    let calls = fx.calls();
    assert!(calls.iter().any(|call| {
        let args = call["args"].as_array().unwrap();
        args.iter()
            .any(|arg| arg == "/api/experimental/usage/limits")
            && args.iter().any(|arg| arg == "--standalone")
    }));
    fx.children_dead();

    fx.set_usage(&Value::Null);
    let (ok, report, _) = fx.provider_json("usage", &["--timeout", "5"]);
    assert!(ok);
    assert_eq!(report["status"], "unavailable");
    assert_eq!(report["buckets"], json!([]));

    fx.set_usage(&json!({}));
    let (ok, report, _) = fx.provider_json("usage", &["--timeout", "5"]);
    assert!(ok);
    assert_eq!(report["status"], "unavailable");

    fs::write(fx.fake_dir.join("usage.json"), "not json").unwrap();
    let (ok, err, _) = fx.provider_json("usage", &["--timeout", "5"]);
    assert!(!ok);
    assert_eq!(err["error"]["code"], "provider_failed");
    assert_eq!(err["error"]["reason"], "invalid_response");

    fs::remove_file(fx.fake_dir.join("usage.json")).unwrap();
    fs::write(fx.fake_dir.join("usage_fail"), "").unwrap();
    let (ok, report, _) = fx.provider_json("usage", &["--timeout", "5"]);
    assert!(ok);
    assert_eq!(report["status"], "unauthenticated");
    fx.children_dead();

    fs::remove_file(fx.fake_dir.join("usage_fail")).unwrap();
    fs::write(fx.fake_dir.join("delay_api"), "5").unwrap();
    let (ok, err, _) = fx.provider_json("usage", &["--timeout", "1"]);
    assert!(!ok);
    assert_eq!(err["error"]["code"], "timeout");
    fx.children_dead();

    fs::write(fx.fake_dir.join("delay_auth_list"), "5").unwrap();
    let (ok, err, _) = fx.provider_json("status", &["--timeout", "1"]);
    assert!(!ok);
    assert_eq!(err["error"]["code"], "timeout");
    fx.children_dead();
}

#[test]
fn logout_removes_only_active_stored_credential_and_refuses_environment_or_signed_out() {
    let fx = Fixture::new();
    fx.set_state(json!([
        {"type":"credential","id":"cred_1","label":"one@example.test","method":"oauth"},
        {"type":"credential","id":"cred_2","label":"two@example.test","method":"key"},
        {"type":"env","name":"OPENCODE_API_KEY"}
    ]));
    let (ok, report, _) = fx.provider_json("logout", &["--timeout", "5"]);
    assert!(ok);
    assert_eq!(report["status"], "logged_out");
    let state = fx.state();
    let connections = state[0]["connections"].as_array().unwrap();
    assert!(connections.iter().all(|item| item["id"] != "cred_1"));
    assert!(connections.iter().any(|item| item["id"] == "cred_2"));
    assert!(
        connections
            .iter()
            .any(|item| item["type"] == "env" && item["name"] == "OPENCODE_API_KEY")
    );
    let calls = fx.calls();
    assert!(calls.iter().any(|call| {
        let args = call["args"].as_array().unwrap();
        args.contains(&json!("logout"))
            && args.contains(&json!("opencode"))
            && args.contains(&json!("cred_1"))
            && args.contains(&json!("--standalone"))
    }));
    fx.children_dead();

    fx.clear_calls();
    fx.set_state(json!([{"type":"env","name":"OPENCODE_API_KEY"}]));
    let (ok, err, _) = fx.provider_json("logout", &["--timeout", "5"]);
    assert!(!ok);
    assert_eq!(err["error"]["code"], "provider_failed");
    assert_eq!(err["error"]["reason"], "credential_conflict");
    assert!(!fx.calls().iter().any(|call| {
        call["args"]
            .as_array()
            .unwrap()
            .iter()
            .any(|arg| arg == "logout")
    }));

    fx.clear_calls();
    fx.set_state(json!([]));
    let (ok, err, _) = fx.provider_json("logout", &["--timeout", "5"]);
    assert!(!ok);
    assert_eq!(err["error"]["code"], "invalid_input");
    assert!(!fx.calls().iter().any(|call| {
        call["args"]
            .as_array()
            .unwrap()
            .iter()
            .any(|arg| arg == "logout")
    }));

    fx.clear_calls();
    fx.set_state(
        json!([{"type":"credential","id":"cred_1","label":"one@example.test","method":"oauth"}]),
    );
    fs::write(fx.fake_dir.join("logout_fail"), "").unwrap();
    let (ok, err, _) = fx.provider_json("logout", &["--timeout", "5"]);
    assert!(!ok);
    assert_eq!(err["error"]["code"], "provider_failed");
    assert_eq!(err["error"]["reason"], "command_failed");
    fx.children_dead();
}

#[tokio::test]
async fn mcp_session_submit_accepts_a_secret_without_leaking_it() {
    let fx = Fixture::new();
    let cfg = McpConfig {
        runtime_dir: fx.rt.clone(),
        worker_exe: PathBuf::from(env!("CARGO_BIN_EXE_agent-auth")),
        fold_home: Some(fx.home.clone()),
        provider_home: Some(fx.home.clone()),
        provider_bins: BTreeMap::from([("opencode".into(), fx.bin.clone())]),
        url: None,
        token_file: None,
        dashboard_token_file: None,
        trusted_user: None,
        allow_insecure_http: false,
    };
    let login_req = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "provider_login", "arguments": {"provider": "opencode", "method": "api_key"}}
    });
    let login = handle_line(&cfg, &login_req.to_string()).await.unwrap();
    let login = login.result.unwrap();
    assert_ne!(login["isError"], json!(true));
    let snapshot = &login["structuredContent"];
    assert_eq!(snapshot["expected_input"]["kind"], "secret");
    let session_id = snapshot["session_id"].as_str().unwrap();
    let submit_req = json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {"name": "session_submit", "arguments": {"session_id": session_id, "input": SECRET, "timeout_secs": 10}}
    });
    let submitted = handle_line(&cfg, &submit_req.to_string()).await.unwrap();
    let submitted = submitted.result.unwrap();
    assert_ne!(submitted["isError"], json!(true));
    assert_eq!(submitted["structuredContent"]["status"], "authenticated");
    assert!(!submitted.to_string().contains(SECRET));
    fx.assert_secret_absent(SECRET);
    fx.children_dead();
}

#[tokio::test]
async fn dashboard_renders_secret_login_and_logout_for_opencode() {
    let fx = Fixture::new();
    let bound = BoundDashboard::bind(ServeOptions {
        listen: "127.0.0.1:0".parse().unwrap(),
        public_url: None,
        token: None,
        hub: None,
        settings: DashboardSettings {
            auth: AuthMode::None,
            providers: vec!["opencode".into()],
            runtime_dir: fx.rt.clone(),
            worker_exe: PathBuf::from(env!("CARGO_BIN_EXE_agent-auth")),
            provider_home: Some(fx.home.clone()),
            provider_bins: BTreeMap::from([("opencode".into(), fx.bin.clone())]),
            fold_home: Some(fx.home.clone()),
        },
    })
    .await
    .unwrap();
    let base = format!("http://{}", bound.state().listen);
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let handle = tokio::spawn(bound.run(async move {
        let _ = rx.await;
    }));
    let client = reqwest::Client::new();
    let mut dashboard = Value::Null;
    for _ in 0..100 {
        if let Ok(resp) = client.get(format!("{base}/api/dashboard")).send().await
            && let Ok(value) = resp.json::<Value>().await
        {
            dashboard = value;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let card = &dashboard["providers"][0];
    assert_eq!(card["descriptor"]["id"], "opencode");
    assert_eq!(card["descriptor"]["default_method"], "device");
    assert_eq!(
        card["descriptor"]["supported_methods"],
        json!(["device", "api_key"])
    );
    assert_eq!(card["descriptor"]["supports_logout"], true);
    let html = client
        .get(format!("{base}/"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(html.contains("app.js"));
    let app = client
        .get(format!("{base}/assets/app.js"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(app.contains("OpenCode"));
    assert!(app.contains("api_key"));

    let login: Value = client
        .post(format!("{base}/api/providers/opencode/login"))
        .header(reqwest::header::ORIGIN, &base)
        .json(&json!({"method": "api_key"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(login["method"], "api_key");
    assert_eq!(login["expected_input"]["kind"], "secret");
    assert_eq!(login["expected_input"]["required"], true);
    let session_id = login["session_id"].as_str().unwrap();
    let submit = client
        .post(format!("{base}/api/sessions/{session_id}/submit"))
        .header(reqwest::header::ORIGIN, &base)
        .json(&json!({"input": SECRET}))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!submit.contains(SECRET));
    let mut authenticated = false;
    for _ in 0..200 {
        let card: Value = client
            .get(format!("{base}/api/dashboard"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let card = &card["providers"][0];
        if card["check"]["report"]["status"] == "authenticated"
            && card["session"]["status"] == "authenticated"
        {
            authenticated = true;
            assert!(!card.to_string().contains(SECRET));
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(authenticated);
    fx.assert_secret_absent(SECRET);
    fx.children_dead();

    let resp = client
        .post(format!("{base}/api/providers/opencode/logout"))
        .header(reqwest::header::ORIGIN, &base)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::ACCEPTED);
    let mut signed_out = false;
    for _ in 0..200 {
        let card: Value = client
            .get(format!("{base}/api/dashboard"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if card["providers"][0]["check"]["report"]["status"] == "unauthenticated" {
            signed_out = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(signed_out);
    let _ = tx.send(());
    handle.await.unwrap().unwrap();
    fx.children_dead();
}

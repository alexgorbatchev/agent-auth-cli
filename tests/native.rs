mod common;

use common::write_executable;
use serde_json::Value;
use std::{
    fs,
    io::Write,
    process::{Command, Stdio},
    time::Duration,
};

struct Fixture(tempfile::TempDir);

impl Fixture {
    fn new(provider: &str, script: &str) -> Self {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let bin = dir.path().join(provider);
        write_executable(&bin, script);
        Self(dir)
    }
    fn cmd(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_agent-auth"));
        cmd.env_clear();
        if let Some(profile) = std::env::var_os("LLVM_PROFILE_FILE") {
            cmd.env("LLVM_PROFILE_FILE", profile);
        }
        cmd.env("PATH", self.0.path())
            .env("HOME", self.0.path())
            .env("REMARKABLE_CONFIG", self.0.path().join("paired"))
            .env("TWG_SITE", "example.atlassian.net")
            .env("TWG_PROFILE", "work")
            .env("TWG_AGENT_DEFAULTS", "1")
            .arg("--runtime-dir")
            .arg(self.0.path().join("rt"));
        cmd
    }
    fn run(&self, args: &[&str], input: Option<&str>) -> Value {
        let mut child = self
            .cmd()
            .arg("--json")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(code) = input {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(code.as_bytes())
                .unwrap();
        }
        let out = child.wait_with_output().unwrap();
        for bytes in [&out.stdout, &out.stderr] {
            let text = String::from_utf8_lossy(bytes);
            assert!(!text.contains("SECRET") && !text.contains("abcdefgh"));
        }
        serde_json::from_slice(if out.status.success() {
            &out.stdout
        } else {
            &out.stderr
        })
        .unwrap()
    }
    fn compact(&self, args: &[&str]) -> String {
        let out = self.cmd().env("AGENT", "1").args(args).output().unwrap();
        let result = String::from_utf8([out.stdout, out.stderr].concat()).unwrap();
        assert!(!result.contains("SECRET"));
        result
    }
    fn login(&self, name: &str, ttl: &str) -> String {
        let snap = self.run(&["provider", "login", name, "--ttl", ttl], None);
        assert_eq!(snap["status"], "awaiting_input", "{snap}");
        snap["session_id"].as_str().unwrap().to_owned()
    }
    fn cleanup(&self) {
        for _ in 0..150 {
            if fs::read_dir(self.0.path().join("rt"))
                .unwrap()
                .next()
                .is_none()
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("worker did not clean up");
    }
    fn controls(&self, name: &str) {
        let id = self.login(name, "10");
        assert_eq!(
            self.run(&["session", "cancel", &id], None)["status"],
            "cancelled"
        );
        self.cleanup();
        self.login(name, "1");
        self.cleanup();
    }
}

const REMARKABLE: &str = r#"#!/bin/sh
[ "$NO_BROWSER" = 1 ] && [ -n "$BROWSER" ] && [ "$AGENT" = 1 ] || exit 1
echo SECRET >&2
echo SECRET
case "$1 $2" in
  "auth status")
    [ -f "$HOME/offline" ] && exit 5
    [ -f "$REMARKABLE_CONFIG" ] || exit 4 ;;
  "auth pair")
    echo "$3" >&2
    [ "$3" = abcdefgh ] || exit 4
    : > "$REMARKABLE_CONFIG" ;;
  *) exit 1 ;;
esac
"#;

#[test]
fn local_discovery_ignores_hosted_selection() {
    let fx = Fixture::new("remarkable", REMARKABLE);
    let config = fx.0.path().join(".config/agent-auth");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("config.toml"), "dashboard.providers = ['gh']").unwrap();
    for verb in ["status", "usage"] {
        let result = fx.run(&["provider", verb], None);
        let rows = result["providers"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["provider"], "remarkable");
    }
}

#[test]
fn pairing_requires_explicit_input_and_verifies_cloud_access() {
    let fx = Fixture::new("remarkable", REMARKABLE);
    let status = || fx.run(&["provider", "status", "remarkable"], None);
    assert_eq!(status()["status"], "unauthenticated");
    fx.controls("remarkable");
    let id = fx.login("remarkable", "15");
    let snap = fx.run(&["session", "status", &id], None);
    assert_eq!(
        snap["auth_url"],
        "https://my.remarkable.com/device/desktop/connect"
    );
    assert!(
        snap["expected_input"]["prompt"]
            .as_str()
            .unwrap()
            .contains("replaces")
    );
    let submit =
        |id: &str, code: &str| fx.run(&["session", "submit", id, "--input-stdin"], Some(code));
    assert_eq!(submit(&id, "bad")["error"]["code"], "invalid_input");
    let rejected = submit(&id, "BADCODE1");
    assert_eq!(rejected["error"]["code"], "provider_failed");
    assert_eq!(rejected["error"]["reason"], "credentials_rejected");
    assert_eq!(rejected["error"]["retryable"], false);
    fx.cleanup();
    assert_eq!(status()["status"], "unauthenticated");
    fs::write(fx.0.path().join("offline"), "").unwrap();
    let offline = status();
    assert_eq!(offline["error"]["code"], "provider_failed");
    assert_eq!(offline["error"]["reason"], "unreachable");
    assert_eq!(offline["error"]["retryable"], true);
    let fields = fx.compact(&["provider", "status", "remarkable"]);
    assert!(
        fields.contains("error_reason:unreachable") && fields.contains("retryable:true"),
        "{fields}"
    );
    assert_eq!(
        submit(&fx.login("remarkable", "15"), "abcdefgh")["error"]["code"],
        "provider_failed"
    );
    fx.cleanup();
    fs::remove_file(fx.0.path().join("offline")).unwrap();
    assert_eq!(
        submit(&fx.login("remarkable", "15"), "abcdefgh")["status"],
        "authenticated"
    );
    fx.cleanup();
    let paired = status();
    assert_eq!(paired["status"], "authenticated");
    assert_eq!(paired["account"].get("identity"), Some(&Value::Null));
    assert_eq!(paired["account"]["credential_type"], "device_pairing");
    assert!(
        fx.compact(&["provider", "status"])
            .contains("identity_kind:unknown")
    );
}

#[test]
fn broken_provider_executables_report_the_same_launch_failure() {
    for tool in [
        "codex",
        "claude",
        "agy",
        "remarkable",
        "gh",
        "twg",
        "gws",
        "gcloud",
        "docker",
        "npm",
        "vercel",
        "amp",
        "fly",
        "aws",
        "airlift",
        "android-fleet",
    ] {
        let fx = Fixture::new(tool, "#!/missing-interpreter\n");
        let result = fx.run(&["provider", "status", tool], None);
        assert_eq!(
            result["error"]["reason"], "launch_failed",
            "{tool}: {result}"
        );
        assert_eq!(result["error"]["retryable"], false);
    }
}

#[test]
fn unsupported_operations_do_not_run_providers_or_invent_quota() {
    let fx = Fixture::new("remarkable", "#!/bin/sh\n: > \"$HOME/ran\"\n");
    for verb in ["usage", "logout"] {
        assert_eq!(
            fx.run(&["provider", verb, "remarkable"], None)["error"]["code"],
            "unsupported_operation"
        );
    }
    let all = fx.run(&["provider", "usage"], None);
    assert_eq!(all["providers"].as_array().unwrap().len(), 1);
    let row = &all["providers"][0];
    assert_eq!(row["provider"], "remarkable");
    assert_eq!(row["status"], "unavailable");
    assert_eq!(row["error"]["code"], "unsupported_operation");
    assert_eq!(row["buckets"], serde_json::json!([]));
    assert!(!fx.0.path().join("ran").exists());
}

const GH: &str = r#"#!/bin/sh
[ "$GH_BROWSER" = "$BROWSER" ] && [ "$NO_BROWSER" = 1 ] && [ "$GH_PROMPT_DISABLED" = 1 ] || exit 3
echo SECRET >&2
case "$*" in
  "auth status --json hosts --no-refresh"|"auth status --json hosts --no-refresh --hostname git.example.com")
    if [ -f "$HOME/status" ]; then /bin/cat "$HOME/status"; else echo '{"hosts":{}}'; fi ;;
  "auth switch --hostname git.example.com --user octo")
    echo '{"hosts":{"git.example.com":[{"active":true,"state":"success","login":"octo"},{"active":false,"state":"success","login":"other"}]}}' > "$HOME/status" ;;
  "auth switch --hostname git.example.com --user other")
    [ ! -f "$HOME/restore-fails" ] || exit 8
    if [ -f "$HOME/restore-slow" ]; then
      : > "$HOME/restore-started"
      /bin/sleep 4.3
    fi
    echo '{"hosts":{"git.example.com":[{"active":false,"state":"success","login":"octo"},{"active":true,"state":"success","login":"other"}]}}' > "$HOME/status" ;;
  "auth login --web --skip-ssh-key"|"auth login --web --skip-ssh-key --hostname git.example.com")
    if [ -f "$HOME/env" ]; then echo "The value of the GH_TOKEN environment variable is being used for authentication." >&2; exit 1; fi
    echo '! First copy your one-time code: ABCD-1234' >&2
    echo 'Open this URL to continue in your web browser: https://git.example.com/login/device' >&2
    while [ ! -f "$HOME/done" ]; do /bin/sleep 0.05; done
    [ ! -f "$HOME/rejected" ] || exit 1
    if [ -f "$HOME/approved-status" ]; then
      /bin/cat "$HOME/approved-status" > "$HOME/status"
      echo '✓ Logged in as wrong' >&2
    fi ;;
  *) exit 1 ;;
esac
"#;
const ACCOUNTS: &str = r#"{"hosts":{"git.example.com":[
    {"active":false,"state":"success","login":"other"},
    {"active":true,"state":"success","login":"octo","token":"SECRET","tokenSource":"GH_ENTERPRISE_TOKEN"}
]}}"#;

#[test]
fn github_checks_active_account_and_redacts_native_errors() {
    let fx = Fixture::new("gh", GH);
    let file = fx.0.path().join("status");
    let status = || fx.run(&["provider", "status", "gh"], None);
    assert_eq!(status()["status"], "unauthenticated");
    fs::write(&file, ACCOUNTS).unwrap();
    let acct = &status()["account"];
    assert_eq!(acct["login"], "octo");
    assert_eq!(
        acct["identity"],
        serde_json::json!({"kind":"login", "value":"octo"})
    );
    assert_eq!(acct["credential_type"], "environment_token");
    assert_eq!(acct["host"], "git.example.com");
    assert_eq!(acct["auth_method"], "Environment token");
    for (state, source, error, expected) in [
        ("error", "GH_TOKEN", "HTTP 401 SECRET", "environment token"),
        (
            "error",
            "keyring",
            "Bad credentials SECRET",
            "stored credentials",
        ),
        ("error", "keyring", "dial tcp SECRET", "connectivity"),
        ("timeout", "keyring", "SECRET", "did not respond"),
    ] {
        fs::write(&file,serde_json::json!({"hosts":{"github.com":[{"active":true,"state":state,"tokenSource":source,"error":error}]}}).to_string()).unwrap();
        assert!(
            status()["error"]["message"]
                .as_str()
                .unwrap()
                .contains(expected)
        );
    }
    fs::write(&file, "SECRET").unwrap();
    assert_eq!(status()["error"]["reason"], "invalid_response");
    fs::write(fx.0.path().join("env"), "").unwrap();
    let err = fx.run(&["provider", "login", "gh"], None);
    assert_eq!(err["error"]["reason"], "credential_conflict");
    assert_eq!(err["error"]["retryable"], false);
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("gh failed:")
    );
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap()
            .contains("environment token"),
        "{err}"
    );
    fx.cleanup();
}

#[tokio::test]
async fn github_restores_the_active_account_when_startup_ack_cannot_be_written() {
    use agent_auth_cli::{
        protocol::AuthMethod,
        session::{
            store,
            worker::{WorkerArgs, run_worker_inner},
        },
    };
    use std::io::{self, Write};

    struct BrokenAck;
    impl Write for BrokenAck {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let fx = Fixture::new("gh", GH);
    let home = fx.0.path();
    let runtime = home.join("rt");
    let status = home.join("status");
    let session_id = "0123456789abcdef";
    fs::write(
        &status,
        r#"{"hosts":{"git.example.com":[{"active":false,"state":"success","login":"octo"},{"active":true,"state":"success","login":"other"}]}}"#,
    )
    .unwrap();
    let err = run_worker_inner(
        WorkerArgs {
            session_id: session_id.into(),
            runtime_dir: runtime.clone(),
            provider: "gh".into(),
            method: AuthMethod::Device,
            ttl_secs: 10,
            start_timeout_secs: 5,
            provider_bin: Some(home.join("gh")),
            home: Some(home.to_owned()),
            claude_console: false,
            claude_sso: false,
            claude_email: None,
            account: Some("octo".into()),
        },
        &mut BrokenAck,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(err.code(), "io_error");
    let state: Value = serde_json::from_slice(&fs::read(&status).unwrap()).unwrap();
    assert!(state["hosts"]["git.example.com"][1]["active"] == true);
    assert_eq!(state["hosts"]["git.example.com"][1]["login"], "other");
    assert!(!store::socket_path(&runtime, session_id).exists());
    assert!(!store::meta_path(&runtime, session_id).exists());
}

#[test]
fn github_waits_for_native_approval_and_checks_the_same_host() {
    let fx = Fixture::new("gh", GH);
    fx.controls("gh");
    let id = fx.login("gh", "15");
    let snap = fx.run(&["session", "status", &id], None);
    assert_eq!(snap["auth_url"], "https://git.example.com/login/device");
    assert_eq!(snap["user_code"], "ABCD-1234");
    assert_eq!(snap["expected_input"]["required"], false);
    let err = fx.run(&["session", "submit", &id, "--input-stdin"], Some("SECRET"));
    assert_eq!(err["error"]["code"], "invalid_input");
    fs::write(
        fx.0.path().join("status"),
        ACCOUNTS.replace("GH_ENTERPRISE_TOKEN", "keyring"),
    )
    .unwrap();
    fs::write(fx.0.path().join("done"), "").unwrap();
    let wait = |id: &str| fx.run(&["session", "wait", id], None);
    let snap = wait(&id);
    assert_eq!(snap["status"], "authenticated", "{snap}");
    assert_eq!(snap["account"]["login"], "octo");
    assert_eq!(snap["account"]["credential_type"], "stored_token");
    fx.cleanup();
    fs::remove_file(fx.0.path().join("status")).unwrap();
    assert_eq!(
        wait(&fx.login("gh", "15"))["error"]["code"],
        "provider_failed"
    );
    fx.cleanup();
    fs::write(fx.0.path().join("rejected"), "").unwrap();
    assert_eq!(
        wait(&fx.login("gh", "15"))["error"]["code"],
        "provider_failed"
    );
    fx.cleanup();
}

#[test]
fn github_overlapping_sign_ins_take_their_restore_points_in_order() {
    let fx = Fixture::new(
        "gh",
        r#"#!/bin/sh
case "$1 $2" in
  'auth status')
    active=$(/bin/cat "$HOME/active")
    printf '{"hosts":{"git.example.com":['
    sep=
    for user in alice bob carol; do
      selected=false
      if [ "$active" = "$user" ]; then selected=true; fi
      printf '%s{"login":"%s","active":%s,"state":"success"}' "$sep" "$user" "$selected"
      sep=,
    done
    printf ']}}' ;;
  'auth switch') printf '%s' "$6" > "$HOME/active" ;;
  'auth login')
    echo '! First copy your one-time code: ABCD-1234' >&2
    echo 'Open this URL to continue in your web browser: https://git.example.com/login/device' >&2
    exec /bin/sleep 30 ;;
  *) exit 1 ;;
esac
"#,
    );
    let active = fx.0.path().join("active");
    fs::write(&active, "alice").unwrap();
    let first = fx.run(
        &["provider", "login", "gh", "--account", "bob", "--ttl", "10"],
        None,
    );
    let (selection, first, second) = std::thread::scope(|scope| {
        let carol = scope.spawn(|| {
            fx.run(
                &[
                    "provider",
                    "login",
                    "gh",
                    "--account",
                    "carol",
                    "--ttl",
                    "10",
                ],
                None,
            )
        });
        std::thread::sleep(Duration::from_millis(400));
        let selection = fs::read_to_string(&active).unwrap();
        let first = fx.run(
            &["session", "cancel", first["session_id"].as_str().unwrap()],
            None,
        );
        let second = carol.join().unwrap();
        let second = fx.run(
            &["session", "cancel", second["session_id"].as_str().unwrap()],
            None,
        );
        (selection, first, second)
    });
    fx.cleanup();
    assert_eq!(first["status"], "cancelled");
    assert_eq!(second["status"], "cancelled");
    assert_eq!(selection, "bob");
    assert_eq!(fs::read_to_string(active).unwrap(), "alice");
}

#[test]
fn github_cancel_waits_for_slow_restoration_and_surfaces_failure() {
    for flag in ["restore-slow", "restore-fails"] {
        let fx = Fixture::new("gh", GH);
        let home = fx.0.path();
        fs::write(
            home.join("status"),
            r#"{"hosts":{"git.example.com":[{"active":false,"state":"success","login":"octo"},{"active":true,"state":"success","login":"other"}]}}"#,
        )
        .unwrap();
        fs::write(home.join(flag), "").unwrap();
        let snap = fx.run(&["provider", "login", "gh", "--account", "octo"], None);
        assert_eq!(snap["status"], "awaiting_input", "{snap}");
        let id = snap["session_id"].as_str().unwrap();
        let result = fx.run(&["session", "cancel", id], None);
        let current = fx.run(&["provider", "status", "gh"], None);
        if flag == "restore-slow" {
            assert_eq!(result["status"], "cancelled", "{result}");
            assert_eq!(current["account"]["login"], "other");
        } else {
            assert_eq!(result["error"]["reason"], "command_failed", "{result}");
            assert_eq!(current["account"]["login"], "octo");
        }
        fx.cleanup();
    }
}

#[test]
fn github_switch_and_issue_tracker_observe_completed_login_cleanup() {
    let fx = Fixture::new(
        "gh",
        r#"#!/bin/sh
case "$1 $2" in
  'auth status')
    active=$(/bin/cat "$HOME/active")
    printf '{"hosts":{"github.com":['
    sep=
    for user in alice bob carol; do
      selected=false
      if [ "$active" = "$user" ]; then selected=true; fi
      printf '%s{"login":"%s","active":%s,"state":"success","scopes":"repo"}' "$sep" "$user" "$selected"
      sep=,
    done
    printf ']}}' ;;
  'auth switch')
    if [ "$6" = 'alice' ]; then
      : > "$HOME/restoring"
      /bin/sleep 0.5
    fi
    printf '%s' "$6" > "$HOME/active" ;;
  'auth refresh')
    /bin/cat "$HOME/active" > "$HOME/refreshed-account"
    echo '! First copy your one-time code: ABCD-1234' >&2
    echo 'Open this URL to continue in your web browser: https://github.com/login/device' >&2
    exec /bin/sleep 30 ;;
  'auth login')
    echo '! First copy your one-time code: ABCD-1234' >&2
    echo 'Open this URL to continue in your web browser: https://github.com/login/device' >&2
    exec /bin/sleep 30 ;;
  *) exit 1 ;;
esac
"#,
    );
    let home = fx.0.path();
    write_executable(&home.join("issue-tracker"), "#!/bin/sh\nexit 1\n");
    let active = home.join("active");
    fs::write(&active, "alice").unwrap();
    let start_gh = || {
        let snap = fx.run(&["provider", "login", "gh", "--account", "bob"], None);
        snap["session_id"].as_str().unwrap().to_owned()
    };
    let cancel = |id: &str| fx.run(&["session", "cancel", id], None);

    let gh = start_gh();
    let (cancelled, switched) = std::thread::scope(|scope| {
        let cancellation = scope.spawn(|| cancel(&gh));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !home.join("restoring").is_file() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let switched = fx.run(&["provider", "switch", "gh", "carol"], None);
        (cancellation.join().unwrap(), switched)
    });
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(switched["account"]["login"], "carol", "{switched}");
    assert_eq!(fs::read_to_string(&active).unwrap(), "carol");

    let gh = start_gh();
    let (cancelled, issue_tracker) = std::thread::scope(|scope| {
        let sign_in = scope.spawn(|| fx.login("issue-tracker", "10"));
        std::thread::sleep(Duration::from_millis(250));
        let cancelled = cancel(&gh);
        (cancelled, sign_in.join().unwrap())
    });
    cancel(&issue_tracker);
    fx.cleanup();
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(
        fs::read_to_string(home.join("refreshed-account")).unwrap(),
        "carol"
    );
}

#[test]
fn github_targeted_login_rejects_the_wrong_identity_and_restores_only_its_own_selection() {
    for (previous, active_after_login, expected) in [
        ("other", "wrong", "other"),
        ("octo", "wrong", "octo"),
        ("other", "octo", "octo"),
    ] {
        let fx = Fixture::new("gh", GH);
        let home = fx.0.path();
        let state = |active| {
            let accounts = ["other", "octo", "wrong"].map(|login| {
                serde_json::json!({"login": login, "state": "success", "active": login == active})
            });
            serde_json::json!({"hosts": {"git.example.com": accounts}}).to_string()
        };
        fs::write(home.join("status"), state(previous)).unwrap();
        fs::write(home.join("approved-status"), state(active_after_login)).unwrap();

        let started = fx.run(&["provider", "login", "gh", "--account", "octo"], None);
        let id = started["session_id"].as_str().unwrap();
        fs::write(home.join("done"), "").unwrap();
        let result = fx.run(&["session", "wait", id], None);
        fx.cleanup();

        assert_eq!(result["error"]["reason"], "verification_failed", "{result}");
        let current = fx.run(&["provider", "status", "gh"], None);
        assert_eq!(current["account"]["login"], expected, "{current}");
    }
}

#[test]
fn github_waiters_arriving_during_expiry_cleanup_receive_the_expired_result() {
    let fx = Fixture::new("gh", GH);
    let home = fx.0.path();
    fs::write(
        home.join("status"),
        r#"{"hosts":{"git.example.com":[{"active":false,"state":"success","login":"octo"},{"active":true,"state":"success","login":"other"}]}}"#,
    )
    .unwrap();
    fs::write(home.join("restore-slow"), "").unwrap();
    let started = fx.run(
        &["provider", "login", "gh", "--account", "octo", "--ttl", "1"],
        None,
    );
    let id = started["session_id"].as_str().unwrap();
    let wait = || fx.run(&["session", "wait", id], None);
    let (early, late) = std::thread::scope(|scope| {
        let early = scope.spawn(wait);
        let before = std::time::Instant::now();
        while !home.join("restore-started").exists() {
            assert!(before.elapsed() < Duration::from_secs(4));
            std::thread::sleep(Duration::from_millis(10));
        }
        let late = wait();
        (early.join().unwrap(), late)
    });
    fx.cleanup();

    assert_eq!(early["error"]["code"], "session_expired", "{early}");
    assert_eq!(late["error"]["code"], "session_expired", "{late}");
    let current = fx.run(&["provider", "status", "gh"], None);
    assert_eq!(current["account"]["login"], "other");
}

#[test]
fn github_respects_explicit_host_and_config_and_rejects_unexpected_links() {
    let fx = Fixture::new(
        "gh",
        r#"#!/bin/sh
[ "$GH_CONFIG_DIR" = "$HOME/custom" ] || exit 1
case "$*" in
  "auth status --json hosts --no-refresh --hostname git.example.com")
    echo '{"hosts":{"github.com":[{"active":true,"state":"success","login":"other"}],"git.example.com":[{"active":true,"state":"success","login":"selected"}]}}' ;;
  "auth login --web --skip-ssh-key")
    echo '! First copy your one-time code: ABCD-1234' >&2
    echo 'Open this URL to continue in your web browser: https://other.example.com/login/device' >&2 ;;
  *) exit 1 ;;
esac
"#,
    );
    let run = |verb: &str| {
        fx.cmd()
            .arg("--json")
            .env("GH_HOST", "git.example.com")
            .env("GH_CONFIG_DIR", fx.0.path().join("custom"))
            .args(["provider", verb, "gh"])
            .output()
            .unwrap()
    };
    let out = run("status");
    let report = serde_json::from_slice::<Value>(&out.stdout).unwrap();
    assert_eq!(report["account"]["login"], "selected");
    assert_eq!(report["account"]["credential_type"], "unknown");
    let out = run("login");
    assert!(!out.status.success());
    assert!(!String::from_utf8_lossy(&out.stderr).contains("other.example.com"));
    fx.cleanup();
}

const TRACKER_GH: &str = include_str!("fixtures/issue-tracker-gh");

fn tracker() -> Fixture {
    let fx = Fixture::new("gh", TRACKER_GH);
    write_executable(&fx.0.path().join("issue-tracker"), "#!/bin/sh\nexit 1\n");
    fx
}

const PROJECT_ACCOUNTS: &str = r#"{"hosts":{"github.com":[
    {"active":true,"state":"success","login":"octo","scopes":"repo, project, gist","tokenSource":"keyring","token":"SECRET"},
    {"active":false,"state":"success","login":"bot","scopes":"project","tokenSource":"keyring"}
]}}"#;

#[test]
fn issue_tracker_discovery_requires_both_tools_or_an_explicit_auth_helper() {
    let fx = Fixture::new("gh", TRACKER_GH);
    let list = || {
        fx.run(&["provider", "list"], None)["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == "issue-tracker")
            .unwrap()
            .clone()
    };
    assert_eq!(list()["available"], false);
    let status = ["provider", "status", "issue-tracker"];
    assert_eq!(fx.run(&status, None)["error"]["code"], "provider_not_found");
    let helper = fx.0.path().join("gh");
    assert_eq!(
        fx.run(
            &[
                "provider",
                "status",
                "issue-tracker-cli",
                "--provider-bin",
                helper.to_str().unwrap()
            ],
            None
        )["status"],
        "unauthenticated"
    );
    write_executable(&fx.0.path().join("issue-tracker"), "#!/bin/sh\nexit 1\n");
    let descriptor = list();
    assert_eq!(descriptor["available"], true);
    assert_eq!(descriptor["binary"], "gh");
    assert_eq!(
        descriptor["supported_methods"],
        serde_json::json!(["device"])
    );
    assert_eq!(descriptor["supports_logout"], false);
    assert_eq!(descriptor["supports_usage"], false);
    fs::remove_file(helper).unwrap();
    assert_eq!(list()["available"], false);
    assert_eq!(fx.run(&status, None)["error"]["code"], "provider_not_found");
}

#[test]
fn issue_tracker_requires_project_scope_and_checks_the_selected_account() {
    let fx = tracker();
    let file = fx.0.path().join("status");
    let status = || fx.run(&["provider", "status", "issue-tracker"], None);
    assert_eq!(status()["status"], "unauthenticated");
    for data in [
        PROJECT_ACCOUNTS.replace("repo, project, gist", "read:project"),
        PROJECT_ACCOUNTS.replace("repo, project, gist", "repo, projects"),
        PROJECT_ACCOUNTS.replace("repo, project, gist", ""),
        PROJECT_ACCOUNTS.replace(r#""scopes":"repo, project, gist","#, ""),
    ] {
        fs::write(&file, data).unwrap();
        let row = status();
        assert_eq!(row["status"], "unauthenticated", "{row}");
        assert_eq!(row["error"]["reason"], "access_denied");
        assert!(row["account"].is_null());
    }
    fs::write(&file, PROJECT_ACCOUNTS).unwrap();
    let row = status();
    assert_eq!(row["provider"], "issue-tracker");
    assert_eq!(row["account"]["login"], "octo");
    assert_eq!(row["account"]["host"], "github.com");
    let config = fx.0.path().join(".config/issue-tracker");
    fs::create_dir_all(&config).unwrap();
    let path = config.join("config.toml");
    fs::write(&path, "Account = 'octo'\nagent_account = 'BOT'").unwrap();
    fs::write(fx.0.path().join("named"), "").unwrap();
    assert_eq!(status()["account"]["login"], "octo");
    let configured = |user: &str| {
        let out = fx
            .cmd()
            .env("AGENT", "1")
            .env("GH_HOST", "git.example.com")
            .env("GH_TOKEN", "SECRET")
            .env("GITHUB_TOKEN", "SECRET")
            .env("ISSUE_TRACKER_AGENT_ACCOUNT", user)
            .args(["--json", "provider", "status", "issue-tracker"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    assert_eq!(configured("")["account"]["login"], "bot");
    assert_eq!(configured("octo")["account"]["login"], "octo");
    assert_eq!(configured("nobody")["status"], "unauthenticated");
    // Issue Tracker applies every case-insensitive setting in TOML table order.
    fs::write(&path, "Account = 'octo'\naccount = 'bot'").unwrap();
    assert_eq!(status()["account"]["login"], "bot");
    let err = fx.run(&["provider", "login", "issue-tracker"], None);
    assert_eq!(err["error"]["reason"], "credential_conflict", "{err}");
    assert!(!fx.0.path().join("flow").exists());
    fx.cleanup();
    for invalid in [
        "account = ['SECRET']",
        "Account = 'octo'\naccount = ['SECRET']",
        "SECRET =",
    ] {
        fs::write(&path, invalid).unwrap();
        assert_eq!(status()["error"]["reason"], "configuration");
    }
}

#[test]
fn issue_tracker_login_and_refresh_verify_project_access_after_approval() {
    let fx = tracker();
    let file = fx.0.path().join("status");
    let done = fx.0.path().join("done");
    let flow = fx.0.path().join("flow");
    fx.controls("issue-tracker");
    let id = fx.login("issue-tracker", "15");
    let snap = fx.run(&["session", "status", &id], None);
    assert_eq!(snap["provider"], "issue-tracker");
    assert_eq!(snap["auth_url"], "https://github.com/login/device");
    assert_eq!(snap["user_code"], "A1B2-C3D4");
    assert_eq!(fs::read_to_string(&flow).unwrap(), "login\n");
    fs::write(&file, PROJECT_ACCOUNTS.replace("project", "read:project")).unwrap();
    fs::write(&done, "").unwrap();
    let wait = |id: &str| fx.run(&["session", "wait", id], None);
    assert_eq!(wait(&id)["error"]["reason"], "verification_failed");
    fx.cleanup();
    fs::remove_file(&done).unwrap();
    let id = fx.login("issue-tracker", "15");
    assert_eq!(fs::read_to_string(&flow).unwrap(), "refresh\n");
    fs::write(&file, PROJECT_ACCOUNTS).unwrap();
    fs::write(&done, "").unwrap();
    let result = wait(&id);
    assert_eq!(result["status"], "authenticated", "{result}");
    assert_eq!(result["account"]["login"], "octo");
    fx.cleanup();

    // A concurrent switch of the active gh account must not validate a refresh.
    fs::remove_file(&done).unwrap();
    let id = fx.login("issue-tracker", "15");
    fs::write(&file, PROJECT_ACCOUNTS.replace("octo", "other")).unwrap();
    fs::write(&done, "").unwrap();
    assert_eq!(wait(&id)["error"]["reason"], "verification_failed");
    fx.cleanup();
}

#[test]
fn issue_tracker_rejects_ambiguous_github_status_before_login_and_during_checks() {
    let fx = tracker();
    for data in [
        PROJECT_ACCOUNTS.replace(r#""active":true"#, r#""active":false"#),
        PROJECT_ACCOUNTS.replace(r#""active":false"#, r#""active":true"#),
        PROJECT_ACCOUNTS.replace(r#""login":"octo""#, r#""login":"""#),
        PROJECT_ACCOUNTS.replace("github.com", "other.example.com"),
        PROJECT_ACCOUNTS.replace(r#""state":"success""#, r#""state":"unknown""#),
    ] {
        fs::write(fx.0.path().join("status"), data).unwrap();
        let result = fx.run(&["provider", "login", "issue-tracker"], None);
        if let Some(id) = result["session_id"].as_str() {
            fx.run(&["session", "cancel", id], None);
        }
        fx.cleanup();
        assert_eq!(result["error"]["reason"], "invalid_response", "{result}");
        assert!(!fx.0.path().join("flow").exists());
        let status = fx.run(&["provider", "status", "issue-tracker"], None);
        assert_eq!(status["error"]["reason"], "invalid_response", "{status}");
    }
}

#[test]
fn issue_tracker_does_not_replace_an_environment_token() {
    let fx = tracker();
    let file = fx.0.path().join("status");
    let env = PROJECT_ACCOUNTS.replace("keyring", "GH_TOKEN");
    fs::write(&file, &env).unwrap();
    let status = || fx.run(&["provider", "status", "issue-tracker"], None);
    assert_eq!(status()["account"]["credential_type"], "environment_token");
    fs::write(&file, env.replace("project", "read:project")).unwrap();
    assert_eq!(status()["error"]["reason"], "credential_conflict");
    let err = fx.run(&["provider", "login", "issue-tracker"], None);
    assert_eq!(err["error"]["reason"], "credential_conflict");
    assert!(!fx.0.path().join("flow").exists());
    fx.cleanup();
}

const TWG: &str = include_str!("fixtures/twg");

#[test]
fn twg_device_login_verifies_selected_account_and_signs_out() {
    let fx = Fixture::new("twg", TWG);
    let status = || fx.run(&["provider", "status", "twg"], None);
    assert_eq!(
        fx.run(&["provider", "status"], None)["providers"][0]["provider"],
        "twg"
    );
    assert_eq!(status()["status"], "unauthenticated");
    assert_eq!(
        fx.run(&["provider", "usage", "twg"], None)["error"]["code"],
        "unsupported_operation"
    );
    fx.controls("twg");
    let id = fx.login("twg", "15");
    let snap = fx.run(&["session", "status", &id], None);
    assert_eq!(snap["user_code"], "AB12-CD34");
    assert_eq!(
        snap["auth_url"],
        "https://auth.atlassian.com/oauth/activate?user_code=AB12-CD34"
    );
    assert_eq!(snap["expected_input"]["required"], false);
    let metadata = fs::read_to_string(fx.0.path().join(format!("rt/{id}.meta.json"))).unwrap();
    for secret in ["AB12-CD34", "activate", "SECRET"] {
        assert!(!metadata.contains(secret));
    }
    fs::write(fx.0.path().join("answer"), "approve").unwrap();
    let result = fx.run(&["session", "wait", &id], None);
    assert_eq!(result["status"], "authenticated", "{result}");
    let account = &result["account"];
    assert_eq!(account["email"], "dana@example.com");
    assert_eq!(account["host"], "example.atlassian.net");
    assert_eq!(account["profile"], "work");
    assert!(account["workspace"].is_null());
    assert_eq!(account["identity"]["kind"], "email");
    assert_eq!(account["identity"]["value"], "dana@example.com");
    assert_eq!(account["credential_type"], "stored_token");
    fx.cleanup();
    assert_eq!(status()["account"], *account);
    for fields in [
        fx.compact(&["provider", "status", "twg"]),
        fx.compact(&["provider", "status"]),
    ] {
        for expected in [
            "identity_kind:email",
            "identity:dana@example.com",
            "profile:work",
            "credential_type:stored_token",
        ] {
            assert!(fields.contains(expected), "{fields}");
        }
        assert!(!fields.contains("workspace:"));
    }
    let ambiguous = fx
        .cmd()
        .env_remove("TWG_PROFILE")
        .args(["provider", "logout", "twg"])
        .output()
        .unwrap();
    assert!(!ambiguous.status.success());
    assert!(String::from_utf8_lossy(&ambiguous.stderr).contains("TWG_PROFILE"));
    for verb in ["login", "logout"] {
        let out = fx
            .cmd()
            .env("TWG_TOKEN", "SECRET")
            .args(["provider", verb, "twg"])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("SECRET"));
    }
    assert_eq!(status()["status"], "authenticated");
    assert_eq!(
        fx.run(&["provider", "logout", "twg"], None)["status"],
        "logged_out"
    );
    assert_eq!(status()["status"], "unauthenticated");
}

#[test]
fn twg_site_status_marks_only_a_profile_verified_by_whoami() {
    let fx = Fixture::new("twg", TWG);
    fs::write(
        fx.0.path().join("identity"),
        r#"{"command":"user.get","data":{"email":"sam@example.com","accountId":"test:2"}}"#,
    )
    .unwrap();
    let status = |site: &str, token: Option<&str>| {
        let mut cmd = fx.cmd();
        cmd.env_remove("TWG_PROFILE")
            .env("TWG_SITE", site)
            .args(["--json", "provider", "status", "twg"]);
        if let Some(token) = token {
            cmd.env("TWG_TOKEN", token);
        }
        let output = cmd.output().unwrap();
        assert!(output.status.success());
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let personal = status("HOME.atlassian.net", None);
    assert_eq!(personal["account"]["profile"], "personal");
    assert_eq!(personal["accounts"][0]["active"], false);
    assert_eq!(personal["accounts"][1]["active"], true);

    let default = status("", None);
    assert_eq!(default["accounts"][0]["active"], true);
    let site_mismatch = status("example.atlassian.net", None);
    let environment = status("home.atlassian.net", Some("fixture-env"));
    assert_eq!(
        environment["account"]["credential_type"],
        "environment_token"
    );
    for report in [site_mismatch, environment] {
        assert!(report["account"]["profile"].is_null(), "{report}");
        assert!(
            report["accounts"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["active"] == false),
            "{report}"
        );
    }

    let personal =
        serde_json::json!({"name":"personal","site":"home.atlassian.net","accountId":"test:2"});
    let alternate =
        serde_json::json!({"name":"alternate","site":"home.atlassian.net","accountId":"test:2"});
    let profiles = fx.0.path().join("profiles");
    fs::write(&profiles, serde_json::json!([personal]).to_string()).unwrap();
    let by_id = status("home.atlassian.net", None);
    assert_eq!(by_id["account"]["profile"], "personal");
    assert_eq!(by_id["accounts"][0]["active"], true);
    fs::write(
        &profiles,
        serde_json::json!([personal, alternate]).to_string(),
    )
    .unwrap();
    let ambiguous = status("home.atlassian.net", None);
    assert!(ambiguous["account"]["profile"].is_null());
    assert_eq!(ambiguous["accounts"][0]["active"], false);
    assert_eq!(ambiguous["accounts"][1]["active"], false);
    fx.cleanup();
}

#[test]
fn twg_rejects_wrong_links_and_sanitizes_native_failures() {
    let fx = Fixture::new("twg", TWG);
    for (outcome, detail, reason) in [
        ("deny", "denied", "access_denied"),
        ("expire", "expired", "code_expired"),
        ("unverified", "verified", "verification_failed"),
        ("site", "TWG_SITE", "configuration"),
    ] {
        let id = fx.login("twg", "10");
        fs::write(fx.0.path().join("answer"), outcome).unwrap();
        let result = fx.run(&["session", "wait", &id], None);
        assert_eq!(result["error"]["reason"], reason, "{result}");
        assert_eq!(result["error"]["retryable"], false);
        assert!(
            result["error"]["message"]
                .as_str()
                .unwrap()
                .contains(detail),
            "{result}"
        );
        fx.cleanup();
        fs::remove_file(fx.0.path().join("answer")).unwrap();
    }
    for url in [
        "https://auth.atlassian.com.evil.invalid/oauth/activate",
        "https://auth.atlassian.com/oauth/activate?user_code=ABCD-4567",
        "https://auth.atlassian.com/oauth/activate?user_code=AB12-CD34&token=SECRET",
    ] {
        fs::write(fx.0.path().join("url"), url).unwrap();
        assert_eq!(
            fx.run(&["provider", "login", "twg"], None)["error"]["code"],
            "provider_failed"
        );
        fx.cleanup();
    }
    fs::write(fx.0.path().join("offline"), "").unwrap();
    let status = || fx.run(&["provider", "status", "twg"], None);
    assert_eq!(status()["error"]["code"], "provider_failed");
    fs::write(
        fx.0.path().join("identity"),
        r#"{"command":"user.get","data":{"accountId":"test:123","name":"SECRET"}}"#,
    )
    .unwrap();
    let id_only = status();
    assert_eq!(id_only["account"]["login"], "test:123");
    assert_eq!(
        id_only["account"]["identity"],
        serde_json::json!({"kind":"account_id","value":"test:123"})
    );
    fs::remove_file(fx.0.path().join("twg")).unwrap();
    assert_eq!(status()["error"]["code"], "provider_not_found");
}

const TOOLS: &str = include_str!("fixtures/tools");
const NEW_TOOLS: [&str; 10] = [
    "gws",
    "gcloud",
    "docker",
    "npm",
    "vercel",
    "amp",
    "fly",
    "aws",
    "airlift",
    "android-fleet",
];

#[test]
fn native_web_logins_verify_the_target_cli_and_keep_codes_private() {
    for tool in NEW_TOOLS {
        let fx = Fixture::new(tool, TOOLS);
        let status = || fx.run(&["provider", "status", tool], None);
        assert_eq!(status()["status"], "unauthenticated", "{tool}");
        let id = fx.login(tool, "15");
        let snapshot = fx.run(&["session", "status", &id], None);
        let device = matches!(
            tool,
            "docker" | "vercel" | "amp" | "airlift" | "android-fleet"
        );
        assert_eq!(snapshot["method"], if device { "device" } else { "oauth" });
        assert_eq!(
            snapshot["user_code"].as_str(),
            device.then_some("ABCD-EFGH")
        );
        let meta = fs::read_to_string(fx.0.path().join(format!("rt/{id}.meta.json"))).unwrap();
        assert!(!meta.contains("ABCD-EFGH") && !meta.contains("https://"));
        let submit =
            |value: &str| fx.run(&["session", "submit", &id, "--input-stdin"], Some(value));
        assert_eq!(submit("SECRET\nsecond")["error"]["code"], "invalid_input");
        let result = if tool == "aws" {
            assert_eq!(snapshot["expected_input"]["required"], true);
            // AWS remote authorization codes can exceed 2 KiB and 4 KiB PTY canonical limits
            // and may include punctuation outside base64url.
            let long_code = format!("arn:aws:code#{}%end", "A".repeat(5000));
            fs::write(fx.0.path().join("expected-code"), &long_code).unwrap();
            submit(&long_code)
        } else if matches!(tool, "gcloud" | "fly") {
            assert_eq!(snapshot["expected_input"]["required"], true);
            submit("4/alpha-test")
        } else {
            fs::write(fx.0.path().join(format!("approved-{tool}")), "").unwrap();
            fx.run(&["session", "wait", &id], None)
        };
        assert_eq!(result["status"], "authenticated", "{tool} {result}");
        assert_eq!(result["account"], status()["account"]);
        fx.cleanup();
    }
}

#[test]
fn an_expired_fly_session_is_signed_out() {
    let fx = Fixture::new("fly", TOOLS);
    fs::write(fx.0.path().join("no-login-date"), "").unwrap();
    let result = fx.run(&["provider", "status", "fly"], None);
    assert_eq!(result["status"], "unauthenticated", "{result}");
}

#[test]
fn workspace_replays_only_this_sessions_callback() {
    use std::{io::Read, net::TcpListener};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let fx = Fixture::new("gws", TOOLS);
    fs::write(fx.0.path().join("port"), format!("{port}\n")).unwrap();
    let id = fx.login("gws", "15");
    let submit = |value: &str| fx.run(&["session", "submit", &id, "--input-stdin"], Some(value));
    for bad in [
        "http://attacker.invalid/".into(),
        format!("http://localhost:{port}/?code=SECRET&state=bad"),
        format!("http://localhost:{port}/?code=SECRET&code=again&state=TEST"),
    ] {
        assert_eq!(submit(&bad)["error"]["code"], "invalid_input")
    }
    let done = fx.0.path().join("approved-gws");
    let handler = std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        for _ in 0..200 {
            if let Ok((mut conn, _)) = listener.accept() {
                conn.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut req = String::new();
                std::io::BufRead::read_line(
                    &mut std::io::BufReader::new(Read::by_ref(&mut conn).take(4096)),
                    &mut req,
                )
                .unwrap();
                assert!(req.starts_with("GET /?code=SECRET&state=TEST "));
                conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                    .unwrap();
                fs::write(done, "").unwrap();
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("no callback");
    });
    assert_eq!(
        submit(&format!("http://localhost:{port}/?code=SECRET&state=TEST"))["status"],
        "authenticated"
    );
    handler.join().unwrap();
    fx.cleanup();
}

#[test]
fn cli_failures_never_expose_native_diagnostics_or_untrusted_urls() {
    for tool in NEW_TOOLS {
        let fx = Fixture::new(tool, TOOLS);
        fs::write(fx.0.path().join("bad"), "").unwrap();
        let resp = fx.run(&["provider", "login", tool], None);
        assert_eq!(
            resp["error"]["reason"], "authorization_failed",
            "{tool} {resp}"
        );
        assert!(!resp.to_string().contains("example.org"));
        fs::write(fx.0.path().join("error"), "").unwrap();
        assert_eq!(
            fx.run(&["provider", "status", tool], None)["error"]["reason"],
            "command_failed"
        );
        fx.cleanup();
    }
    let fx = Fixture::new("amp", TOOLS);
    fx.controls("amp");
    let id = fx.login("amp", "10");
    fs::write(fx.0.path().join("deny"), "").unwrap();
    assert_eq!(
        fx.run(&["session", "wait", &id], None)["error"]["reason"],
        "access_denied"
    );
    fx.cleanup();
}

#[test]
fn docker_uses_only_helper_list_and_rejects_unsafe_helper_names() {
    let fx = Fixture::new("docker", TOOLS);
    let bin = fx.0.path().join("docker-credential-mock");
    write_executable(
        &bin,
        r#"#!/bin/sh
[ "$*" = list ] && [ "$NO_BROWSER" = 1 ] || exit 8
echo '{"https://index.docker.io/v1/":"dana","other":"SECRET"}'
"#,
    );
    let dir = fx.0.path().join(".docker");
    fs::create_dir(&dir).unwrap();
    let status = || fx.run(&["provider", "status", "docker"], None);
    fs::write(dir.join("config.json"), r#"{"credsStore":"mock"}"#).unwrap();
    assert_eq!(status()["account"]["login"], "dana");
    fs::write(dir.join("config.json"), r#"{"credsStore":"../mock"}"#).unwrap();
    assert_eq!(status()["error"]["reason"], "configuration");
}

#[test]
fn explicit_grants_and_environment_overrides_are_handled_before_login() {
    let fx = Fixture::new("gws", TOOLS);
    let login = |scopes: &str| {
        let out = fx
            .cmd()
            .env("AGENT_AUTH_GWS_SCOPES", scopes)
            .args(["--json", "provider", "login", "gws", "--ttl", "10"])
            .output()
            .unwrap();
        serde_json::from_slice::<Value>(if out.status.success() {
            &out.stdout
        } else {
            &out.stderr
        })
        .unwrap()
    };
    for scopes in [
        "",
        "https://example.org/auth/drive",
        "https://www.googleapis.com/auth/drive, invalid",
    ] {
        assert_eq!(login(scopes)["error"]["reason"], "configuration");
    }
    let snap = login("https://www.googleapis.com/auth/drive.file");
    assert_eq!(snap["status"], "awaiting_input", "{snap}");
    fx.run(
        &["session", "cancel", snap["session_id"].as_str().unwrap()],
        None,
    );
    fx.cleanup();
    for (tool, key) in [
        ("amp", "AMP_API_KEY"),
        ("gws", "GOOGLE_WORKSPACE_CLI_TOKEN"),
        ("gcloud", "CLOUDSDK_AUTH_ACCESS_TOKEN"),
    ] {
        let fx = Fixture::new(tool, TOOLS);
        for action in ["login", "status"] {
            let out = fx
                .cmd()
                .env(key, "SECRET")
                .args(["--json", "provider", action, tool])
                .output()
                .unwrap();
            assert!(!out.status.success());
            assert!(!String::from_utf8_lossy(&out.stderr).contains("SECRET"));
            let response: Value = serde_json::from_slice(&out.stderr).unwrap();
            assert_eq!(
                response["error"]["reason"], "credential_conflict",
                "{response}"
            );
        }
    }
}

#[test]
fn amp_uses_native_user_ids_and_resolves_only_unambiguous_email_aliases() {
    let fx = Fixture::new(
        "amp",
        r#"#!/bin/sh
case "$*" in
    "account list --json") /bin/cat "$HOME/accounts" ;;
    "account switch user-2")
        printf 'switched' > "$HOME/switched"
        printf '{"accounts":[{"userID":"user-2","email":"dana@example.com","active":true}]}' > "$HOME/accounts" ;;
    *) exit 2 ;;
esac
"#,
    );
    let list = fx.0.path().join("accounts");
    fs::write(
        &list,
        r#"{"accounts":[{"userID":"credential:123","email":null,"active":true},{"userID":"user-2","email":"dana@example.com","active":false}]}"#,
    )
    .unwrap();
    let report = fx.run(&["provider", "status", "amp"], None);
    assert_eq!(report["account"]["login"], "credential:123");
    assert_eq!(report["accounts"][1]["id"], "user-2");
    let switched = fx.0.path().join("switched");
    let report = fx.run(&["provider", "switch", "amp", "DANA@example.com"], None);
    assert_eq!(report["status"], "authenticated", "{report}");
    assert_eq!(report["account"]["email"], "dana@example.com");
    assert!(switched.exists());

    fs::remove_file(&switched).unwrap();
    fs::write(
        list,
        r#"{"accounts":[{"userID":"user-3","email":"dana@example.com","active":true},{"userID":"user-2","email":"dana@example.com","active":false}]}"#,
    )
    .unwrap();
    let report = fx.run(&["provider", "switch", "amp", "dana@example.com"], None);
    assert_eq!(report["error"]["code"], "invalid_input");
    assert!(!switched.exists());
}

#[test]
fn ambiguous_accounts_and_unverified_sign_ins_do_not_report_success() {
    for (tool, output, reason) in [
        (
            "gcloud",
            r#"[{"status":"ACTIVE","account":"bad value"}]"#,
            "invalid_response",
        ),
        ("gcloud", "SECRET", "invalid_response"),
        ("gws", r#"{"auth_method":"oauth2"}"#, "verification_failed"),
        ("amp", r#"{"accounts":{}}"#, "invalid_response"),
        ("npm", "two names", "invalid_response"),
        (
            "aws",
            r#"{"Arn":"arn:aws:iam::123:root"}"#,
            "invalid_response",
        ),
    ] {
        let fx = Fixture::new(tool, &format!("#!/bin/sh\necho '{output}'\n"));
        assert_eq!(
            fx.run(&["provider", "status", tool], None)["error"]["reason"],
            reason
        );
    }
    let fx = Fixture::new(
        "amp",
        r#"#!/bin/sh
echo '{"accounts":[{"email":"dana@example.com"}]}'
"#,
    );
    assert_eq!(
        fx.run(&["provider", "status", "amp"], None)["account"]["email"],
        "dana@example.com"
    );
    let fx = Fixture::new(
        "npm",
        r#"#!/bin/sh
case "$1" in
  login) echo 'https://www.npmjs.com/login/cli/example-id' ;;
  whoami) echo ENEEDAUTH >&2; exit 1 ;;
esac
"#,
    );
    let id = fx.login("npm", "10");
    assert_eq!(
        fx.run(&["session", "wait", &id], None)["error"]["reason"],
        "verification_failed"
    );
    fx.cleanup();
}

#[test]
fn npm_rejects_masked_codes_and_unrelated_destinations() {
    for next in [
        "/login/cli/***",
        "https://example.org/",
        "/login/cli/test&next=/evil",
    ] {
        let fx = Fixture::new(
            "npm",
            &format!("#!/bin/sh\necho 'https://www.npmjs.com/login?next={next}'\n"),
        );
        assert_eq!(
            fx.run(&["provider", "login", "npm"], None)["error"]["reason"],
            "authorization_failed"
        );
        fx.cleanup();
    }
}

#[test]
fn aws_stale_login_session_is_detected_and_logout_works() {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use sha2::{Digest, Sha256};

    let fx = Fixture::new("aws", include_str!("fixtures/tools"));
    let home = fx.0.path();
    fs::write(home.join("approved-aws"), "").unwrap();

    let arn = "arn:aws:sts::123456789012:assumed-role/Admin/dana@example.com";
    let digest = Sha256::digest(arn.as_bytes());
    let mut filename = String::new();
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut filename, "{b:02x}");
    }
    filename.push_str(".json");

    let write_cache = |dir: &std::path::Path, name: &str, iat: i64| {
        let hdr = URL_SAFE_NO_PAD.encode(r#"{"alg":"ES256","typ":"JWT"}"#);
        let body = URL_SAFE_NO_PAD.encode(
            serde_json::json!({
                "iat": iat,
                "exp": iat + 900,
                "sub": arn,
            })
            .to_string(),
        );
        fs::create_dir_all(dir).unwrap();
        fs::write(
            dir.join(name),
            serde_json::json!({
                "accessToken": {
                    "accessKeyId": "ASIAEXAMPLE",
                    "secretAccessKey": "SECRET",
                    "sessionToken": "TOKEN",
                    "expiresAt": "2099-01-01T00:00:00Z"
                },
                "idToken": format!("{hdr}.{body}.sig"),
                "refreshToken": "REFRESH"
            })
            .to_string(),
        )
        .unwrap();
    };

    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let cache_dir = home.join(".aws/login/cache");
    fs::create_dir_all(home.join(".aws")).unwrap();
    fs::write(
        home.join(".aws/config"),
        format!("[default]\nlogin_session = {arn}\n"),
    )
    .unwrap();

    // Fresh (<12h) login session reports authenticated
    write_cache(&cache_dir, &filename, now - 3600);
    let fresh = fx.run(&["provider", "status", "aws"], None);
    assert_eq!(fresh["status"], "authenticated", "{fresh}");
    assert_eq!(fresh["account"]["email"], "dana@example.com");

    // Stale (>12h) login session reports unauthenticated with session_expired even while STS succeeds
    write_cache(&cache_dir, &filename, now - 13 * 3600);
    let stale = fx.run(&["provider", "status", "aws"], None);
    assert_eq!(stale["status"], "unauthenticated", "{stale}");
    assert!(stale["account"].is_null());
    assert_eq!(stale["error"]["code"], "session_expired");
    assert_eq!(stale["error"]["reason"], "session_expired");
    assert!(
        stale["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("12-hour limit")
    );

    // Environment credential override bypasses the login cache check
    let env_out = fx
        .cmd()
        .env("AWS_ACCESS_KEY_ID", "AKIAOVERRIDE")
        .args(["--json", "provider", "status", "aws"])
        .output()
        .unwrap();
    assert!(env_out.status.success());
    let env_ok: Value = serde_json::from_slice(&env_out.stdout).unwrap();
    assert_eq!(env_ok["status"], "authenticated", "{env_ok}");

    // Fallback scan by idToken.sub works even without ~/.aws/config login_session
    fs::remove_file(home.join(".aws/config")).unwrap();
    fs::remove_file(cache_dir.join(&filename)).unwrap();
    write_cache(&cache_dir, "custom.json", now - 14 * 3600);
    let stale_fallback = fx.run(&["provider", "status", "aws"], None);
    assert_eq!(
        stale_fallback["status"], "unauthenticated",
        "{stale_fallback}"
    );
    assert_eq!(stale_fallback["error"]["code"], "session_expired");

    // Logout refuses when env overrides are set, otherwise runs `aws logout`
    let conflict_out = fx
        .cmd()
        .env("AWS_ACCESS_KEY_ID", "AKIAOVERRIDE")
        .args(["--json", "provider", "logout", "aws"])
        .output()
        .unwrap();
    assert!(!conflict_out.status.success());
    let logout_conflict: Value = serde_json::from_slice(&conflict_out.stderr).unwrap();
    assert_eq!(logout_conflict["error"]["reason"], "credential_conflict");

    let logged_out = fx.run(&["provider", "logout", "aws"], None);
    assert_eq!(logged_out["status"], "logged_out", "{logged_out}");
    let after = fx.run(&["provider", "status", "aws"], None);
    assert_eq!(after["status"], "unauthenticated", "{after}");
    assert!(after["error"].is_null());
}

#[test]
fn aws_login_replaces_a_fleet_lease_but_keeps_configured_keys() {
    use sha2::{Digest, Sha256};

    let fx = Fixture::new("aws", include_str!("fixtures/tools"));
    let home = fx.0.path();
    let credentials = home.join(".aws/credentials");
    let marker = home.join(".config/agent-auth/leases/aws.json");
    fs::create_dir_all(credentials.parent().unwrap()).unwrap();
    fs::create_dir_all(marker.parent().unwrap()).unwrap();
    let keys = "[prod]\naws_access_key_id = PRODKEY\n\n[default]\naws_access_key_id = ASIALEASED\n";
    fs::write(&credentials, keys).unwrap();

    // Without a lease record the keys belong to the user, so sign-in fails and leaves them.
    let refused = fx.run(&["provider", "login", "aws"], None);
    assert_eq!(
        refused["error"]["reason"], "authorization_failed",
        "{refused}"
    );
    assert_eq!(fs::read_to_string(&credentials).unwrap(), keys);

    // The same keys delivered by an expired lease no longer block sign-in.
    let digest: [u8; 32] = Sha256::digest(keys.as_bytes()).into();
    fs::write(
        &marker,
        serde_json::json!({"group": "fleet", "digest": digest, "session_expires_at": 1})
            .to_string(),
    )
    .unwrap();
    let id = fx.login("aws", "20");
    assert!(!marker.exists());
    let kept = fs::read_to_string(&credentials).unwrap();
    assert!(kept.contains("PRODKEY") && !kept.contains("ASIALEASED"));
    let done = fx.run(
        &["session", "submit", &id, "--input-stdin"],
        Some("4/alpha-test"),
    );
    assert_eq!(done["status"], "authenticated", "{done}");
    fx.cleanup();
}

#[test]
fn aws_logout_of_a_named_profile_keeps_the_default_lease() {
    use sha2::{Digest, Sha256};

    let fx = Fixture::new("aws", include_str!("fixtures/tools"));
    let home = fx.0.path();
    let config = home.join(".aws/config");
    let credentials = home.join(".aws/credentials");
    let marker = home.join(".config/agent-auth/leases/aws.json");
    fs::create_dir_all(credentials.parent().unwrap()).unwrap();
    fs::create_dir_all(marker.parent().unwrap()).unwrap();
    fs::write(&config, "[default]\n[profile work]\n").unwrap();
    let keys = "[default]\naws_access_key_id = ASIALEASED\n\n[work]\naws_access_key_id = WORKKEY\n";
    fs::write(&credentials, keys).unwrap();
    let digest: [u8; 32] = Sha256::digest(keys.as_bytes()).into();
    let marker_body =
        serde_json::json!({"group": "fleet", "digest": digest, "session_expires_at": 1})
            .to_string();
    fs::write(&marker, &marker_body).unwrap();
    fs::write(home.join("approved-aws"), "").unwrap();
    fs::write(home.join("mutate-aws-credentials"), "").unwrap();

    let out = fx.run(&["provider", "logout", "aws", "--account", "work"], None);
    assert_eq!(out["status"], "logged_out", "{out}");
    assert_eq!(
        fs::read_to_string(&credentials).unwrap(),
        "[default]\naws_access_key_id = ASIALEASED\n"
    );
    assert!(agent_auth_cli::dashboard::sync::is_lease_managed(
        "aws",
        Some(home)
    ));
    assert!(!home.join("approved-aws").exists());
}

#[test]
fn aws_logout_requires_an_exact_name_when_profile_case_is_ambiguous() {
    let fx = Fixture::new(
        "aws",
        r#"#!/bin/sh
[ "$*" = logout ] || exit 1
printf '%s\n' "$AWS_DEFAULT_PROFILE" > "$HOME/logged-out-profile"
"#,
    );
    let home = fx.0.path();
    let credentials = home.join(".aws/credentials");
    fs::create_dir_all(credentials.parent().unwrap()).unwrap();
    let keys = "[Work]\naws_access_key_id = UPPER\n\n[work]\naws_access_key_id = LOWER\n";
    fs::write(&credentials, keys).unwrap();

    let ambiguous = fx.run(&["provider", "logout", "aws", "--account", "WORK"], None);
    assert_eq!(ambiguous["error"]["code"], "invalid_input", "{ambiguous}");
    assert_eq!(fs::read_to_string(&credentials).unwrap(), keys);
    assert!(!home.join("logged-out-profile").exists());

    let exact = fx.run(&["provider", "logout", "aws", "--account", "work"], None);
    assert_eq!(exact["status"], "logged_out", "{exact}");
    assert_eq!(
        fs::read_to_string(home.join("logged-out-profile")).unwrap(),
        "work\n"
    );
}

#[test]
fn aws_login_of_a_named_profile_keeps_the_default_lease() {
    use sha2::{Digest, Sha256};

    let fx = Fixture::new("aws", TOOLS);
    let home = fx.0.path();
    let credentials = home.join(".aws/credentials");
    let marker = home.join(".config/agent-auth/leases/aws.json");
    fs::create_dir_all(credentials.parent().unwrap()).unwrap();
    fs::create_dir_all(marker.parent().unwrap()).unwrap();
    fs::write(home.join(".aws/config"), "[profile work]\n").unwrap();
    let keys = "[default]\naws_access_key_id = ASIALEASED\n";
    fs::write(&credentials, keys).unwrap();
    let digest: [u8; 32] = Sha256::digest(keys.as_bytes()).into();
    let marker_body =
        serde_json::json!({"group": "fleet", "digest": digest, "session_expires_at": 1})
            .to_string();
    fs::write(&marker, &marker_body).unwrap();

    let snap = fx.run(&["provider", "login", "aws", "--account", "work"], None);
    assert_eq!(snap["status"], "awaiting_input", "{snap}");
    let id = snap["session_id"].as_str().unwrap();
    let done = fx.run(
        &["session", "submit", id, "--input-stdin"],
        Some("4/alpha-test"),
    );
    assert_eq!(done["status"], "authenticated", "{done}");
    assert_eq!(done["account"]["profile"], "work");
    assert_eq!(fs::read_to_string(&credentials).unwrap(), keys);
    assert!(agent_auth_cli::dashboard::sync::is_lease_managed(
        "aws",
        Some(home)
    ));
    fx.cleanup();
}

#[test]
fn android_fleet_reports_the_approved_name_and_signs_out_locally() {
    let fx = Fixture::new("android-fleet", TOOLS);
    let home = fx.0.path();

    fs::write(home.join("android-fleet-invalid"), "").unwrap();
    assert_eq!(
        fx.run(&["provider", "status", "android-fleet"], None)["error"]["reason"],
        "invalid_response"
    );
    fs::remove_file(home.join("android-fleet-invalid")).unwrap();

    fs::write(home.join("approved-android-fleet"), "").unwrap();
    let status = fx.run(&["provider", "status", "android-fleet"], None);
    assert_eq!(status["status"], "authenticated", "{status}");
    assert_eq!(status["account"]["profile"], "desk");
    assert_eq!(status["account"]["host"], "fleet.example.com");

    let rejected = fx.run(
        &["provider", "logout", "android-fleet", "--account", "work"],
        None,
    );
    assert_eq!(rejected["error"]["code"], "invalid_input", "{rejected}");
    assert!(home.join("approved-android-fleet").exists());

    let conflict = fx
        .cmd()
        .env("ANDROID_FLEET_TOKEN", "fleet_env_override")
        .args(["--json", "provider", "logout", "android-fleet"])
        .output()
        .unwrap();
    assert!(!conflict.status.success());
    let conflict: Value = serde_json::from_slice(&conflict.stderr).unwrap();
    assert_eq!(conflict["error"]["reason"], "credential_conflict");

    let logged_out = fx.run(&["provider", "logout", "android-fleet"], None);
    assert_eq!(logged_out["status"], "logged_out", "{logged_out}");
    let after = fx.run(&["provider", "status", "android-fleet"], None);
    assert_eq!(after["status"], "unauthenticated", "{after}");
    fx.cleanup();
}

#[test]
fn airlift_status_logout_and_challenge_validation_work() {
    let fx = Fixture::new("airlift", TOOLS);
    let home = fx.0.path();

    // Invalid whoami output is reported as invalid_response
    fs::write(home.join("airlift-invalid"), "").unwrap();
    assert_eq!(
        fx.run(&["provider", "status", "airlift"], None)["error"]["reason"],
        "invalid_response"
    );
    fs::remove_file(home.join("airlift-invalid")).unwrap();

    // Mismatched user_code between stdout line and verification_uri_complete is rejected
    fs::write(home.join("airlift-mismatch"), "").unwrap();
    assert_eq!(
        fx.run(&["provider", "login", "airlift"], None)["error"]["reason"],
        "authorization_failed"
    );
    fs::remove_file(home.join("airlift-mismatch")).unwrap();

    // Authenticated status parses email, profile, org (workspace), and api_url (host)
    fs::write(home.join("approved-airlift"), "").unwrap();
    let status = fx.run(&["provider", "status", "airlift"], None);
    assert_eq!(status["status"], "authenticated", "{status}");
    assert_eq!(status["account"]["email"], "dana@example.com");
    assert_eq!(status["account"]["profile"], "default");
    assert_eq!(status["account"]["workspace"], "acme");
    assert_eq!(status["account"]["host"], "airlift.example.com");

    // AIRLIFT_TOKEN env override reports environment_token on status and blocks login/logout
    let env_status = fx
        .cmd()
        .env("AIRLIFT_TOKEN", "airlift_env_override")
        .args(["--json", "provider", "status", "airlift"])
        .output()
        .unwrap();
    assert!(env_status.status.success());
    let env_ok: Value = serde_json::from_slice(&env_status.stdout).unwrap();
    assert_eq!(env_ok["status"], "authenticated", "{env_ok}");
    assert_eq!(env_ok["account"]["credential_type"], "environment_token");

    for action in ["login", "logout"] {
        let conflict_out = fx
            .cmd()
            .env("AIRLIFT_TOKEN", "airlift_env_override")
            .args(["--json", "provider", action, "airlift"])
            .output()
            .unwrap();
        assert!(!conflict_out.status.success());
        assert!(!String::from_utf8_lossy(&conflict_out.stderr).contains("airlift_env_override"));
        let conflict: Value = serde_json::from_slice(&conflict_out.stderr).unwrap();
        assert_eq!(conflict["error"]["reason"], "credential_conflict");
    }

    // Local logout succeeds and clears authenticated status
    let logged_out = fx.run(&["provider", "logout", "airlift"], None);
    assert_eq!(logged_out["status"], "logged_out", "{logged_out}");
    let after = fx.run(&["provider", "status", "airlift"], None);
    assert_eq!(after["status"], "unauthenticated", "{after}");
    fx.cleanup();
}

#[test]
fn multi_account_providers_list_target_and_switch_native_accounts() {
    // GitHub CLI: one host, several stored logins, native switch and account-scoped login.
    let gh = Fixture::new("gh", GH);
    fs::write(gh.0.path().join("status"), ACCOUNTS).unwrap();
    let report = gh.run(&["provider", "status", "gh"], None);
    assert_eq!(report["accounts"].as_array().unwrap().len(), 2, "{report}");
    assert_eq!(report["accounts"][0]["id"], "other");
    assert_eq!(report["accounts"][0]["active"], false);
    assert_eq!(report["accounts"][1]["id"], "octo");
    assert_eq!(report["accounts"][1]["active"], true);
    let listed = gh.run(&["provider", "status"], None);
    let github = listed["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["provider"] == "gh")
        .unwrap();
    assert_eq!(github["accounts"], report["accounts"]);
    let human = gh.cmd().args(["provider", "status"]).output().unwrap();
    assert!(human.status.success(), "{human:?}");
    let human = String::from_utf8(human.stdout).unwrap();
    assert!(human.contains("Saved:"), "{human}");
    assert!(human.contains("  * octo"), "{human}");
    assert!(human.contains("    other"), "{human}");
    let compact = gh.compact(&["provider", "status"]);
    let line = compact
        .lines()
        .find(|line| line.starts_with("provider:gh "))
        .unwrap();
    let (summary, accounts) = line.split_once(" accounts:").unwrap();
    assert!(summary.contains(" login:octo"), "{line}");
    assert_eq!(
        serde_json::from_str::<Value>(accounts).unwrap(),
        serde_json::json!([{"id": "other", "active": false}, {"id": "octo", "active": true}])
    );
    let switched = gh.run(&["provider", "switch", "gh", "other"], None);
    assert_eq!(switched["account"]["login"], "other", "{switched}");
    assert_eq!(
        gh.run(&["provider", "status", "gh", "--account", "octo"], None)["account"]["login"],
        "octo"
    );
    assert_eq!(
        gh.run(&["provider", "switch", "gh", "missing"], None)["error"]["code"],
        "invalid_input"
    );
    let snap = gh.run(
        &[
            "provider",
            "login",
            "gh",
            "--account",
            "octo",
            "--ttl",
            "10",
        ],
        None,
    );
    assert_eq!(snap["status"], "awaiting_input", "{snap}");
    assert_eq!(snap["target_account"], "octo");
    gh.run(
        &["session", "cancel", snap["session_id"].as_str().unwrap()],
        None,
    );
    assert_eq!(
        gh.run(&["provider", "status", "gh"], None)["account"]["login"],
        "other",
        "cancelling a targeted login must restore the previous active account"
    );
    gh.cleanup();

    // Google Cloud: listing, switching and re-authenticating a named existing account.
    let cloud = Fixture::new("gcloud", include_str!("fixtures/tools"));
    fs::write(cloud.0.path().join("approved-gcloud"), "").unwrap();
    fs::write(cloud.0.path().join("gcloud-other"), "").unwrap();
    let report = cloud.run(&["provider", "status", "gcloud"], None);
    assert_eq!(report["accounts"][0]["id"], "dana@example.com", "{report}");
    assert_eq!(report["accounts"][1]["id"], "sam@example.com");
    let switched = cloud.run(&["provider", "switch", "gcloud", "sam@example.com"], None);
    assert_eq!(
        switched["account"]["email"], "sam@example.com",
        "{switched}"
    );
    let snap = cloud.run(
        &[
            "provider",
            "login",
            "gcloud",
            "--account",
            "dana@example.com",
            "--ttl",
            "10",
        ],
        None,
    );
    assert_eq!(snap["status"], "awaiting_input", "{snap}");
    assert_eq!(snap["target_account"], "dana@example.com");
    assert!(!cloud.0.path().join("gcloud-cached-selection").exists());
    cloud.run(
        &["session", "cancel", snap["session_id"].as_str().unwrap()],
        None,
    );
    cloud.cleanup();

    // Amp: saved accounts with native switching; account login is browser-driven.
    let amp = Fixture::new("amp", include_str!("fixtures/tools"));
    fs::write(amp.0.path().join("approved-amp"), "").unwrap();
    let report = amp.run(&["provider", "status", "amp"], None);
    assert_eq!(report["accounts"].as_array().unwrap().len(), 2, "{report}");
    assert_eq!(report["accounts"][1]["id"], "dana@example.com");
    assert!(report["accounts"][1]["active"] == true);
    amp.run(&["provider", "switch", "amp", "wrong@example.com"], None);
    assert_eq!(
        amp.run(&["provider", "switch", "amp", "missing"], None)["error"]["code"],
        "invalid_input"
    );
    assert_eq!(
        amp.run(
            &["provider", "login", "amp", "--account", "dana@example.com"],
            None
        )["error"]["code"],
        "invalid_input"
    );
    amp.cleanup();

    // TWG: profiles are listed and targeted; new profile names create native profiles.
    let twg = Fixture::new("twg", TWG);
    fs::write(
        twg.0.path().join("identity"),
        r#"{"command":"user.get","data":{"email":"dana@example.com","accountId":"test:1"}}"#,
    )
    .unwrap();
    let report = twg.run(&["provider", "status", "twg"], None);
    let ids: Vec<&str> = report["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["work", "personal"], "{report}");
    assert!(report["accounts"][0]["active"] == true);
    let selected = twg.run(
        &["provider", "status", "twg", "--account", "PERSONAL"],
        None,
    );
    assert_eq!(selected["account"]["profile"], "personal", "{selected}");
    assert_eq!(selected["accounts"][0]["active"], false, "{selected}");
    assert_eq!(selected["accounts"][1]["active"], true, "{selected}");
    let override_status = twg
        .cmd()
        .env("TWG_SITE", "home.atlassian.net")
        .env("TWG_PROFILE", "personal")
        .args(["--json", "provider", "status", "twg"])
        .output()
        .unwrap();
    assert!(override_status.status.success());
    let overridden: Value = serde_json::from_slice(&override_status.stdout).unwrap();
    assert_eq!(overridden["account"]["profile"], "personal");
    assert_eq!(overridden["accounts"][0]["active"], false);
    assert_eq!(overridden["accounts"][1]["active"], true);
    let conflict = twg
        .cmd()
        .env("TWG_TOKEN", "SECRET")
        .arg("--json")
        .args(["provider", "status", "twg", "--account", "personal"])
        .output()
        .unwrap();
    assert!(!conflict.status.success());
    assert!(!String::from_utf8_lossy(&conflict.stderr).contains("SECRET"));
    let conflict: Value = serde_json::from_slice(&conflict.stderr).unwrap();
    assert_eq!(conflict["error"]["reason"], "credential_conflict");
    assert_eq!(
        twg.run(
            &["provider", "logout", "twg", "--account", "PERSONAL"],
            None
        )["status"],
        "logged_out"
    );
    let snap = twg.run(
        &[
            "provider",
            "login",
            "twg",
            "--account",
            "newprof",
            "--ttl",
            "10",
        ],
        None,
    );
    assert_eq!(snap["status"], "awaiting_input", "{snap}");
    assert_eq!(snap["target_account"], "newprof");
    twg.run(
        &["session", "cancel", snap["session_id"].as_str().unwrap()],
        None,
    );
    twg.cleanup();

    // AWS: profiles in the native config are selectable for one operation.
    let aws = Fixture::new("aws", include_str!("fixtures/tools"));
    fs::write(aws.0.path().join("approved-aws"), "").unwrap();
    fs::create_dir_all(aws.0.path().join(".aws")).unwrap();
    fs::write(
        aws.0.path().join(".aws/config"),
        "[default]\nregion = us-east-1\n[profile work]\nregion = us-east-1\n[profile staging]\nregion = eu-west-1\n",
    )
    .unwrap();
    fs::write(
        aws.0.path().join(".aws/credentials"),
        "[default]\n[work]\n[credentials-only]\n",
    )
    .unwrap();
    let report = aws.run(&["provider", "status", "aws"], None);
    let ids: Vec<&str> = report["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec!["credentials-only", "default", "staging", "work"],
        "{report}"
    );
    assert!(report["accounts"][1]["active"] == true);
    let from_environment = |fixture: &Fixture, provider: &str, key: &str| {
        let out = fixture
            .cmd()
            .env(key, "fixture-override")
            .arg("--json")
            .args(["provider", "status", provider])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(report["account"]["credential_type"], "environment_token");
        assert!(report["account"]["profile"].is_null());
        let accounts = report["accounts"].as_array().unwrap();
        assert!(accounts.len() > 1);
        assert!(accounts.iter().all(|account| account["active"] == false));
    };
    from_environment(&aws, "aws", "AWS_ACCESS_KEY_ID");
    fs::remove_file(aws.0.path().join(".aws/config")).unwrap();
    let selected = aws.run(
        &["provider", "status", "aws", "--account", "credentials-only"],
        None,
    );
    assert_eq!(
        selected["account"]["profile"], "credentials-only",
        "{selected}"
    );
    assert_eq!(selected["accounts"].as_array().unwrap().len(), 3);
    assert!(selected["accounts"][0]["active"] == true);
    assert_eq!(
        aws.run(&["provider", "status", "aws", "--account", "missing"], None)["error"]["code"],
        "invalid_input"
    );
    aws.cleanup();

    // Airlift: TOML profiles are listed and selected through the native profile variable.
    let airlift = Fixture::new("airlift", include_str!("fixtures/tools"));
    fs::write(airlift.0.path().join("approved-airlift"), "").unwrap();
    fs::write(airlift.0.path().join("airlift-default-profile"), "work\n").unwrap();
    #[cfg(target_os = "macos")]
    let config_dir = airlift.0.path().join("Library/Application Support/airlift");
    #[cfg(not(target_os = "macos"))]
    let config_dir = airlift.0.path().join(".config/airlift");
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(
        config_dir.join("config.toml"),
        "default_profile = \"work\"\n[profiles.work]\napi_url = \"https://airlift.example.com\"\ntoken = \"tok\"\n[profiles.personal]\napi_url = \"https://personal.example.com\"\n",
    )
    .unwrap();
    let report = airlift.run(&["provider", "status", "airlift"], None);
    let ids: Vec<&str> = report["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["personal", "work"], "{report}");
    assert!(report["accounts"][1]["active"] == true);
    from_environment(&airlift, "airlift", "AIRLIFT_TOKEN");
    let personal = airlift.run(
        &["provider", "status", "airlift", "--account", "personal"],
        None,
    );
    assert_eq!(personal["account"]["profile"], "personal", "{personal}");
    let logged_out = airlift.run(
        &["provider", "logout", "airlift", "--account", "personal"],
        None,
    );
    assert_eq!(logged_out["status"], "logged_out", "{logged_out}");
    airlift.cleanup();
}

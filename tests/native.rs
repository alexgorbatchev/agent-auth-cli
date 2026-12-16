use serde_json::Value;
use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    process::{Command, Stdio},
    time::Duration,
};

struct Fixture(tempfile::TempDir);

impl Fixture {
    fn new(provider: &str, script: &str) -> Self {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let bin = dir.path().join(provider);
        fs::write(&bin, script).unwrap();
        fs::set_permissions(bin, fs::Permissions::from_mode(0o700)).unwrap();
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
    for tool in ["codex", "claude", "agy", "remarkable", "gh", "twg"] {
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
  "auth status --active --json hosts --no-refresh"|"auth status --active --json hosts --no-refresh --hostname git.example.com")
    if [ -f "$HOME/status" ]; then /bin/cat "$HOME/status"; else echo '{"hosts":{}}'; fi ;;
  "auth login --web --skip-ssh-key")
    if [ -f "$HOME/env" ]; then echo "The value of the GH_TOKEN environment variable is being used for authentication." >&2; exit 1; fi
    echo '! First copy your one-time code: ABCD-1234' >&2
    echo 'Open this URL to continue in your web browser: https://git.example.com/login/device' >&2
    while [ ! -f "$HOME/done" ]; do /bin/sleep 0.05; done
    [ ! -f "$HOME/rejected" ] || exit 1 ;;
  *) exit 1 ;;
esac
"#;
const ACCOUNTS: &str = r#"{"hosts":{"git.example.com":[
    {"active":false,"state":"success","login":"SECRET"},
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
fn github_respects_explicit_host_and_config_and_rejects_unexpected_links() {
    let fx = Fixture::new(
        "gh",
        r#"#!/bin/sh
[ "$GH_CONFIG_DIR" = "$HOME/custom" ] || exit 1
case "$*" in
  "auth status --active --json hosts --no-refresh --hostname git.example.com")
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

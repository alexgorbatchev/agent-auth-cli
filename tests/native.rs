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
        cmd.env_clear()
            .env("PATH", self.0.path())
            .env("HOME", self.0.path())
            .env("REMARKABLE_CONFIG", self.0.path().join("paired"))
            .args(["--json", "--runtime-dir"])
            .arg(self.0.path().join("rt"));
        cmd
    }
    fn run(&self, args: &[&str], input: Option<&str>) -> Value {
        let mut child = self
            .cmd()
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
    assert_eq!(submit(&id, "BADCODE1")["error"]["code"], "provider_failed");
    fx.cleanup();
    assert_eq!(status()["status"], "unauthenticated");
    fs::write(fx.0.path().join("offline"), "").unwrap();
    assert_eq!(status()["error"]["code"], "provider_failed");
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
    assert_eq!(status()["status"], "authenticated");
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
    let row = &all["providers"][3];
    assert_eq!(row["status"], "unavailable");
    assert_eq!(row["error"]["code"], "unsupported_operation");
    assert_eq!(row["buckets"], serde_json::json!([]));
    assert!(!fx.0.path().join("ran").exists());
}

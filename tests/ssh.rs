//! End-to-end SSH regression with a dedicated home, agent, dashboard and CLI token.
use std::{
    io::Write,
    process::{Command, Stdio},
};

fn isolated(program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.env_clear();
    if let Some(path) = std::env::var_os("LLVM_PROFILE_FILE") {
        cmd.env("LLVM_PROFILE_FILE", path);
    }
    cmd
}

#[test]
fn isolated_ssh_round_trip() {
    fixture(include_str!("fixtures/ssh.sh"));
}

#[test]
fn shared_key_is_grouped_and_retried_per_machine() {
    fixture(include_str!("fixtures/ssh-fleet.sh"));
}

fn fixture(script: &str) {
    let dir = tempfile::Builder::new()
        .prefix("aa-")
        .tempdir_in("/tmp")
        .unwrap();
    let output = isolated("bash")
        .arg("-eu")
        .arg("-c")
        .arg(script)
        .env("HOME", dir.path())
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("bin", env!("CARGO_BIN_EXE_agent-auth"))
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!String::from_utf8_lossy(&output.stderr).contains("fixture-passphrase"));
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("fixture-passphrase"));
}
#[test]
fn mcp_rejects_secrets_and_unconfigured_sockets() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = isolated(env!("CARGO_BIN_EXE_agent-auth"))
        .args(["mcp", "serve"])
        .env("HOME", dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for (name, arguments) in [
        ("ssh_list", serde_json::json!({})),
        (
            "remote_ssh_request",
            serde_json::json!({"passphrase":"fixture-passphrase"}),
        ),
    ] {
        writeln!(input,"{}",serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}})).unwrap();
    }
    drop(input);
    let text = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();
    assert_eq!(text.matches("\"isError\":true").count(), 2);
    assert!(!text.contains("fixture-passphrase"));
}

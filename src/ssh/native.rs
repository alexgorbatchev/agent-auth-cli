use super::{Agent, invalid};
use crate::{Result, sandbox::Sandbox};
use std::{
    env,
    io::{Read, Write},
    process::{Output, Stdio},
    time::Duration,
};
use tokio::{io::AsyncWriteExt, net::UnixListener, process::Command};
use zeroize::Zeroizing;

const SOCKET: &str = "AGENT_AUTH_ASKPASS_SOCKET";

// ssh-add starts this executable once per prompt. Never send a second response on retry.
pub fn askpass() -> Option<i32> {
    let socket = env::var_os(SOCKET)?;
    let reply = || -> std::io::Result<()> {
        let mut bytes = Zeroizing::new(Vec::new());
        std::os::unix::net::UnixStream::connect(socket)?
            .take(4097)
            .read_to_end(&mut bytes)?;
        std::io::stdout().write_all(&bytes)
    };
    Some(if reply().is_ok() { 0 } else { 1 })
}

impl Agent {
    pub(super) async fn run(
        &self,
        args: &[&str],
        input: &[u8],
        secret: Option<&[u8]>,
    ) -> Result<Output> {
        let dir = tempfile::Builder::new().prefix("aa-").tempdir_in("/tmp")?;
        crate::session::store::ensure_runtime_dir(dir.path())?;
        let sandbox = Sandbox::new_in(dir.path(), "ssh")?;
        let socket = dir.path().join("prompt");
        let listener = UnixListener::bind(&socket)?;
        let mut cmd = Command::new("ssh-add");
        // Only the sandbox, agent and askpass settings belong in the child.
        cmd.env_clear();
        #[cfg(debug_assertions)]
        if let Some(path) = env::var_os("LLVM_PROFILE_FILE") {
            cmd.env("LLVM_PROFILE_FILE", path);
        }
        sandbox.apply_to_command(&mut cmd);
        cmd.args(args)
            .env("SSH_AUTH_SOCK", &self.socket)
            .env("LC_ALL", "C")
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env("SSH_ASKPASS", env::current_exe()?)
            .env(SOCKET, &socket)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = cmd.spawn()?;
        let mut pipe = child.stdin.take().unwrap();
        let run = async {
            pipe.write_all(input).await?;
            drop(pipe);
            let wait = child.wait_with_output();
            tokio::pin!(wait);
            tokio::select! {
                output = &mut wait => output,
                accepted = listener.accept() => {
                    let (mut stream, _) = accepted?;
                    drop(listener);
                    stream.write_all(secret.unwrap_or_default()).await?;
                    stream.shutdown().await?;
                    wait.await
                }
            }
        };
        Ok(tokio::time::timeout(Duration::from_secs(15), run)
            .await
            .map_err(|_| invalid("ssh-add timed out"))??)
    }
}

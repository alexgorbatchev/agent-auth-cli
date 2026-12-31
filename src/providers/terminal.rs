//! Private terminal for native CLIs that require a TTY or split prompts across streams.
use crate::{
    error::{AuthError, FailureReason, Result},
    process,
};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::fd::{AsRawFd, FromRawFd},
    process::Stdio,
};
use tokio::{
    io::{AsyncWriteExt, Interest, unix::AsyncFd},
    process::{Child, ChildStdin, Command},
    sync::Mutex,
};

pub(super) struct Terminal {
    master: AsyncFd<File>,
    stdin: Option<Mutex<ChildStdin>>,
    provider: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StdinMode {
    Null,
    Pty,
    Pipe,
}

impl Terminal {
    pub(super) fn spawn(
        mut cmd: Command,
        provider: &'static str,
        stdin_mode: StdinMode,
    ) -> io::Result<(Self, Child)> {
        let (mut master, mut slave) = (-1, -1);
        // SAFETY: openpty fills both descriptors on success. Optional arguments are null.
        if unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: both fresh descriptors are now exclusively owned by these files.
        let (master, slave) = unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) };
        // Give line-oriented CLIs a usable width so prompts and URLs arrive on one line.
        // SAFETY: the slave is a live PTY descriptor and the size struct is fully initialized.
        let size = libc::winsize {
            ws_row: 40,
            ws_col: 120,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        if unsafe { libc::ioctl(slave.as_raw_fd(), libc::TIOCSWINSZ, &size) } < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fcntl operates on the live PTY master. Its descriptor must not
        // survive exec, and AsyncFd needs nonblocking I/O.
        unsafe {
            if libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) < 0
                || libc::fcntl(slave.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) < 0
                || libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) < 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        // SAFETY: AsyncFd owns this File exclusively until deregistration.
        let master = unsafe { AsyncFd::register(master) }?;
        cmd.stdin(match stdin_mode {
            StdinMode::Null => Stdio::null(),
            StdinMode::Pty => Stdio::from(slave.try_clone()?),
            StdinMode::Pipe => Stdio::piped(),
        })
        .stdout(slave.try_clone()?)
        .stderr(slave);
        process::configure_detached_session(&mut cmd);
        // SAFETY: after setsid the only operation before exec is the controlling
        // terminal ioctl on the child's stdout, already redirected to the slave.
        unsafe {
            cmd.pre_exec(|| {
                if libc::ioctl(1, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn()?;
        let stdin = (stdin_mode == StdinMode::Pipe)
            .then(|| child.stdin.take().map(Mutex::new))
            .flatten();
        let term = Self {
            master,
            stdin,
            provider,
        };
        Ok((term, child))
    }

    pub(super) async fn read(&self, text: &mut String) -> Result<bool> {
        let mut buf = [0; 2048];
        match self
            .master
            .async_io(Interest::READABLE, |mut f| f.read(&mut buf))
            .await
        {
            Ok(0) => Ok(false),
            // Linux returns EIO when the last slave closes. macOS returns EOF.
            Err(e) if e.raw_os_error() == Some(libc::EIO) => Ok(false),
            Err(e) => Err(e.into()),
            Ok(n) => {
                text.push_str(&String::from_utf8_lossy(&buf[..n]));
                if text.len() > 65536 {
                    return Err(AuthError::ProviderFailed {
                        provider: self.provider.into(),
                        reason: FailureReason::InvalidResponse,
                        message: "Unexpected volume of login output.".into(),
                    });
                }
                Ok(true)
            }
        }
    }

    /// True when the child has turned terminal echo off for a secret prompt.
    pub(super) fn echo_disabled(&self) -> bool {
        // SAFETY: zeroed termios is a valid output buffer for tcgetattr.
        let mut attrs: libc::termios = unsafe { std::mem::zeroed() };
        // SAFETY: the master is a live PTY descriptor.
        let rc = unsafe { libc::tcgetattr(self.master.as_raw_fd(), &mut attrs) };
        rc == 0 && (attrs.c_lflag & libc::ECHO) == 0
    }

    pub(super) async fn send_line(&self, value: &str) -> Result<()> {
        let line = format!("{value}\n");
        if let Some(stdin) = &self.stdin {
            let mut pipe = stdin.lock().await;
            pipe.write_all(line.as_bytes()).await?;
            pipe.flush().await?;
            return Ok(());
        }
        let bytes = line.as_bytes();
        let mut offset = 0;
        while offset < bytes.len() {
            let n = self
                .master
                .async_io(Interest::WRITABLE, |mut f| f.write(&bytes[offset..]))
                .await?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "failed to write to login terminal",
                )
                .into());
            }
            offset += n;
        }
        Ok(())
    }
}

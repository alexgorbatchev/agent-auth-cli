use crate::{
    error::{AuthError, Result},
    process,
    protocol::{
        AccountInfo, AuthMethod, ExpectedInput, ExpectedInputKind, SCHEMA_VERSION, SessionSnapshot,
        SessionState, StartupAck, WorkerRequest, WorkerResponse, now_rfc3339, rfc3339_after,
    },
    providers::{LOGIN_CLEANUP_TIMEOUT, LoginCommand, ProviderRegistry},
    sandbox::Sandbox,
    session::store::{self, SessionMeta},
};
use std::{
    fs,
    io::Write as _,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    process::Command,
    sync::{mpsc, oneshot, watch},
    task::{JoinError, JoinSet},
};

const POST_COMPLETION_GRACE: Duration = Duration::from_secs(300);
const RESPONSE_DRAIN_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Clone, Debug)]
pub struct StartSessionOptions {
    pub worker_exe: PathBuf,
    pub runtime_dir: PathBuf,
    pub provider: String,
    pub method: AuthMethod,
    pub ttl_secs: u64,
    pub start_timeout_secs: u64,
    pub provider_bin: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub claude_console: bool,
    pub claude_sso: bool,
    pub claude_email: Option<String>,
    pub account: Option<String>,
}

#[derive(Clone, Debug)]
pub struct WorkerArgs {
    pub session_id: String,
    pub runtime_dir: PathBuf,
    pub provider: String,
    pub method: AuthMethod,
    pub ttl_secs: u64,
    pub start_timeout_secs: u64,
    pub provider_bin: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub claude_console: bool,
    pub claude_sso: bool,
    pub claude_email: Option<String>,
    pub account: Option<String>,
}

/// Spawn a detached background session worker and wait only for the initial auth URL handshake.
pub async fn start_detached_session(opts: &StartSessionOptions) -> Result<SessionSnapshot> {
    store::ensure_runtime_dir(&opts.runtime_dir)?;
    let session_id = store::generate_session_id()?;

    let mut cmd = Command::new(&opts.worker_exe);
    cmd.arg("__worker")
        .arg("--session")
        .arg(&session_id)
        .arg("--runtime-dir")
        .arg(&opts.runtime_dir)
        .arg("--provider")
        .arg(&opts.provider)
        .arg("--method")
        .arg(opts.method.as_str())
        .arg("--ttl")
        .arg(opts.ttl_secs.to_string())
        .arg("--start-timeout")
        .arg(opts.start_timeout_secs.to_string());
    if let Some(bin) = &opts.provider_bin {
        cmd.arg("--provider-bin").arg(bin);
    }
    if let Some(home) = &opts.home {
        cmd.arg("--home").arg(home);
    }
    if opts.claude_console {
        cmd.arg("--console");
    }
    if opts.claude_sso {
        cmd.arg("--sso");
    }
    if let Some(email) = &opts.claude_email {
        cmd.arg("--email").arg(email);
    }
    if let Some(account) = &opts.account {
        cmd.arg("--account").arg(account);
    }

    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    process::configure_detached_session(&mut cmd);

    let mut child = cmd.spawn()?;
    let worker_pid = child.id();
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| AuthError::Protocol("worker missing startup stdout pipe".into()))?;

    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let wait_budget =
        Duration::from_secs(opts.start_timeout_secs.saturating_add(5)) + LOGIN_CLEANUP_TIMEOUT;
    let read_res = tokio::time::timeout(wait_budget, reader.read_line(&mut line)).await;

    match read_res {
        Ok(Ok(n)) if n > 0 => {
            let ack: StartupAck = serde_json::from_str(line.trim())?;
            match ack {
                StartupAck::Ready(snapshot) => {
                    // Detach cleanly: do NOT wait on child, let worker run in background.
                    Ok(*snapshot)
                }
                StartupAck::Error(detail) => {
                    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                    Err(AuthError::from_detail(detail))
                }
            }
        }
        Ok(Ok(_)) => {
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            Err(AuthError::Protocol(
                "session worker exited before reporting auth URL".into(),
            ))
        }
        Ok(Err(e)) => {
            if let Some(pid) = worker_pid {
                process::terminate_process_group(pid, Duration::from_millis(500)).await;
            }
            Err(AuthError::Io(e))
        }
        Err(_) => {
            if let Some(pid) = worker_pid {
                process::terminate_process_group(pid, Duration::from_millis(500)).await;
            }
            Err(AuthError::Timeout(
                "timed out waiting for session worker startup".into(),
            ))
        }
    }
}

/// Entrypoint for the detached `__worker` process.
pub async fn run_worker(args: WorkerArgs) -> i32 {
    let mut stdout = std::io::stdout();
    match run_worker_inner(args, &mut stdout, true).await {
        Ok(()) => 0,
        Err(err) => {
            let ack = StartupAck::Error(err.to_detail(None));
            if let Ok(line) = serde_json::to_string(&ack) {
                let _ = writeln!(stdout, "{line}");
                let _ = stdout.flush();
            }
            1
        }
    }
}

/// Core worker routine, also callable directly in tests with a custom startup ack sink.
pub async fn run_worker_inner(
    args: WorkerArgs,
    startup_out: &mut impl std::io::Write,
    detach_stdout_after_ack: bool,
) -> Result<()> {
    store::validate_session_id(&args.session_id)?;
    store::ensure_runtime_dir(&args.runtime_dir)?;

    let sock_path = store::socket_path(&args.runtime_dir, &args.session_id);
    if sock_path.exists() {
        let _ = fs::remove_file(&sock_path);
    }

    let listener = bind_private_socket(&sock_path)?;
    let _guard = SessionCleanupGuard {
        runtime_dir: args.runtime_dir.clone(),
        session_id: args.session_id.clone(),
    };

    let registry = ProviderRegistry::new();
    let provider = registry.get(&args.provider)?;
    if !provider.supported_methods().contains(&args.method) {
        return Err(AuthError::UnsupportedMethod {
            provider: provider.id().to_owned(),
            method: args.method.to_string(),
        });
    }
    crate::providers::require_account_support(provider.as_ref(), args.account.as_deref())?;

    let sandbox = Arc::new(Sandbox::new_in(&args.runtime_dir, &args.session_id)?);
    let mut ctx = registry.build_context(
        provider.as_ref(),
        args.provider_bin.as_deref(),
        args.home.clone(),
        sandbox,
    )?;
    ctx.claude_console = args.claude_console;
    ctx.claude_sso = args.claude_sso;
    ctx.claude_email = args.claude_email.clone();
    ctx.account = args.account.clone();
    if let Ok(log) = std::env::var("AGENT_AUTH_NOOP_OPENER_LOG") {
        ctx.extra_env
            .insert("AGENT_AUTH_NOOP_OPENER_LOG".into(), log);
    }

    let start_timeout = Duration::from_secs(args.start_timeout_secs);
    let started_at = tokio::time::Instant::now();
    let mut gh_login = if provider.id() == "gh" {
        // A login can change the active user before it has finished. A second login must
        // take its restore point after the first login commits or rolls back.
        let runtime = fs::File::open(&args.runtime_dir)?;
        tokio::time::timeout(start_timeout, async {
            loop {
                match runtime.try_lock() {
                    Ok(()) => return Ok(()),
                    Err(fs::TryLockError::Error(err)) => return Err(err),
                    Err(fs::TryLockError::WouldBlock) => {
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                }
            }
        })
        .await
        .map_err(|_| AuthError::Timeout("waiting for another GitHub operation".into()))??;
        Some(runtime)
    } else {
        None
    };
    let active = provider
        .start_session(
            args.method,
            &ctx,
            start_timeout.saturating_sub(started_at.elapsed()),
        )
        .await?;

    let challenge = active.challenge().clone();
    let expires_at_str = rfc3339_after(args.ttl_secs);
    let meta = SessionMeta {
        session_id: args.session_id.clone(),
        provider: provider.id().to_owned(),
        method: args.method,
        worker_pid: std::process::id(),
        created_at: now_rfc3339(),
        expires_at: expires_at_str.clone(),
        target_account: args.account.clone(),
    };
    let initial_snapshot = SessionSnapshot {
        schema_version: SCHEMA_VERSION,
        session_id: args.session_id.clone(),
        provider: provider.id().to_owned(),
        method: args.method,
        status: SessionState::AwaitingInput,
        auth_url: Some(challenge.auth_url.clone()),
        user_code: challenge.user_code.clone(),
        expected_input: Some(challenge.expected_input.clone()),
        account: None,
        target_account: args.account.clone(),
        expires_at: expires_at_str,
        error: None,
    };

    let publish = (|| -> Result<()> {
        store::write_meta(&args.runtime_dir, &meta)?;
        let ack_line =
            serde_json::to_string(&StartupAck::Ready(Box::new(initial_snapshot.clone())))?;
        writeln!(startup_out, "{ack_line}")?;
        startup_out.flush()?;
        Ok(())
    })();
    if let Err(err) = publish {
        let (commands, receiver) = mpsc::channel(1);
        let (reply, _ack) = oneshot::channel();
        let _ = commands.try_send(LoginCommand::Cancel { reply });
        return match tokio::time::timeout(LOGIN_CLEANUP_TIMEOUT, active.run(receiver)).await {
            Ok(Err(AuthError::Cancelled) | Ok(_)) => Err(err),
            Ok(Err(cleanup_error)) => Err(cleanup_error),
            Err(_) => Err(AuthError::Timeout(
                "Provider did not finish sign-in cleanup".into(),
            )),
        };
    }
    if detach_stdout_after_ack {
        redirect_stdout_to_devnull();
    }

    let (state_tx, state_rx) = watch::channel(initial_snapshot);
    let (cmd_tx, cmd_rx) = mpsc::channel::<LoginCommand>(16);
    let (shutdown_tx, mut shutdown_rx) = mpsc::channel::<()>(4);

    let mut provider_handle = tokio::spawn(active.run(cmd_rx));

    let ttl_deadline = tokio::time::Instant::now() + Duration::from_secs(args.ttl_secs);
    let ttl_sleep = tokio::time::sleep_until(ttl_deadline);
    tokio::pin!(ttl_sleep);

    let mut post_complete_sleep: Option<std::pin::Pin<Box<tokio::time::Sleep>>> = None;
    let mut clients = JoinSet::new();
    let serve_client = |clients: &mut JoinSet<()>, stream| {
        let s_tx = state_tx.clone();
        let s_rx = state_rx.clone();
        let c_tx = cmd_tx.clone();
        let sh_tx = shutdown_tx.clone();
        clients.spawn(handle_client(stream, s_tx, s_rx, c_tx, sh_tx));
    };

    let mut sigterm =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();

    let expired = loop {
        tokio::select! {
            accept_res = listener.accept() => {
                if let Ok((stream, _)) = accept_res {
                    serve_client(&mut clients, stream);
                }
            }
            _ = clients.join_next(), if !clients.is_empty() => {}
            result = &mut provider_handle, if post_complete_sleep.is_none() => {
                drop(gh_login.take());
                publish_login_outcome(&state_tx, login_outcome(result), false);
                let grace_until = (tokio::time::Instant::now() + POST_COMPLETION_GRACE).min(ttl_deadline);
                post_complete_sleep = Some(Box::pin(tokio::time::sleep_until(grace_until)));
            }
            _ = async {
                if let Some(sleep) = post_complete_sleep.as_mut() {
                    sleep.as_mut().await;
                }
            }, if post_complete_sleep.is_some() => {
                break false;
            }
            _ = &mut ttl_sleep => {
                break true;
            }
            _ = shutdown_rx.recv() => {
                break false;
            }
            _ = tokio::signal::ctrl_c() => {
                break false;
            }
            _ = async {
                if let Some(sig) = sigterm.as_mut() {
                    sig.recv().await;
                }
            }, if sigterm.is_some() => {
                break false;
            }
        }
    };

    if post_complete_sleep.is_none() {
        let cleanup_result = {
            let cleanup = tokio::time::timeout(LOGIN_CLEANUP_TIMEOUT, async {
                request_cancel(&cmd_tx).await;
                (&mut provider_handle).await
            });
            tokio::pin!(cleanup);
            // Waiters arriving during expiry cleanup also need the terminal snapshot.
            loop {
                tokio::select! {
                    result = &mut cleanup => break result,
                    accepted = listener.accept() => {
                        if let Ok((stream, _)) = accepted {
                            serve_client(&mut clients, stream);
                        }
                    }
                    _ = clients.join_next(), if !clients.is_empty() => {}
                }
            }
        };
        let outcome = match cleanup_result {
            Ok(result) => login_outcome(result),
            Err(_) => {
                provider_handle.abort();
                let _ = provider_handle.await;
                Err(AuthError::Timeout("waiting for sign-in cleanup".into()))
            }
        };
        drop(gh_login.take());
        publish_login_outcome(&state_tx, outcome, expired);
    }

    // Flush terminal snapshots to attached waiters before the worker runtime exits.
    drop(listener);
    if tokio::time::timeout(RESPONSE_DRAIN_TIMEOUT, async {
        while clients.join_next().await.is_some() {}
    })
    .await
    .is_err()
    {
        clients.shutdown().await;
    }
    Ok(())
}

fn login_outcome(
    result: std::result::Result<Result<AccountInfo>, JoinError>,
) -> Result<AccountInfo> {
    result.map_err(|err| AuthError::Io(std::io::Error::other(err)))?
}

fn publish_login_outcome(
    state: &watch::Sender<SessionSnapshot>,
    outcome: Result<AccountInfo>,
    expired: bool,
) {
    state.send_modify(|snap| match outcome {
        Ok(account) => {
            snap.status = SessionState::Authenticated;
            snap.account = Some(account);
            snap.error = None;
        }
        Err(AuthError::Cancelled) => {
            snap.status = if expired {
                SessionState::Expired
            } else {
                SessionState::Cancelled
            };
            snap.error = None;
        }
        Err(err) => {
            snap.status = SessionState::Failed;
            snap.error = Some(err.to_detail(None));
        }
    });
}

async fn request_cancel(commands: &mpsc::Sender<LoginCommand>) {
    let (reply, _ack) = oneshot::channel();
    let _ = commands.send(LoginCommand::Cancel { reply }).await;
}

async fn cancel_login(
    commands: &mpsc::Sender<LoginCommand>,
    state: &mut watch::Receiver<SessionSnapshot>,
) -> Result<SessionSnapshot> {
    if state.borrow().status.is_terminal() {
        return Ok(state.borrow().clone());
    }
    match tokio::time::timeout(LOGIN_CLEANUP_TIMEOUT, async {
        request_cancel(commands).await;
        state
            .wait_for(|snap| snap.status.is_terminal())
            .await
            .map(|snap| snap.clone())
    })
    .await
    {
        Ok(Ok(snapshot)) => Ok(snapshot),
        _ => Err(AuthError::Timeout("waiting for sign-in cleanup".into())),
    }
}

async fn handle_client(
    stream: UnixStream,
    state_tx: watch::Sender<SessionSnapshot>,
    mut state_rx: watch::Receiver<SessionSnapshot>,
    cmd_tx: mpsc::Sender<LoginCommand>,
    shutdown_tx: mpsc::Sender<()>,
) {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line = String::new();
    let Ok(n) = tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line))
        .await
        .unwrap_or(Ok(0))
    else {
        return;
    };
    if n == 0 {
        return;
    }

    let request: WorkerRequest = match serde_json::from_str(line.trim()) {
        Ok(r) => r,
        Err(e) => {
            let resp = WorkerResponse::Error(AuthError::Json(e).to_detail(None));
            let _ = write_response(&mut write_half, &resp).await;
            return;
        }
    };

    match request {
        WorkerRequest::Status => {
            let snap = state_rx.borrow().clone();
            let _ =
                write_response(&mut write_half, &WorkerResponse::Snapshot(Box::new(snap))).await;
        }
        WorkerRequest::Cancel => match cancel_login(&cmd_tx, &mut state_rx).await {
            Ok(snap) => {
                let _ = write_response(&mut write_half, &WorkerResponse::Snapshot(Box::new(snap)))
                    .await;
                let _ = shutdown_tx.send(()).await;
            }
            Err(err) => {
                let _ =
                    write_response(&mut write_half, &WorkerResponse::Error(err.to_detail(None)))
                        .await;
            }
        },
        WorkerRequest::Watch => loop {
            let snap = state_rx.borrow_and_update().clone();
            let done = snap.status.is_terminal();
            let resp = WorkerResponse::Snapshot(Box::new(snap));
            if write_response(&mut write_half, &resp).await.is_err() || done {
                return;
            }
            if state_rx.changed().await.is_err() {
                return;
            }
        },
        WorkerRequest::Wait { timeout_secs } => {
            let snap = wait_for_terminal(&mut state_rx, Duration::from_secs(timeout_secs)).await;
            let done = snap.status.is_terminal();
            let _ =
                write_response(&mut write_half, &WorkerResponse::Snapshot(Box::new(snap))).await;
            if done {
                let _ = shutdown_tx.send(()).await;
            }
        }
        WorkerRequest::Submit {
            input,
            timeout_secs,
        } => {
            let current = state_rx.borrow().clone();
            if current.status.is_terminal() {
                let _ = write_response(
                    &mut write_half,
                    &WorkerResponse::Snapshot(Box::new(current)),
                )
                .await;
                let _ = shutdown_tx.send(()).await;
                return;
            }

            let expected = current.expected_input.as_ref();
            let secret = expected.is_some_and(|e| e.kind == ExpectedInputKind::Secret);
            let value = match submit_value(input, expected) {
                Ok(value) => value,
                Err(err) => {
                    let _ = write_response(
                        &mut write_half,
                        &WorkerResponse::Error(err.to_detail(None)),
                    )
                    .await;
                    return;
                }
            };
            let required = expected.is_some_and(|e| e.required);

            if let Some(value) = value {
                let (reply_tx, reply_rx) = oneshot::channel();
                if cmd_tx
                    .send(LoginCommand::Submit {
                        input: value,
                        reply: reply_tx,
                    })
                    .await
                    .is_err()
                {
                    let snap = state_rx.borrow().clone();
                    let _ =
                        write_response(&mut write_half, &WorkerResponse::Snapshot(Box::new(snap)))
                            .await;
                    let _ = shutdown_tx.send(()).await;
                    return;
                }
                match tokio::time::timeout(Duration::from_secs(15), reply_rx).await {
                    Ok(Ok(Ok(()))) => {
                        state_tx.send_modify(|snap| {
                            if !snap.status.is_terminal() {
                                snap.status = SessionState::Exchanging;
                            }
                        });
                    }
                    Ok(Ok(Err(err))) => {
                        let _ = write_response(
                            &mut write_half,
                            &WorkerResponse::Error(err.to_detail(None)),
                        )
                        .await;
                        return;
                    }
                    _ => {
                        let snap = state_rx.borrow().clone();
                        let _ = write_response(
                            &mut write_half,
                            &WorkerResponse::Snapshot(Box::new(snap)),
                        )
                        .await;
                        return;
                    }
                }
            } else if required {
                let message = if secret {
                    format!(
                        "provider {} requires a secret via --input-stdin or the dashboard input",
                        current.provider
                    )
                } else {
                    format!(
                        "provider {} requires input via --input or --input-stdin",
                        current.provider
                    )
                };
                let err = AuthError::InvalidInput(message);
                let _ =
                    write_response(&mut write_half, &WorkerResponse::Error(err.to_detail(None)))
                        .await;
                return;
            }

            let snap = wait_for_terminal(&mut state_rx, Duration::from_secs(timeout_secs)).await;
            let done = snap.status.is_terminal();
            let _ =
                write_response(&mut write_half, &WorkerResponse::Snapshot(Box::new(snap))).await;
            if done {
                let _ = shutdown_tx.send(()).await;
            }
        }
    }
}

/// Normalize submitted input without ever including the value in an error.
pub(crate) fn submit_value(
    input: Option<String>,
    expected: Option<&ExpectedInput>,
) -> Result<Option<String>> {
    let secret = expected.is_some_and(|e| e.kind == ExpectedInputKind::Secret);
    match input {
        Some(raw) if secret => {
            if raw.is_empty() || raw.trim().is_empty() {
                return Err(AuthError::InvalidInput("Enter an API key.".into()));
            }
            if raw.chars().any(char::is_control) {
                return Err(AuthError::InvalidInput(
                    "The API key contains unsupported characters.".into(),
                ));
            }
            Ok(Some(raw))
        }
        Some(raw) => {
            let trimmed = raw.trim();
            Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
        }
        None => Ok(None),
    }
}

async fn wait_for_terminal(
    state_rx: &mut watch::Receiver<SessionSnapshot>,
    timeout: Duration,
) -> SessionSnapshot {
    if state_rx.borrow().status.is_terminal() {
        return state_rx.borrow().clone();
    }
    let _ = tokio::time::timeout(timeout, async {
        while state_rx.changed().await.is_ok() {
            if state_rx.borrow().status.is_terminal() {
                break;
            }
        }
    })
    .await;
    state_rx.borrow().clone()
}

async fn write_response(
    write_half: &mut tokio::net::unix::OwnedWriteHalf,
    resp: &WorkerResponse,
) -> Result<()> {
    let mut line = serde_json::to_string(resp)?;
    line.push('\n');
    write_half.write_all(line.as_bytes()).await?;
    write_half.flush().await?;
    Ok(())
}

fn bind_private_socket(path: &Path) -> Result<UnixListener> {
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

fn redirect_stdout_to_devnull() {
    let c_path = std::ffi::CString::new("/dev/null").expect("static path has no NUL");
    // Safety: opening `/dev/null` and dup2-ing onto fd 1 cleanly detaches the startup pipe.
    unsafe {
        let fd = libc::open(c_path.as_ptr(), libc::O_WRONLY);
        if fd >= 0 {
            libc::dup2(fd, libc::STDOUT_FILENO);
            if fd != libc::STDOUT_FILENO {
                libc::close(fd);
            }
        }
    }
}

struct SessionCleanupGuard {
    runtime_dir: PathBuf,
    session_id: String,
}

impl Drop for SessionCleanupGuard {
    fn drop(&mut self) {
        store::remove_session_files(&self.runtime_dir, &self.session_id);
    }
}

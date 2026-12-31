use crate::{
    error::{AuthError, Result},
    protocol::{SessionSnapshot, WorkerRequest, WorkerResponse},
    providers::LOGIN_CLEANUP_TIMEOUT,
    session::store,
};
use std::{path::Path, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{
        UnixStream,
        unix::{OwnedReadHalf, OwnedWriteHalf},
    },
};

pub async fn query_status(runtime_dir: &Path, session_id: &str) -> Result<SessionSnapshot> {
    send_request(
        runtime_dir,
        session_id,
        WorkerRequest::Status,
        Duration::from_secs(10),
    )
    .await
}

pub async fn submit_input(
    runtime_dir: &Path,
    session_id: &str,
    input: Option<String>,
    timeout_secs: u64,
) -> Result<SessionSnapshot> {
    send_request(
        runtime_dir,
        session_id,
        WorkerRequest::Submit {
            input,
            timeout_secs,
        },
        Duration::from_secs(timeout_secs.saturating_add(15)),
    )
    .await
}

pub async fn wait_session(
    runtime_dir: &Path,
    session_id: &str,
    timeout_secs: u64,
) -> Result<SessionSnapshot> {
    send_request(
        runtime_dir,
        session_id,
        WorkerRequest::Wait { timeout_secs },
        Duration::from_secs(timeout_secs.saturating_add(15)),
    )
    .await
}

pub async fn cancel_session(runtime_dir: &Path, session_id: &str) -> Result<SessionSnapshot> {
    send_request(
        runtime_dir,
        session_id,
        WorkerRequest::Cancel,
        LOGIN_CLEANUP_TIMEOUT + Duration::from_secs(5),
    )
    .await
}

pub async fn send_request(
    runtime_dir: &Path,
    session_id: &str,
    request: WorkerRequest,
    io_timeout: Duration,
) -> Result<SessionSnapshot> {
    match send_request_raw(runtime_dir, session_id, request, io_timeout).await? {
        WorkerResponse::Snapshot(snapshot) => Ok(*snapshot),
        WorkerResponse::Error(detail) => Err(AuthError::from_detail(detail)),
    }
}

/// Send one request and return the worker response without converting its error detail.
pub async fn send_request_raw(
    runtime_dir: &Path,
    session_id: &str,
    request: WorkerRequest,
    io_timeout: Duration,
) -> Result<WorkerResponse> {
    let (read_half, mut write_half) = connect(runtime_dir, session_id).await?;
    write_request(&mut write_half, &request).await?;

    let mut reader = BufReader::new(read_half);
    let mut line = String::new();
    let n = tokio::time::timeout(io_timeout, reader.read_line(&mut line))
        .await
        .map_err(|_| {
            AuthError::Timeout("timed out waiting for session worker response".into())
        })??;
    if n == 0 {
        return Err(AuthError::Protocol(
            "session worker closed connection without responding".into(),
        ));
    }
    Ok(serde_json::from_str(line.trim())?)
}

/// Live subscription to one worker's state changes.
pub struct SessionWatch {
    reader: BufReader<OwnedReadHalf>,
    _write_half: OwnedWriteHalf,
    line: String,
}

impl SessionWatch {
    /// Return the next snapshot, or `Ok(None)` once the worker closes the stream.
    pub async fn next(&mut self) -> Result<Option<SessionSnapshot>> {
        self.line.clear();
        if self.reader.read_line(&mut self.line).await? == 0 {
            return Ok(None);
        }
        match serde_json::from_str(self.line.trim())? {
            WorkerResponse::Snapshot(snapshot) => Ok(Some(*snapshot)),
            WorkerResponse::Error(detail) => Err(AuthError::from_detail(detail)),
        }
    }
}

/// Subscribe to every state change of a session until it reaches a terminal state.
pub async fn watch_session(runtime_dir: &Path, session_id: &str) -> Result<SessionWatch> {
    let (read_half, mut write_half) = connect(runtime_dir, session_id).await?;
    write_request(&mut write_half, &WorkerRequest::Watch).await?;
    Ok(SessionWatch {
        reader: BufReader::new(read_half),
        _write_half: write_half,
        line: String::new(),
    })
}

async fn connect(runtime_dir: &Path, session_id: &str) -> Result<(OwnedReadHalf, OwnedWriteHalf)> {
    store::validate_session_id(session_id)?;
    let sock = store::socket_path(runtime_dir, session_id);
    match UnixStream::connect(&sock).await {
        Ok(stream) => Ok(stream.into_split()),
        Err(_) => {
            if let Some(meta) = store::read_meta(runtime_dir, session_id) {
                let expired = store::is_meta_expired(&meta);
                store::remove_session_files(runtime_dir, session_id);
                if expired {
                    return Err(AuthError::SessionExpired(session_id.to_owned()));
                }
            } else {
                store::remove_session_files(runtime_dir, session_id);
            }
            Err(AuthError::SessionNotFound(session_id.to_owned()))
        }
    }
}

async fn write_request(write_half: &mut OwnedWriteHalf, request: &WorkerRequest) -> Result<()> {
    let mut payload = serde_json::to_string(request)?;
    payload.push('\n');
    tokio::time::timeout(Duration::from_secs(5), async {
        write_half.write_all(payload.as_bytes()).await?;
        write_half.flush().await?;
        Ok::<(), std::io::Error>(())
    })
    .await
    .map_err(|_| AuthError::Timeout("timed out sending request to session worker".into()))??;
    Ok(())
}

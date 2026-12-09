//! Dashboard runtime files: the single-instance lock, the `0600` state file, and access tokens.

use crate::{
    error::{AuthError, Result},
    process,
};
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    net::SocketAddr,
    os::unix::{
        fs::{OpenOptionsExt, PermissionsExt},
        io::AsRawFd,
    },
    path::{Path, PathBuf},
    str::FromStr,
};

const STATE_FILE: &str = "dashboard.json";
const LOCK_FILE: &str = "dashboard.lock";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    Token,
    None,
}

impl AuthMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Token => "token",
            Self::None => "none",
        }
    }
}

impl fmt::Display for AuthMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AuthMode {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "token" => Ok(Self::Token),
            "none" => Ok(Self::None),
            other => Err(format!(
                "invalid auth mode {other:?}; expected token or none"
            )),
        }
    }
}

/// Persisted description of a running dashboard. The token never leaves this file except through
/// `dashboard url`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DashboardStateFile {
    pub schema_version: u32,
    pub pid: u32,
    pub listen: String,
    pub public_url: Option<String>,
    pub auth: AuthMode,
    pub started_at: String,
    pub token: Option<String>,
    /// Hub this dashboard connects to, when started with `--hub`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_url: Option<String>,
}

impl DashboardStateFile {
    /// Base URL used for printed links: the public URL when configured, else `http://<listen>`.
    pub fn base_url(&self) -> String {
        base_url(&self.listen, self.public_url.as_deref())
    }

    /// Browser link that carries the access token in the URL fragment.
    pub fn access_url(&self) -> String {
        let base = self.base_url();
        match (&self.auth, &self.token) {
            (AuthMode::Token, Some(token)) => format!("{base}/#token={token}"),
            _ => format!("{base}/"),
        }
    }
}

pub fn base_url(listen: &str, public_url: Option<&str>) -> String {
    match public_url {
        Some(url) => url.trim_end_matches('/').to_owned(),
        None => format!("http://{listen}"),
    }
}

pub fn state_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join(STATE_FILE)
}

/// Read the state file, removing it when its process is gone or the file is unreadable.
pub fn read_live_state(runtime_dir: &Path) -> Option<DashboardStateFile> {
    let path = state_path(runtime_dir);
    let body = fs::read(&path).ok()?;
    match serde_json::from_slice::<DashboardStateFile>(&body) {
        Ok(state) if process::is_process_alive(state.pid) => Some(state),
        _ => {
            let _ = fs::remove_file(&path);
            None
        }
    }
}

/// Write the state file atomically with `0600` permissions.
pub fn write_state(runtime_dir: &Path, state: &DashboardStateFile) -> Result<()> {
    let tmp = runtime_dir.join(format!("{STATE_FILE}.tmp"));
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(&serde_json::to_vec(state)?)?;
    file.sync_all()?;
    drop(file);
    fs::rename(tmp, state_path(runtime_dir))?;
    Ok(())
}

/// Removes the state file when the dashboard stops.
#[derive(Debug)]
pub struct StateFileGuard {
    path: PathBuf,
}

impl StateFileGuard {
    pub fn new(runtime_dir: &Path) -> Self {
        Self {
            path: state_path(runtime_dir),
        }
    }
}

impl Drop for StateFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Exclusive advisory lock that keeps one dashboard per runtime directory.
#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
}

impl InstanceLock {
    pub fn acquire(runtime_dir: &Path) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(runtime_dir.join(LOCK_FILE))?;
        // Safety: `flock` only reads the descriptor owned by `file`, which outlives the call.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            let pid = read_live_state(runtime_dir).map_or(0, |s| s.pid);
            return Err(AuthError::DashboardAlreadyRunning(pid));
        }
        Ok(Self { _file: file })
    }
}

/// Generate a 256-bit random access token encoded as 64 hex characters.
pub fn generate_token() -> Result<String> {
    let mut bytes = [0u8; 32];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Read the token from `path`, creating the file (`0600`) with a fresh token when it is missing.
pub fn load_or_create_token(path: &Path) -> Result<String> {
    match fs::read_to_string(path) {
        Ok(body) => {
            let token = body.trim();
            if token.is_empty() {
                return Err(AuthError::InvalidInput(format!(
                    "token file {} is empty",
                    path.display()
                )));
            }
            Ok(token.to_owned())
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                fs::create_dir_all(parent)?;
            }
            let token = generate_token()?;
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)?;
            file.write_all(format!("{token}\n").as_bytes())?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
            Ok(token)
        }
        Err(err) => Err(err.into()),
    }
}

/// Reject unauthenticated access on anything but a loopback listener.
pub fn validate_auth_mode(auth: AuthMode, listen: &SocketAddr) -> Result<()> {
    if auth == AuthMode::None && !listen.ip().is_loopback() {
        return Err(AuthError::Usage(format!(
            "--auth none requires a loopback --listen address, got {listen}"
        )));
    }
    Ok(())
}

/// Parse a repeatable `--provider-bin <name>=<path>` value.
pub fn parse_provider_bin(value: &str) -> std::result::Result<(String, PathBuf), String> {
    match value.split_once('=') {
        Some((name, path)) if !name.trim().is_empty() && !path.is_empty() => {
            Ok((name.trim().to_owned(), PathBuf::from(path)))
        }
        _ => Err(format!("expected <name>=<path>, got {value:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::SCHEMA_VERSION;

    #[test]
    fn auth_mode_parses_and_refuses_none_off_loopback() {
        assert_eq!(AuthMode::from_str(" TOKEN ").unwrap(), AuthMode::Token);
        assert_eq!(AuthMode::from_str("none").unwrap(), AuthMode::None);
        assert!(AuthMode::from_str("basic").is_err());
        assert_eq!(AuthMode::None.to_string(), "none");

        let lan: SocketAddr = "0.0.0.0:7878".parse().unwrap();
        let err = validate_auth_mode(AuthMode::None, &lan).unwrap_err();
        assert_eq!(err.code(), "invalid_arguments");
        assert_eq!(err.exit_code(), 2);
        assert!(validate_auth_mode(AuthMode::Token, &lan).is_ok());
        for addr in ["127.0.0.1:1", "[::1]:1"] {
            assert!(validate_auth_mode(AuthMode::None, &addr.parse().unwrap()).is_ok());
        }
    }

    #[test]
    fn provider_bin_values_need_name_and_path() {
        assert_eq!(
            parse_provider_bin("claude=/x/y=z").unwrap(),
            ("claude".into(), PathBuf::from("/x/y=z"))
        );
        for bad in ["claude", "=/bin/x", "claude="] {
            assert!(parse_provider_bin(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn urls_use_public_base_and_token_fragment() {
        let mut state = DashboardStateFile {
            schema_version: SCHEMA_VERSION,
            pid: std::process::id(),
            listen: "127.0.0.1:7878".into(),
            public_url: None,
            auth: AuthMode::Token,
            started_at: "2026-01-01T00:00:00Z".into(),
            token: Some("abc".into()),
            hub_url: None,
        };
        assert_eq!(state.access_url(), "http://127.0.0.1:7878/#token=abc");
        state.public_url = Some("https://auth.example.test/agent/".into());
        assert_eq!(
            state.access_url(),
            "https://auth.example.test/agent/#token=abc"
        );
        state.auth = AuthMode::None;
        state.token = None;
        assert_eq!(state.access_url(), "https://auth.example.test/agent/");
    }

    #[test]
    fn state_file_lock_and_token_file_lifecycle() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = tmp.path();
        let state = DashboardStateFile {
            schema_version: SCHEMA_VERSION,
            pid: std::process::id(),
            listen: "127.0.0.1:1".into(),
            public_url: None,
            auth: AuthMode::Token,
            started_at: "2026-01-01T00:00:00Z".into(),
            token: Some("t".into()),
            hub_url: None,
        };
        write_state(rt, &state).unwrap();
        let mode = fs::metadata(state_path(rt)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(read_live_state(rt), Some(state.clone()));

        let lock = InstanceLock::acquire(rt).unwrap();
        let err = InstanceLock::acquire(rt).unwrap_err();
        assert_eq!(err.code(), "dashboard_already_running");
        assert!(err.hint().is_some());
        drop(lock);
        // Another test in this process may be between fork and exec, briefly holding a copy of
        // the lock descriptor until exec closes it, so allow a short retry window.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let _relock = loop {
            match InstanceLock::acquire(rt) {
                Ok(relock) => break relock,
                Err(err) if std::time::Instant::now() >= deadline => panic!("relock failed: {err}"),
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(10)),
            }
        };

        {
            let _guard = StateFileGuard::new(rt);
        }
        assert!(!state_path(rt).exists());

        write_state(
            rt,
            &DashboardStateFile {
                pid: 999_999_999,
                ..state
            },
        )
        .unwrap();
        assert_eq!(read_live_state(rt), None);
        assert!(!state_path(rt).exists());
        fs::write(state_path(rt), b"{garbage").unwrap();
        assert_eq!(read_live_state(rt), None);
        assert!(!state_path(rt).exists());

        let token_path = rt.join("nested/token");
        let first = load_or_create_token(&token_path).unwrap();
        assert_eq!(first.len(), 64);
        let mode = fs::metadata(&token_path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(load_or_create_token(&token_path).unwrap(), first);
        fs::write(&token_path, "  \n").unwrap();
        assert_eq!(
            load_or_create_token(&token_path).unwrap_err().code(),
            "invalid_input"
        );
        assert_eq!(
            load_or_create_token(rt).unwrap_err().code(),
            "io_error",
            "reading a directory fails"
        );
        assert_ne!(generate_token().unwrap(), first);
    }
}

//! OpenCode 2.x integration. Only the native CLI and its private standalone server see credentials.
use super::{
    ActiveLogin, LoginCommand, ProviderAdapter, ProviderContext, extract_https_url, launch_failed,
    strip_ansi, take_pipe, valid_device_code,
};
use crate::{
    error::{AuthError, FailureReason, Result},
    process,
    protocol::{
        AccountInfo, AuthChallenge, AuthMethod, CredentialType, ErrorDetail, ExpectedInput,
        ExpectedInputKind, ProviderAuthState, ProviderStatusReport, ProviderUsageReport,
        ProviderUsageState, SCHEMA_VERSION, UsageBucket, format_rfc3339, parse_rfc3339,
    },
};
use async_trait::async_trait;
use serde_json::Value;
use std::{
    path::Path,
    process::Stdio,
    sync::{Arc, Mutex as StdMutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, Command},
    sync::mpsc,
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};
use url::Url;
use zeroize::Zeroizing;

const PROVIDER: &str = "opencode";
const CONSOLE_URL: &str = "https://opencode.ai/console";
const MAX_OUTPUT: usize = 1_000_000;
const MAX_LOGIN_OUTPUT: usize = 131_072;

pub struct OpenCodeProvider;

fn failed(reason: FailureReason, message: &str) -> AuthError {
    AuthError::ProviderFailed {
        provider: PROVIDER.into(),
        reason,
        message: message.into(),
    }
}

struct NeutralDir {
    temp: tempfile::TempDir,
}

impl NeutralDir {
    fn new(ctx: &ProviderContext) -> Result<Self> {
        let temp = tempfile::Builder::new()
            .prefix("opencode-")
            .tempdir_in(ctx.sandbox.dir())?;
        Ok(Self { temp })
    }

    fn path(&self) -> &Path {
        self.temp.path()
    }
}

struct GroupGuard(Option<u32>);

impl GroupGuard {
    fn new(pid: Option<u32>) -> Self {
        Self(pid.filter(|pid| *pid > 1))
    }

    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for GroupGuard {
    fn drop(&mut self) {
        if let Some(pid) = self.0
            && let Ok(pgid) = i32::try_from(pid)
        {
            // SAFETY: signal the process group created for this child. A dead group is harmless.
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
        }
    }
}

fn lock_output(buffer: &StdMutex<String>) -> std::sync::MutexGuard<'_, String> {
    buffer
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn push_login_output(output: &mut String, chunk: &str) {
    if output.len() >= MAX_LOGIN_OUTPUT {
        return;
    }
    let remaining = MAX_LOGIN_OUTPUT - output.len();
    let mut end = chunk.len().min(remaining);
    while end > 0 && !chunk.is_char_boundary(end) {
        end -= 1;
    }
    output.push_str(&chunk[..end]);
}

fn append_shared_output(buffer: &Arc<StdMutex<String>>, chunk: &str) {
    push_login_output(&mut lock_output(buffer), chunk);
}

async fn read_limited<R: AsyncRead + Unpin>(mut reader: R) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if out.len() < MAX_OUTPUT {
                    let take = n.min(MAX_OUTPUT - out.len());
                    out.extend_from_slice(&buf[..take]);
                }
            }
        }
    }
    out
}

async fn finish_reader(mut handle: JoinHandle<Vec<u8>>) -> Vec<u8> {
    match timeout(Duration::from_millis(800), &mut handle).await {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(_)) => Vec::new(),
        Err(_) => {
            handle.abort();
            Vec::new()
        }
    }
}

async fn stop_child_and_group(child: &mut Child, guard: &mut GroupGuard) {
    if let Some(pid) = guard.0 {
        process::terminate_process_group(pid, Duration::from_millis(250)).await;
    }
    let _ = timeout(Duration::from_millis(1200), child.wait()).await;
    guard.disarm();
}

async fn stop_group_only(guard: &mut GroupGuard) {
    if let Some(pid) = guard.0 {
        process::terminate_process_group(pid, Duration::from_millis(250)).await;
    }
    guard.disarm();
}

async fn run_output(
    ctx: &ProviderContext,
    cwd: &Path,
    args: &[&str],
    limit: Duration,
    operation: &str,
) -> Result<std::process::Output> {
    let mut cmd = Command::new(&ctx.binary);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    ctx.apply_env(&mut cmd);
    process::configure_process_group(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|error| launch_failed(PROVIDER, error))?;
    let pid = child.id();
    let mut guard = GroupGuard::new(pid);
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_task = tokio::spawn(async move {
        match stdout {
            Some(reader) => read_limited(reader).await,
            None => Vec::new(),
        }
    });
    let err_task = tokio::spawn(async move {
        match stderr {
            Some(reader) => read_limited(reader).await,
            None => Vec::new(),
        }
    });
    let waited = timeout(limit, child.wait()).await;
    let timed_out = waited.is_err();
    if let Some(pid) = pid {
        process::terminate_process_group(pid, Duration::from_millis(250)).await;
    }
    if timed_out {
        let _ = timeout(Duration::from_millis(800), child.wait()).await;
    }
    guard.disarm();
    let stdout = finish_reader(out_task).await;
    let stderr = finish_reader(err_task).await;
    if timed_out {
        return Err(AuthError::Timeout(format!(
            "opencode {operation} timed out"
        )));
    }
    match waited {
        Ok(Ok(status)) => Ok(std::process::Output {
            status,
            stdout,
            stderr,
        }),
        Ok(Err(error)) => Err(error.into()),
        Err(_) => unreachable!("timeout handled above"),
    }
}

fn major_version(text: &str) -> Option<u32> {
    let plain = strip_ansi(text);
    plain.split_whitespace().find_map(|token| {
        let token = token.trim_start_matches('v');
        let major = token.split('.').next()?;
        if major.is_empty() || !major.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        major.parse::<u32>().ok()
    })
}

async fn ensure_v2(ctx: &ProviderContext, cwd: &Path, limit: Duration) -> Result<()> {
    let out = run_output(
        ctx,
        cwd,
        &["--version", "--standalone"],
        limit,
        "version check",
    )
    .await?;
    if !out.status.success() {
        return Err(failed(
            FailureReason::CommandFailed,
            "OpenCode version check failed. Check the installed CLI and try again.",
        ));
    }
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    match major_version(&text) {
        Some(major) if major >= 2 => Ok(()),
        Some(_) => Err(failed(
            FailureReason::Configuration,
            "OpenCode 2 or newer is required. Upgrade OpenCode and try again.",
        )),
        None => Err(failed(
            FailureReason::InvalidResponse,
            "Could not determine the installed OpenCode version. Check the CLI installation.",
        )),
    }
}

async fn auth_list(ctx: &ProviderContext, cwd: &Path, limit: Duration) -> Result<Value> {
    let out = run_output(
        ctx,
        cwd,
        &["auth", "list", "--format", "json", "--standalone"],
        limit,
        "account check",
    )
    .await?;
    if !out.status.success() {
        return Err(failed(
            FailureReason::CommandFailed,
            "Could not read OpenCode credentials. Check the installed CLI and credential store.",
        ));
    }
    let text = strip_ansi(&String::from_utf8_lossy(&out.stdout));
    serde_json::from_str::<Value>(text.trim()).map_err(|_| {
        failed(
            FailureReason::InvalidResponse,
            "OpenCode returned an unreadable credential list.",
        )
    })
}

#[derive(Default)]
struct Connections {
    stored: Option<StoredCredential>,
    env_key: Option<EnvConnection>,
}

struct StoredCredential {
    id: String,
    label: Option<String>,
    method: String,
    needs_auth: Option<String>,
}

struct EnvConnection {
    name: String,
    needs_auth: Option<String>,
}

fn connection_needs_auth(connection: &Value) -> Option<String> {
    let status = connection.get("status")?;
    if status.get("status").and_then(Value::as_str) != Some("needs_auth") {
        return None;
    }
    Some(
        status
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    )
}

fn parse_connections(value: &Value) -> Result<Connections> {
    let rows = value.as_array().ok_or_else(|| {
        failed(
            FailureReason::InvalidResponse,
            "OpenCode returned an unreadable credential list.",
        )
    })?;
    let Some(integration) = rows
        .iter()
        .find(|row| row.get("id").and_then(Value::as_str) == Some(PROVIDER))
    else {
        return Ok(Connections::default());
    };
    let Some(list) = integration.get("connections").and_then(Value::as_array) else {
        return Ok(Connections::default());
    };
    let mut connections = Connections::default();
    for connection in list {
        match connection.get("type").and_then(Value::as_str) {
            Some("credential") if connections.stored.is_none() => {
                let method = connection
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if !matches!(method, "oauth" | "key" | "api_key") {
                    continue;
                }
                let id = connection
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| {
                        failed(
                            FailureReason::InvalidResponse,
                            "OpenCode returned a stored credential without an ID.",
                        )
                    })?;
                connections.stored = Some(StoredCredential {
                    id: id.to_owned(),
                    label: connection
                        .get("label")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    method: method.to_owned(),
                    needs_auth: connection_needs_auth(connection),
                });
            }
            Some("env")
                if connections.env_key.is_none()
                    && connection.get("name").and_then(Value::as_str)
                        == Some("OPENCODE_API_KEY") =>
            {
                connections.env_key = Some(EnvConnection {
                    name: "OPENCODE_API_KEY".into(),
                    needs_auth: connection_needs_auth(connection),
                });
            }
            _ => {}
        }
    }
    Ok(connections)
}

fn email_like(value: &str) -> bool {
    let value = value.trim();
    if value.is_empty()
        || value.len() > 254
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    !local.is_empty() && !domain.is_empty() && domain.contains('.') && !domain.contains('@')
}

fn clean_reason(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        "OpenCode needs you to sign in again.".into()
    } else {
        cleaned.chars().take(300).collect()
    }
}

fn needs_auth_error(raw: &str) -> ErrorDetail {
    ErrorDetail {
        reason: Some("credentials_rejected".into()),
        code: "provider_failed".into(),
        message: clean_reason(raw),
        retryable: false,
        hint: Some("Run `agent-auth provider login opencode` to sign in again.".into()),
    }
}

fn parse_status(value: &Value) -> Result<ProviderStatusReport> {
    let connections = parse_connections(value)?;
    if let Some(stored) = connections.stored {
        if let Some(reason) = stored.needs_auth {
            return Ok(ProviderStatusReport {
                schema_version: SCHEMA_VERSION,
                provider: PROVIDER.into(),
                status: ProviderAuthState::Unauthenticated,
                account: None,
                accounts: Vec::new(),
                error: Some(needs_auth_error(&reason)),
            });
        }
        let credential_type = match stored.method.as_str() {
            "oauth" => CredentialType::Oauth,
            "key" | "api_key" => CredentialType::ApiKey,
            _ => CredentialType::Unknown,
        };
        let mut account = AccountInfo {
            credential_type,
            auth_method: Some(stored.method),
            ..Default::default()
        };
        if let Some(label) = stored.label.as_deref()
            && email_like(label)
        {
            account = account.with_email(Some(label.trim()));
        }
        return Ok(ProviderStatusReport {
            schema_version: SCHEMA_VERSION,
            provider: PROVIDER.into(),
            status: ProviderAuthState::Authenticated,
            account: Some(account),
            accounts: Vec::new(),
            error: None,
        });
    }
    if let Some(environment) = connections.env_key {
        if let Some(reason) = environment.needs_auth {
            return Ok(ProviderStatusReport {
                schema_version: SCHEMA_VERSION,
                provider: PROVIDER.into(),
                status: ProviderAuthState::Unauthenticated,
                account: None,
                accounts: Vec::new(),
                error: Some(needs_auth_error(&reason)),
            });
        }
        return Ok(ProviderStatusReport {
            schema_version: SCHEMA_VERSION,
            provider: PROVIDER.into(),
            status: ProviderAuthState::Authenticated,
            account: Some(AccountInfo {
                credential_type: CredentialType::EnvironmentToken,
                auth_method: Some(environment.name),
                ..Default::default()
            }),
            accounts: Vec::new(),
            error: None,
        });
    }
    Ok(ProviderStatusReport {
        schema_version: SCHEMA_VERSION,
        provider: PROVIDER.into(),
        status: ProviderAuthState::Unauthenticated,
        account: None,
        accounts: Vec::new(),
        error: None,
    })
}

async fn status_report(ctx: &ProviderContext, limit: Duration) -> Result<ProviderStatusReport> {
    let cwd = NeutralDir::new(ctx)?;
    ensure_v2(ctx, cwd.path(), limit).await?;
    let value = auth_list(ctx, cwd.path(), limit).await?;
    parse_status(&value)
}

async fn verify_stored(
    ctx: &ProviderContext,
    limit: Duration,
    expected: CredentialType,
) -> Result<AccountInfo> {
    let report = status_report(ctx, limit).await?;
    match (report.status, report.account) {
        (ProviderAuthState::Authenticated, Some(account))
            if account.credential_type == expected =>
        {
            Ok(account)
        }
        _ => Err(failed(
            FailureReason::VerificationFailed,
            "OpenCode finished but no stored sign-in could be confirmed. Check status before trying again.",
        )),
    }
}

fn number(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(number)) => number.as_f64().filter(|value| value.is_finite()),
        Some(Value::String(text)) => text.parse::<f64>().ok().filter(|value| value.is_finite()),
        _ => None,
    }
}

fn epoch_millis_rfc3339(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return parse_rfc3339(text).map(|_| text.to_owned());
    }
    let raw = value.as_f64()?;
    if !raw.is_finite() || raw <= 0.0 {
        return None;
    }
    let seconds = if raw > 100_000_000_000.0 {
        (raw / 1000.0).floor() as i64
    } else {
        raw.floor() as i64
    };
    time::OffsetDateTime::from_unix_timestamp(seconds)
        .ok()
        .map(format_rfc3339)
}

fn parse_usage(value: &Value) -> Result<ProviderUsageReport> {
    let unavailable = || ProviderUsageReport {
        schema_version: SCHEMA_VERSION,
        provider: PROVIDER.into(),
        status: ProviderUsageState::Unavailable,
        plan: None,
        buckets: Vec::new(),
        extra_usage: None,
        error: None,
    };
    if value.is_null() {
        return Ok(unavailable());
    }
    let Some(root) = value.as_object() else {
        return Err(failed(
            FailureReason::InvalidResponse,
            "OpenCode returned unreadable usage data.",
        ));
    };
    let Some(workspace) = root.get("workspace").filter(|value| value.is_object()) else {
        return Ok(unavailable());
    };
    let plan = workspace
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut buckets = Vec::new();
    if let Some(go) = root.get("go").and_then(Value::as_object) {
        for (key, window) in [
            ("rolling", "5-hour"),
            ("weekly", "weekly"),
            ("monthly", "monthly"),
        ] {
            let Some(meter) = go.get(key).and_then(Value::as_object) else {
                continue;
            };
            let percent = number(meter.get("percent")).map(|value| value.clamp(0.0, 100.0));
            let limited = meter
                .get("limited")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || meter.get("status").and_then(Value::as_str) == Some("rate-limited");
            let used_fraction = if limited {
                Some(1.0)
            } else {
                percent.map(|value| (value / 100.0).clamp(0.0, 1.0))
            };
            let remaining_fraction = used_fraction.map(|used| {
                if limited {
                    0.0
                } else {
                    (1.0 - used).clamp(0.0, 1.0)
                }
            });
            buckets.push(UsageBucket {
                id: format!("opencode-go-{key}"),
                group: Some("OpenCode Go".into()),
                label: Some(format!("OpenCode Go ({window})")),
                window: Some(window.into()),
                used_fraction,
                remaining_fraction,
                reset_time: meter.get("resetsAt").and_then(epoch_millis_rfc3339),
            });
        }
    }
    if let Some(budgets) = root.get("budgets").and_then(Value::as_array) {
        for (index, budget) in budgets.iter().enumerate() {
            let Some(entry) = budget.as_object() else {
                continue;
            };
            let name = entry
                .get("id")
                .or_else(|| entry.get("ruleID"))
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .unwrap_or("budget");
            let scope = entry.get("scope").and_then(Value::as_str);
            let per = entry.get("per").and_then(Value::as_str);
            let mut label = name.to_owned();
            if let Some(scope) = scope {
                label.push_str(": ");
                label.push_str(scope);
            }
            if let Some(per) = per {
                label.push_str(" (");
                label.push_str(per);
                label.push(')');
            }
            let limit = number(entry.get("limit").or_else(|| entry.get("limitDollars")));
            let spent = number(entry.get("spent").or_else(|| entry.get("spentDollars")));
            let (used_fraction, remaining_fraction) = match (limit, spent) {
                (Some(limit), Some(spent)) if limit > 0.0 => {
                    let used = (spent / limit).clamp(0.0, 1.0);
                    (
                        Some(used),
                        Some(if spent >= limit {
                            0.0
                        } else {
                            (1.0 - used).clamp(0.0, 1.0)
                        }),
                    )
                }
                _ => (None, None),
            };
            buckets.push(UsageBucket {
                id: format!("opencode-budget-{index}"),
                group: Some("OpenCode Console".into()),
                label: Some(label),
                window: per.map(str::to_owned),
                used_fraction,
                remaining_fraction,
                reset_time: entry.get("resetsAt").and_then(epoch_millis_rfc3339),
            });
        }
    }
    Ok(ProviderUsageReport {
        schema_version: SCHEMA_VERSION,
        provider: PROVIDER.into(),
        status: ProviderUsageState::Available,
        plan,
        buckets,
        extra_usage: None,
        error: None,
    })
}

async fn usage_report(ctx: &ProviderContext, limit: Duration) -> Result<ProviderUsageReport> {
    let cwd = NeutralDir::new(ctx)?;
    ensure_v2(ctx, cwd.path(), limit).await?;
    let out = run_output(
        ctx,
        cwd.path(),
        &[
            "api",
            "--standalone",
            "GET",
            "/api/experimental/usage/limits",
        ],
        limit,
        "usage request",
    )
    .await?;
    if !out.status.success() {
        let diagnostic = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
        .to_ascii_lowercase();
        if ["not signed in", "not authenticated", "unauthorized", "401"]
            .iter()
            .any(|needle| diagnostic.contains(needle))
        {
            return Ok(ProviderUsageReport {
                schema_version: SCHEMA_VERSION,
                provider: PROVIDER.into(),
                status: ProviderUsageState::Unauthenticated,
                plan: None,
                buckets: Vec::new(),
                extra_usage: None,
                error: None,
            });
        }
        return Err(failed(
            FailureReason::CommandFailed,
            "OpenCode usage request failed. Check sign-in status and connectivity.",
        ));
    }
    let text = strip_ansi(&String::from_utf8_lossy(&out.stdout));
    let value: Value = serde_json::from_str(text.trim()).map_err(|_| {
        failed(
            FailureReason::InvalidResponse,
            "OpenCode returned unreadable usage data.",
        )
    })?;
    parse_usage(&value)
}

async fn logout_impl(ctx: &ProviderContext, limit: Duration) -> Result<()> {
    let cwd = NeutralDir::new(ctx)?;
    ensure_v2(ctx, cwd.path(), limit).await?;
    let value = auth_list(ctx, cwd.path(), limit).await?;
    let connections = parse_connections(&value)?;
    if let Some(stored) = connections.stored {
        let out = run_output(
            ctx,
            cwd.path(),
            &["auth", "logout", "opencode", &stored.id, "--standalone"],
            limit,
            "logout",
        )
        .await?;
        if out.status.success() {
            return Ok(());
        }
        return Err(failed(
            FailureReason::CommandFailed,
            "OpenCode sign-out failed. Check the installed CLI and try again.",
        ));
    }
    if connections.env_key.is_some() {
        return Err(failed(
            FailureReason::CredentialConflict,
            "OpenCode is using the OPENCODE_API_KEY environment credential. Remove it from the environment to sign out; agent-auth will not change environment credentials.",
        ));
    }
    Err(AuthError::InvalidInput(
        "OpenCode is not signed in; there is no stored credential to sign out.".into(),
    ))
}

fn parse_device_challenge(raw: &str) -> Option<AuthChallenge> {
    let plain = strip_ansi(raw);
    let complete: Vec<&str> = plain
        .split_inclusive('\n')
        .filter(|line| line.ends_with('\n'))
        .collect();
    let code = complete.iter().find_map(|line| {
        line.split_once("Enter code:")
            .and_then(|(_, rest)| rest.split_whitespace().next())
    })?;
    if !valid_device_code(code) {
        return None;
    }
    let url_text = complete.iter().find_map(|line| extract_https_url(line))?;
    let url = Url::parse(&url_text).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || !url.has_host()
    {
        return None;
    }
    if let Some((_, expected)) = url.query_pairs().find(|(key, _)| key == "user_code")
        && expected != code
    {
        return None;
    }
    Some(AuthChallenge {
        auth_url: url.to_string(),
        user_code: Some(code.to_owned()),
        expected_input: ExpectedInput {
            kind: ExpectedInputKind::None,
            required: false,
            prompt: "Open the URL, sign in, and enter the one-time code. Then call `agent-auth session wait <id>`.".into(),
        },
        callback_origin: None,
    })
}

fn spawn_reader<R: AsyncRead + Unpin + Send + 'static>(
    mut reader: R,
    buffer: Arc<StdMutex<String>>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let text = String::from_utf8_lossy(&buf[..n]);
                    append_shared_output(&buffer, &text);
                }
            }
        }
    })
}

struct DeviceLogin {
    ctx: ProviderContext,
    challenge: AuthChallenge,
    child: Child,
    guard: GroupGuard,
    buffer: Arc<StdMutex<String>>,
    readers: Vec<JoinHandle<()>>,
    _dir: NeutralDir,
}

impl DeviceLogin {
    fn output(&self) -> String {
        lock_output(&self.buffer).clone()
    }

    async fn stop(&mut self) {
        stop_child_and_group(&mut self.child, &mut self.guard).await;
        for reader in self.readers.drain(..) {
            reader.abort();
        }
    }
}

#[async_trait]
impl ActiveLogin for DeviceLogin {
    fn challenge(&self) -> &AuthChallenge {
        &self.challenge
    }

    async fn run(
        mut self: Box<Self>,
        mut commands: mpsc::Receiver<LoginCommand>,
    ) -> Result<AccountInfo> {
        loop {
            tokio::select! {
                command = commands.recv() => match command {
                    Some(LoginCommand::Submit { reply, .. }) => {
                        let _ = reply.send(Err(AuthError::InvalidInput(
                            "This OpenCode sign-in does not accept input; enter the code in your browser and wait for completion.".into(),
                        )));
                    }
                    Some(LoginCommand::Cancel { reply }) => {
                        let _ = reply.send(Ok(()));
                        self.stop().await;
                        return Err(AuthError::Cancelled);
                    }
                    None => {
                        self.stop().await;
                        return Err(AuthError::Cancelled);
                    }
                },
                _ = sleep(Duration::from_millis(25)) => {
                    if let Some(status) = self.child.try_wait()? {
                        stop_group_only(&mut self.guard).await;
                        for reader in self.readers.drain(..) {
                            reader.abort();
                        }
                        if !status.success() {
                            return Err(super::login_failed(PROVIDER, &strip_ansi(&self.output())));
                        }
                        return verify_stored(&self.ctx, Duration::from_secs(15), CredentialType::Oauth).await;
                    }
                }
            }
        }
    }
}

async fn start_device(
    ctx: &ProviderContext,
    dir: NeutralDir,
    limit: Duration,
) -> Result<Box<dyn ActiveLogin>> {
    let mut cmd = Command::new(&ctx.binary);
    cmd.args([
        "auth",
        "login",
        "opencode",
        "--method",
        "device",
        "--standalone",
    ])
    .current_dir(dir.path())
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
    ctx.apply_env(&mut cmd);
    process::configure_process_group(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|error| launch_failed(PROVIDER, error))?;
    let pid = child.id();
    let mut guard = GroupGuard::new(pid);
    let stdout = take_pipe(child.stdout.take(), "opencode login stdout")?;
    let stderr = take_pipe(child.stderr.take(), "opencode login stderr")?;
    let buffer = Arc::new(StdMutex::new(String::new()));
    let readers = vec![
        spawn_reader(stdout, Arc::clone(&buffer)),
        spawn_reader(stderr, Arc::clone(&buffer)),
    ];
    let deadline = Instant::now() + limit;
    let challenge = loop {
        let text = lock_output(&buffer).clone();
        if let Some(challenge) = parse_device_challenge(&text) {
            break challenge;
        }
        if let Some(status) = child.try_wait()? {
            stop_group_only(&mut guard).await;
            for reader in &readers {
                reader.abort();
            }
            if status.success() {
                return Err(failed(
                    FailureReason::AuthorizationFailed,
                    "OpenCode exited before showing a device sign-in code.",
                ));
            }
            return Err(super::login_failed(PROVIDER, &strip_ansi(&text)));
        }
        if Instant::now() >= deadline {
            stop_child_and_group(&mut child, &mut guard).await;
            for reader in &readers {
                reader.abort();
            }
            return Err(AuthError::Timeout("opencode device sign-in prompt".into()));
        }
        sleep(Duration::from_millis(20)).await;
    };
    Ok(Box::new(DeviceLogin {
        ctx: ctx.clone(),
        challenge,
        child,
        guard,
        buffer,
        readers,
        _dir: dir,
    }))
}

fn prompt_ready(output: &str, echo_disabled: bool) -> bool {
    echo_disabled && strip_ansi(output).to_ascii_lowercase().contains("api key")
}

fn secret_value(input: &str) -> Result<&str> {
    if input.is_empty() || input.trim().is_empty() {
        return Err(AuthError::InvalidInput("Enter an API key.".into()));
    }
    if input.chars().any(char::is_control) {
        return Err(AuthError::InvalidInput(
            "The API key contains unsupported characters.".into(),
        ));
    }
    Ok(input)
}

fn redact(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        text.to_owned()
    } else {
        text.replace(secret, "[redacted]")
    }
}

struct KeyLogin {
    ctx: ProviderContext,
    term: super::terminal::Terminal,
    child: Child,
    guard: GroupGuard,
    challenge: AuthChallenge,
    output: String,
    submitted: bool,
    secret: Option<Zeroizing<String>>,
    _dir: NeutralDir,
}

enum KeyStep {
    Command(Option<LoginCommand>),
    Output(Result<bool>),
}

impl KeyLogin {
    async fn stop(&mut self) {
        stop_child_and_group(&mut self.child, &mut self.guard).await;
    }

    async fn handle_submit(&mut self, input: &str) -> Result<()> {
        if self.submitted {
            return Err(AuthError::InvalidInput(
                "An API key was already submitted for this sign-in.".into(),
            ));
        }
        let value = secret_value(input)?;
        self.term.send_line(value).await.map_err(|_| {
            failed(
                FailureReason::CommandFailed,
                "Could not send the API key to OpenCode.",
            )
        })?;
        self.submitted = true;
        let secret = Zeroizing::new(value.to_owned());
        self.output = redact(&self.output, &secret);
        self.secret = Some(secret);
        Ok(())
    }

    async fn finish(&mut self) -> Result<AccountInfo> {
        let waited = timeout(Duration::from_millis(3000), self.child.wait()).await;
        let status = match waited {
            Ok(result) => result.ok(),
            Err(_) => {
                if let Some(pid) = self.guard.0 {
                    process::terminate_process_group(pid, Duration::from_millis(250)).await;
                }
                let _ = timeout(Duration::from_millis(800), self.child.wait()).await;
                None
            }
        };
        if let Some(pid) = self.guard.0 {
            process::terminate_process_group(pid, Duration::from_millis(250)).await;
        }
        self.guard.disarm();
        let Some(secret) = self.secret.as_deref() else {
            let plain = strip_ansi(&self.output);
            if let Some(error) = super::authorization_error(PROVIDER, &plain) {
                return Err(error);
            }
            return Err(failed(
                FailureReason::AuthorizationFailed,
                "OpenCode closed before accepting an API key.",
            ));
        };
        let Some(status) = status else {
            return Err(AuthError::Timeout(
                "opencode API key sign-in did not finish".into(),
            ));
        };
        if !status.success() {
            let plain = strip_ansi(&redact(&self.output, secret));
            return Err(super::login_failed(PROVIDER, &plain));
        }
        verify_stored(&self.ctx, Duration::from_secs(15), CredentialType::ApiKey).await
    }
}

#[async_trait]
impl ActiveLogin for KeyLogin {
    fn challenge(&self) -> &AuthChallenge {
        &self.challenge
    }

    async fn run(
        mut self: Box<Self>,
        mut commands: mpsc::Receiver<LoginCommand>,
    ) -> Result<AccountInfo> {
        loop {
            let mut chunk = String::new();
            let step = tokio::select! {
                command = commands.recv() => KeyStep::Command(command),
                read = self.term.read(&mut chunk) => KeyStep::Output(read),
            };
            match step {
                KeyStep::Command(Some(LoginCommand::Submit { input, reply })) => {
                    let result = self.handle_submit(&input).await;
                    let _ = reply.send(result);
                }
                KeyStep::Command(Some(LoginCommand::Cancel { reply })) => {
                    let _ = reply.send(Ok(()));
                    self.stop().await;
                    return Err(AuthError::Cancelled);
                }
                KeyStep::Command(None) => {
                    self.stop().await;
                    return Err(AuthError::Cancelled);
                }
                KeyStep::Output(Ok(true)) => push_login_output(&mut self.output, &chunk),
                KeyStep::Output(Ok(false)) => return self.finish().await,
                KeyStep::Output(Err(error)) => {
                    self.stop().await;
                    return Err(error);
                }
            }
        }
    }
}

async fn start_key(
    ctx: &ProviderContext,
    dir: NeutralDir,
    limit: Duration,
) -> Result<Box<dyn ActiveLogin>> {
    let mut cmd = Command::new(&ctx.binary);
    cmd.args([
        "auth",
        "login",
        "opencode",
        "--method",
        "key",
        "--standalone",
    ])
    .current_dir(dir.path())
    .kill_on_drop(true);
    ctx.apply_env(&mut cmd);
    let (term, mut child) =
        super::terminal::Terminal::spawn(cmd, PROVIDER, super::terminal::StdinMode::Pty)
            .map_err(|error| launch_failed(PROVIDER, error))?;
    let pid = child.id();
    let mut guard = GroupGuard::new(pid);
    let deadline = Instant::now() + limit;
    let mut output = String::new();
    loop {
        let mut chunk = String::new();
        let step = tokio::select! {
            read = term.read(&mut chunk) => Some(read),
            _ = sleep(Duration::from_millis(20)) => None,
            _ = tokio::time::sleep_until(deadline) => {
                stop_child_and_group(&mut child, &mut guard).await;
                return Err(AuthError::Timeout("opencode API key prompt".into()));
            }
        };
        if let Some(read) = step {
            match read {
                Ok(true) => push_login_output(&mut output, &chunk),
                Ok(false) => {
                    stop_child_and_group(&mut child, &mut guard).await;
                    return Err(failed(
                        FailureReason::CommandFailed,
                        "OpenCode closed before showing its API key prompt. Check the installed version and try again.",
                    ));
                }
                Err(error) => {
                    stop_child_and_group(&mut child, &mut guard).await;
                    return Err(error);
                }
            }
        }
        if prompt_ready(&output, term.echo_disabled()) {
            break;
        }
        if let Some(status) = child.try_wait()? {
            stop_group_only(&mut guard).await;
            if !status.success() {
                return Err(super::login_failed(PROVIDER, &strip_ansi(&output)));
            }
            return Err(failed(
                FailureReason::AuthorizationFailed,
                "OpenCode closed before showing its API key prompt.",
            ));
        }
    }
    let challenge = AuthChallenge {
        auth_url: CONSOLE_URL.into(),
        user_code: None,
        expected_input: ExpectedInput {
            kind: ExpectedInputKind::Secret,
            required: true,
            prompt: "Create an API key in the OpenCode console, then submit it with `agent-auth session submit <id> --input-stdin`.".into(),
        },
        callback_origin: None,
    };
    Ok(Box::new(KeyLogin {
        ctx: ctx.clone(),
        term,
        child,
        guard,
        challenge,
        output,
        submitted: false,
        secret: None,
        _dir: dir,
    }))
}

#[async_trait]
impl ProviderAdapter for OpenCodeProvider {
    fn id(&self) -> &'static str {
        PROVIDER
    }

    fn binary_name(&self) -> &'static str {
        PROVIDER
    }

    fn default_method(&self) -> AuthMethod {
        AuthMethod::Device
    }

    fn supported_methods(&self) -> &'static [AuthMethod] {
        &[AuthMethod::Device, AuthMethod::ApiKey]
    }

    fn supports_usage(&self) -> bool {
        true
    }

    fn supports_logout(&self) -> bool {
        true
    }

    async fn status(&self, ctx: &ProviderContext, limit: Duration) -> Result<ProviderStatusReport> {
        status_report(ctx, limit).await
    }

    async fn usage(&self, ctx: &ProviderContext, limit: Duration) -> Result<ProviderUsageReport> {
        usage_report(ctx, limit).await
    }

    async fn logout(&self, ctx: &ProviderContext, limit: Duration) -> Result<()> {
        logout_impl(ctx, limit).await
    }

    async fn start_session(
        &self,
        method: AuthMethod,
        ctx: &ProviderContext,
        start_timeout: Duration,
    ) -> Result<Box<dyn ActiveLogin>> {
        let dir = NeutralDir::new(ctx)?;
        ensure_v2(ctx, dir.path(), start_timeout).await?;
        match method {
            AuthMethod::Device => start_device(ctx, dir, start_timeout).await,
            AuthMethod::ApiKey => start_key(ctx, dir, start_timeout).await,
            other => Err(AuthError::UnsupportedMethod {
                provider: PROVIDER.into(),
                method: other.to_string(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn challenge_output(url: &str, code: &str) -> String {
        format!("\x1b[?25l●  Enter code: {code}\n●  {url}\n")
    }

    #[test]
    fn parses_versions_and_emails() {
        assert_eq!(major_version("opencode v2.7.0\n"), Some(2));
        assert_eq!(major_version("1.9.1"), Some(1));
        assert_eq!(major_version("unknown"), None);
        assert!(email_like("user@example.test"));
        assert!(!email_like("OpenCode account"));
        assert!(!email_like("user@example"));
        assert!(!email_like("a b@example.test"));
    }

    #[test]
    fn parses_device_challenge_from_noisy_output() {
        let challenge = parse_device_challenge(&challenge_output(
            "https://opencode.ai/console/device?user_code=ABCD-EFGH&client_id=opencode-cli",
            "ABCD-EFGH",
        ))
        .unwrap();
        assert_eq!(challenge.user_code.as_deref(), Some("ABCD-EFGH"));
        assert_eq!(challenge.expected_input.kind, ExpectedInputKind::None);
        assert!(challenge.auth_url.contains("client_id=opencode-cli"));
        assert!(
            parse_device_challenge(&challenge_output(
                "https://opencode.ai/console/device?user_code=WXYZ-1234",
                "ABCD-EFGH",
            ))
            .is_none()
        );
        assert!(
            parse_device_challenge(&challenge_output("http://opencode.ai/device", "ABCD-EFGH"))
                .is_none()
        );
        assert!(parse_device_challenge("Enter code: ABCD-EFGH").is_none());
    }

    #[test]
    fn parses_stored_environment_and_needs_auth_status() {
        let stored = json!([{
            "id": "opencode",
            "connections": [
                {"type": "env", "name": "OPENCODE_API_KEY"},
                {"type": "credential", "id": "cred_1", "label": "user@example.test", "method": "oauth"},
                {"type": "credential", "id": "cred_2", "label": "second@example.test", "method": "key"}
            ]
        }]);
        let report = parse_status(&stored).unwrap();
        assert_eq!(report.status, ProviderAuthState::Authenticated);
        let account = report.account.unwrap();
        assert_eq!(account.credential_type, CredentialType::Oauth);
        assert_eq!(account.email.as_deref(), Some("user@example.test"));
        assert_eq!(
            account.identity,
            Some(crate::protocol::AccountIdentity::Email(
                "user@example.test".into()
            ))
        );

        let key = json!([{"id":"opencode","connections":[{"type":"credential","id":"cred_key","label":"Service account","method":"key"}]}]);
        let report = parse_status(&key).unwrap();
        let account = report.account.unwrap();
        assert_eq!(account.credential_type, CredentialType::ApiKey);
        assert!(account.identity.is_none());

        let env =
            json!([{"id":"opencode","connections":[{"type":"env","name":"OPENCODE_API_KEY"}]}]);
        let report = parse_status(&env).unwrap();
        assert_eq!(report.status, ProviderAuthState::Authenticated);
        assert_eq!(
            report.account.unwrap().credential_type,
            CredentialType::EnvironmentToken
        );

        let needs = json!([{"id":"opencode","connections":[{"type":"credential","id":"cred_1","label":"user@example.test","method":"oauth","status":{"status":"needs_auth","message":"The sign-in expired"}}]}]);
        let report = parse_status(&needs).unwrap();
        assert_eq!(report.status, ProviderAuthState::Unauthenticated);
        assert_eq!(report.error.unwrap().message, "The sign-in expired");

        let missing = json!([]);
        assert_eq!(
            parse_status(&missing).unwrap().status,
            ProviderAuthState::Unauthenticated
        );
        assert!(parse_status(&json!({})).is_err());
        assert!(
            parse_status(
                &json!([{"id":"opencode","connections":[{"type":"credential","method":"oauth"}]}])
            )
            .is_err()
        );
    }

    #[test]
    fn maps_go_meters_budgets_and_null_usage() {
        let value = json!({
            "workspace": {"id":"ws","name":"Acme"},
            "go": {
                "rolling": {"percent": 25.0, "limited": false, "resetsAt": 1795400000000_i64},
                "weekly": {"percent": 90.0, "limited": true, "resetsAt": 1795400000000_i64},
                "monthly": {"percent": 50.0, "limited": false}
            },
            "budgets": [
                {"id":"budget_1","limit":10.0,"spent":12.0,"scope":"models","per":"month","resetsAt":1795400000000_i64},
                {"id":"budget_2","limit":0.0,"spent":1.0,"scope":"all"}
            ]
        });
        let report = parse_usage(&value).unwrap();
        assert_eq!(report.status, ProviderUsageState::Available);
        assert_eq!(report.plan.as_deref(), Some("Acme"));
        assert_eq!(report.buckets.len(), 5);
        let rolling = &report.buckets[0];
        assert_eq!(rolling.window.as_deref(), Some("5-hour"));
        assert_eq!(rolling.used_fraction, Some(0.25));
        assert_eq!(rolling.remaining_fraction, Some(0.75));
        assert!(rolling.reset_time.is_some());
        let weekly = &report.buckets[1];
        assert_eq!(weekly.used_fraction, Some(1.0));
        assert_eq!(weekly.remaining_fraction, Some(0.0));
        let budget = &report.buckets[3];
        assert_eq!(budget.group.as_deref(), Some("OpenCode Console"));
        assert!(budget.label.as_deref().unwrap().contains("budget_1"));
        assert_eq!(budget.used_fraction, Some(1.0));
        assert_eq!(budget.remaining_fraction, Some(0.0));
        assert_eq!(report.buckets[4].used_fraction, None);

        assert_eq!(
            parse_usage(&Value::Null).unwrap().status,
            ProviderUsageState::Unavailable
        );
        assert_eq!(
            parse_usage(&json!({"budgets":[]})).unwrap().status,
            ProviderUsageState::Unavailable
        );
        assert!(parse_usage(&json!([])).is_err());
    }

    #[test]
    fn secret_validation_prompt_and_redaction() {
        assert_eq!(
            secret_value("  key with spaces  ").unwrap(),
            "  key with spaces  "
        );
        assert!(secret_value("").is_err());
        assert!(secret_value("   ").is_err());
        assert!(secret_value("key\nvalue").is_err());
        assert!(secret_value("key\tvalue").is_err());
        assert!(!prompt_ready("◆ API key (service account)", false));
        assert!(prompt_ready("\x1b[?25l◆ API key (service account)", true));
        assert_eq!(
            redact("key SECRET failed SECRET", "SECRET"),
            "key [redacted] failed [redacted]"
        );
        assert_eq!(redact("plain", ""), "plain");
    }
}

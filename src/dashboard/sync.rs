//! Portable credential export/import and owner-backed short-lived leasing for fleet sync.
//!
//! Credentials flow only over the authenticated hub<->machine WebSocket (`HubMessage`) and are
//! never written to hub disk or logs. Rotating providers (`aws`, `claude`, `gh`, `vercel`) export only short-lived
//! access credentials; the source machine retains its refresh token and renews targets centrally.
use crate::{
    error::{AuthError, Result},
    protocol::{
        CredentialType, ErrorDetail, ProviderAccount, ProviderAuthState, ProviderStatusReport,
    },
    providers::{
        ProviderAdapter, ProviderContext, ProviderRegistry,
        gh::GhProvider,
        tools::{Tool, aws},
    },
};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncMode {
    #[default]
    None,
    Portable,
    Lease,
}

pub fn sync_mode(provider: &str) -> SyncMode {
    match provider {
        "airlift" | "amp" | "android-fleet" | "docker" | "fly" | "npm" => SyncMode::Portable,
        "aws" | "claude" | "gh" | "vercel" => SyncMode::Lease,
        _ => SyncMode::None,
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct CredentialBundle {
    pub provider: String,
    pub mode: SyncMode,
    pub payload: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
}

impl std::fmt::Debug for CredentialBundle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CredentialBundle")
            .field("provider", &self.provider)
            .field("mode", &self.mode)
            .field("expires_at", &self.expires_at)
            .field("payload", &"[redacted]")
            .finish()
    }
}

#[derive(Deserialize, Serialize)]
struct LeaseMarker {
    group: String,
    digest: [u8; 32],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    login: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default_profile_digest: Option<[u8; 32]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    github_renewal: Option<GitHubRenewal>,
}

#[derive(Deserialize, Serialize)]
struct GitHubRenewal {
    digest: [u8; 32],
    restore_login: Option<String>,
}

impl LeaseMarker {
    fn matches(&self, content: &[u8]) -> bool {
        match self.default_profile_digest {
            Some(expected) => aws_default_digest(content) == Some(expected),
            None => digest(content) == self.digest,
        }
    }
}

fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|err| err.error)?;
    Ok(())
}

fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn bad(msg: impl Into<String>) -> AuthError {
    AuthError::InvalidInput(msg.into())
}

fn req_str<'a>(val: &'a Value, key: &str) -> Result<&'a str> {
    if let Some(s) = val
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && !s.contains('\n'))
    {
        return Ok(s);
    }
    Err(bad(format!("missing or invalid {key}")))
}

fn resolve_home(home: Option<&Path>) -> Result<PathBuf> {
    if let Some(h) = home.map(Path::to_path_buf).or_else(dirs::home_dir) {
        return Ok(h);
    }
    Err(bad("cannot locate home directory"))
}

fn home_dir(ctx: &ProviderContext) -> Result<PathBuf> {
    resolve_home(ctx.home.as_deref())
}

/// `home` is the configured provider home; without one, the process environment applies.
fn xdg_dir(home: Option<&Path>, var: &str, fallback_rel: &str) -> Result<PathBuf> {
    if home.is_none()
        && let Some(val) = std::env::var_os(var)
    {
        let p = PathBuf::from(val);
        if p.is_absolute() {
            return Ok(p);
        }
    }
    Ok(resolve_home(home)?.join(fallback_rel))
}

/// Some tokens carry no expiry. The hub looks again this often in case the source signs in anew.
const NO_EXPIRY_RECHECK_SECS: i64 = 24 * 60 * 60;

fn lease_marker_path(home: &Path, provider: &str) -> PathBuf {
    home.join(".config/agent-auth/leases")
        .join(format!("{provider}.json"))
}

fn read_marker(home: &Path, provider: &str) -> Option<LeaseMarker> {
    let data = fs::read(lease_marker_path(home, provider)).ok()?;
    serde_json::from_slice(&data).ok()
}

fn write_marker(
    home: &Path,
    provider: &str,
    group: &str,
    content: &[u8],
    session_expires_at: Option<i64>,
) -> Result<()> {
    let path = lease_marker_path(home, provider);
    let body = serde_json::to_vec(&LeaseMarker {
        group: group.to_owned(),
        digest: digest(content),
        session_expires_at,
        host: None,
        login: None,
        default_profile_digest: if provider == "aws" {
            aws_default_digest(content)
        } else {
            None
        },
        github_renewal: None,
    })?;
    save(&path, &body)
}

/// What a lease marker covers. For Claude and Vercel that is only the token, because their CLIs
/// rewrite the rest of the file with MCP sign-ins and account names.
fn leased_content(provider: &str, home: Option<&Path>) -> Option<Vec<u8>> {
    match provider {
        "aws" => fs::read(resolve_home(home).ok()?.join(".aws/credentials")).ok(),
        "claude" => {
            let path = resolve_home(home).ok()?.join(".claude/.credentials.json");
            let data: Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
            claude_token(data.get("claudeAiOauth")?)
        }
        "vercel" => {
            let data: Value =
                serde_json::from_slice(&fs::read(vercel_dir(home).ok()?.join("auth.json")).ok()?)
                    .ok()?;
            Some(data.get("token")?.as_str()?.as_bytes().to_vec())
        }
        _ => None,
    }
}

fn claude_token(oauth: &Value) -> Option<Vec<u8>> {
    Some(oauth.get("accessToken")?.as_str()?.as_bytes().to_vec())
}

/// Whether the provider's current credential is one a lease installed. `home` is the configured
/// provider home, if any.
pub fn is_lease_managed(provider: &str, home: Option<&Path>) -> bool {
    let marker = resolve_home(home)
        .ok()
        .and_then(|dir| read_marker(&dir, provider));
    marker.is_some_and(|marker| match provider {
        // Only the GitHub CLI can read its keyring. `settle_gh_lease` verifies the stored owner.
        "gh" => true,
        _ => leased_content(provider, home).is_some_and(|bytes| marker.matches(&bytes)),
    })
}

/// The GitHub badge describes the selected account. An inactive account can retain its lease.
pub(super) fn is_active_gh_lease(
    home: Option<&Path>,
    report: Option<&ProviderStatusReport>,
) -> bool {
    let marker = resolve_home(home)
        .ok()
        .and_then(|home| read_marker(&home, "gh"));
    let account = report.and_then(|report| report.account.as_ref());
    marker.zip(account).is_some_and(|(marker, account)| {
        account.credential_type != CredentialType::EnvironmentToken
            && marker
                .login
                .zip(account.login.as_deref())
                .is_some_and(|(leased, login)| leased.eq_ignore_ascii_case(login))
            && account.host.as_deref().is_some_and(|host| {
                marker
                    .host
                    .unwrap_or_else(gh_host)
                    .eq_ignore_ascii_case(host)
            })
    })
}

const GH_LEASE_TIMEOUT: Duration = Duration::from_secs(5);
const IMPORT_CHECK_TIMEOUT: Duration = Duration::from_secs(15);
pub(super) const GH_LEASE_EXISTS: &str = "github_lease_exists";
pub(super) const LEASE_DELIVERY_UNCONFIRMED: &str = "lease_delivery_unconfirmed";
pub(super) const LEASE_CONFIRMATION_MESSAGE: &str =
    "Delivery unconfirmed. The hub will check whether the target installed the lease.";

/// Old markers can be matched to a native account by their credential digest.
async fn gh_lease_owner<'a>(
    ctx: &ProviderContext,
    host: &str,
    marker: &LeaseMarker,
    accounts: &'a [ProviderAccount],
) -> Result<Option<(&'a ProviderAccount, [u8; 32])>> {
    let mut token_error = None;
    for account in accounts {
        if marker
            .login
            .as_deref()
            .is_some_and(|login| !login.eq_ignore_ascii_case(&account.id))
            || account.account.credential_type == CredentialType::EnvironmentToken
        {
            continue;
        }
        match gh_token(ctx, host, Some(&account.id), false).await {
            Ok(token) => {
                let current = digest(token.as_bytes());
                if current == marker.digest
                    || marker
                        .github_renewal
                        .as_ref()
                        .is_some_and(|renewal| current == renewal.digest)
                {
                    return Ok(Some((account, current)));
                }
            }
            Err(error) => token_error = Some(error),
        }
    }
    if let Some(error) = token_error {
        return Err(error);
    }
    // An environment credential can hide the real active account from native status.
    if accounts
        .iter()
        .any(|account| account.account.credential_type == CredentialType::EnvironmentToken)
    {
        return Err(bad(
            "GitHub account ownership cannot be checked under an environment token",
        ));
    }
    Ok(None)
}

/// Forget a lease when its credential is removed or replaced, even while another account is active.
pub(crate) async fn settle_gh_lease(ctx: &ProviderContext, status: ProviderAuthState) {
    let Ok(home) = home_dir(ctx) else { return };
    let Some(mut marker) = read_marker(&home, "gh") else {
        return;
    };
    if !matches!(
        status,
        ProviderAuthState::Authenticated | ProviderAuthState::Unauthenticated
    ) {
        return;
    }
    let host = marker.host.clone().unwrap_or_else(gh_host);
    let path = lease_marker_path(&home, "gh");
    let _ = timeout(GH_LEASE_TIMEOUT, async {
        let report = GhProvider::status_on_host(ctx, &host, GH_LEASE_TIMEOUT).await?;
        match gh_lease_owner(ctx, &host, &marker, &report.accounts).await? {
            Some((owner, _)) if marker.login.is_none() => {
                marker.login = Some(owner.id.clone());
                marker.host = Some(host);
                save(&path, &serde_json::to_vec(&marker)?)?;
            }
            Some(_) => {}
            None => {
                let _ = fs::remove_file(&path);
            }
        }
        Result::Ok(())
    })
    .await;
}

pub(crate) fn aws_lease_session_expires_at(home: &Path) -> Option<i64> {
    is_lease_managed("aws", Some(home))
        .then(|| read_marker(home, "aws"))??
        .session_expires_at
}

/// An explicit native selection supersedes any switch-back left by a failed renewal.
pub(crate) fn clear_gh_lease_restoration(ctx: &ProviderContext, host: &str) -> Result<()> {
    let home = home_dir(ctx)?;
    let Some(mut marker) = read_marker(&home, "gh") else {
        return Ok(());
    };
    if marker
        .host
        .as_ref()
        .is_some_and(|name| name.eq_ignore_ascii_case(host))
        && let Some(renewal) = marker.github_renewal.as_mut()
        && renewal.restore_login.take().is_some()
    {
        save(
            &lease_marker_path(&home, "gh"),
            &serde_json::to_vec(&marker)?,
        )?;
    }
    Ok(())
}

/// Upgrade a legacy whole-file digest while it still proves ownership of the default profile.
pub(crate) fn scope_aws_lease_to_default(ctx: &ProviderContext) -> Result<()> {
    let home = home_dir(ctx)?;
    let creds_path = home.join(".aws/credentials");
    if crate::providers::tools::aws::credentials_path(ctx).as_deref() != Some(&creds_path) {
        return Ok(());
    }
    if let Some(mut marker) = read_marker(&home, "aws")
        && marker.default_profile_digest.is_none()
        && let Ok(content) = fs::read(creds_path)
        && marker.matches(&content)
        && let Some(scoped) = aws_default_digest(&content)
    {
        marker.default_profile_digest = Some(scoped);
        save(
            &lease_marker_path(&home, "aws"),
            &serde_json::to_vec(&marker)?,
        )?;
    }
    Ok(())
}

pub(crate) fn clear_aws_lease(ctx: &ProviderContext) -> Result<()> {
    let home = home_dir(ctx)?;
    let creds_path = home.join(".aws/credentials");
    // A fleet lease only owns the default profile in the standard credentials file.
    if !crate::providers::tools::aws::uses_default_profile(ctx)
        || crate::providers::tools::aws::credentials_path(ctx).as_deref() != Some(&creds_path)
    {
        return Ok(());
    }
    if !is_lease_managed("aws", ctx.home.as_deref()) {
        return Ok(());
    }
    if let Ok(existing) = fs::read_to_string(&creds_path) {
        let stripped = strip_ini_default(&existing);
        if stripped.trim().is_empty() {
            let _ = fs::remove_file(&creds_path);
        } else {
            save(&creds_path, stripped.as_bytes())?;
        }
    }
    let _ = fs::remove_file(lease_marker_path(&home, "aws"));
    Ok(())
}

/// Whether a renewal for `group` may replace `current`, the credential on this machine.
fn may_renew(
    ctx: &ProviderContext,
    provider: &str,
    group: Option<&str>,
    current: Option<&[u8]>,
) -> Result<bool> {
    let marker = read_marker(&home_dir(ctx)?, provider);
    Ok(marker.is_some_and(|marker| {
        Some(marker.group.as_str()) == group && current.is_some_and(|bytes| marker.matches(bytes))
    }))
}

fn cmd_for(ctx: &ProviderContext) -> Command {
    let mut cmd = Command::new(&ctx.binary);
    ctx.apply_env(&mut cmd);
    cmd.kill_on_drop(true).env("NO_COLOR", "1");
    cmd
}

async fn run_capture(mut cmd: Command, stdin_data: Option<&str>) -> Result<String> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    if stdin_data.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Err(bad(format!("failed to run provider CLI: {e}"))),
    };
    if let Some(input) = stdin_data
        && let Some(mut stdin) = child.stdin.take()
    {
        let _ = stdin.write_all(input.as_bytes()).await;
        let _ = stdin.shutdown().await;
    }
    let out = match timeout(Duration::from_secs(20), child.wait_with_output()).await {
        Ok(Ok(o)) => o,
        Ok(Err(e)) => return Err(bad(format!("provider CLI failed: {e}"))),
        Err(_) => return Err(bad("provider CLI timed out")),
    };
    if !out.status.success() {
        return Err(bad(format!(
            "provider CLI exited with status {}",
            out.status.code().unwrap_or(-1)
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

// ---------- Export ----------

pub async fn export_credential(provider: &str, ctx: &ProviderContext) -> Result<CredentialBundle> {
    if sync_mode(provider) == SyncMode::None {
        return Err(bad(format!("{provider} does not support credential sync")));
    }
    if ctx.account.is_some() {
        return Err(bad("credential sync uses the native active account"));
    }
    let adapter = ProviderRegistry::new().get(provider)?;
    let verified = if adapter.supports_accounts() {
        let report = adapter.status(ctx, Duration::from_secs(15)).await.ok();
        let report = report.filter(|report| {
            report.status == ProviderAuthState::Authenticated
                && matches!(report.accounts.as_slice(), [account] if account.active)
                && report.account.as_ref().is_some_and(|account| {
                    account.credential_type != CredentialType::EnvironmentToken
                        && (provider != "airlift"
                            || account.profile.as_deref() == Some(report.accounts[0].id.as_str()))
                })
        });
        let Some(report) = report else {
            return Err(bad(
                "source must have exactly one verified account to export credentials",
            ));
        };
        report.accounts.into_iter().next()
    } else {
        None
    };
    export_verified_credential(provider, ctx, verified.as_ref()).await
}

async fn export_verified_credential(
    provider: &str,
    ctx: &ProviderContext,
    verified: Option<&ProviderAccount>,
) -> Result<CredentialBundle> {
    match provider {
        "airlift" => export_airlift(ctx, verified.map(|account| account.id.as_str())),
        "android-fleet" => export_android_fleet(ctx),
        "gh" => export_gh(ctx, verified).await,
        "amp" => export_amp(ctx, verified),
        "npm" => export_npm(ctx),
        "vercel" => export_vercel(ctx).await,
        "fly" => export_fly(ctx),
        "docker" => export_docker(ctx).await,
        "aws" => export_aws(ctx).await,
        "claude" => export_claude(ctx).await,
        _ => Err(AuthError::InvalidInput(format!(
            "{provider} does not support credential sync"
        ))),
    }
}

fn gh_host() -> String {
    std::env::var("GH_HOST")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "github.com".to_owned())
}

/// The CLI renews an expiring token that is close to its end before it prints it.
async fn gh_token(
    ctx: &ProviderContext,
    host: &str,
    login: Option<&str>,
    refresh: bool,
) -> Result<String> {
    let mut cmd = cmd_for(ctx);
    cmd.args(["auth", "token", "--hostname", host]);
    if let Some(login) = login {
        cmd.args(["--user", login]);
    }
    if !refresh {
        cmd.arg("--no-refresh");
    }
    Ok(run_capture(cmd, None).await?.trim().to_owned())
}

async fn export_gh(
    ctx: &ProviderContext,
    verified: Option<&ProviderAccount>,
) -> Result<CredentialBundle> {
    let account = verified.ok_or_else(|| bad("no verified GitHub account"))?;
    let host = account
        .account
        .host
        .as_deref()
        .ok_or_else(|| bad("no verified GitHub host"))?;
    let login = &account.id;
    let token = gh_token(ctx, host, Some(login), true).await?;
    if token.is_empty() {
        return Err(AuthError::InvalidInput("no GitHub CLI token found".into()));
    }
    let mut cmd = cmd_for(ctx);
    cmd.args([
        "auth",
        "status",
        "--hostname",
        host,
        "--active",
        "--json",
        "hosts",
        "--no-refresh",
    ]);
    let status: Value = serde_json::from_str(&run_capture(cmd, None).await?)?;
    let entry = &status["hosts"][host][0];
    if entry["state"] != "success"
        || entry["login"]
            .as_str()
            .is_none_or(|name| !name.eq_ignore_ascii_case(login))
    {
        return Err(bad(
            "GitHub no longer reports the verified account as active",
        ));
    }
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let expires_at = match entry["tokenExpiresAt"].as_str() {
        Some(text) => match OffsetDateTime::parse(text, &Rfc3339) {
            Ok(exp) if exp.unix_timestamp() > now => exp.unix_timestamp(),
            _ => return Err(bad("GitHub access token is expired")),
        },
        None => now + NO_EXPIRY_RECHECK_SECS,
    };
    Ok(CredentialBundle {
        provider: "gh".into(),
        mode: SyncMode::Lease,
        payload: json!({ "host": host, "login": login, "token": token }),
        expires_at: Some(expires_at),
    })
}

fn amp_env(ctx: &ProviderContext, name: &str) -> Option<String> {
    ctx.extra_env
        .get(name)
        .cloned()
        .or_else(|| std::env::var(name).ok())
        .filter(|value| !value.is_empty())
}

fn amp_dir(ctx: &ProviderContext, var: &str, fallback: &str) -> Result<PathBuf> {
    if let Some(dir) = ctx.extra_env.get(var).map(PathBuf::from)
        && dir.is_absolute()
    {
        return Ok(dir.join("amp"));
    }
    Ok(xdg_dir(ctx.home.as_deref(), var, fallback)?.join("amp"))
}

fn amp_secrets_path(ctx: &ProviderContext) -> Result<PathBuf> {
    Ok(amp_dir(ctx, "XDG_DATA_HOME", ".local/share")?.join("secrets.json"))
}

fn amp_key_slot(ctx: &ProviderContext) -> Result<String> {
    let server = match amp_env(ctx, "AMP_URL") {
        Some(server) => server,
        None => {
            let path = match amp_env(ctx, "AMP_SETTINGS_FILE") {
                Some(path) => PathBuf::from(path),
                None => amp_dir(ctx, "XDG_CONFIG_HOME", ".config")?.join("settings.json"),
            };
            let settings: Value = match fs::read(&path) {
                Ok(raw) => serde_json::from_slice(&raw)?,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Value::Null,
                Err(err) => return Err(err.into()),
            };
            settings["amp.url"]
                .as_str()
                .unwrap_or("https://ampcode.com/")
                .into()
        }
    };
    let invalid = || bad("invalid Amp server URL");
    let url = url::Url::parse(&server).map_err(|_| invalid())?;
    if !matches!(url.scheme(), "https" | "http")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || server.chars().any(char::is_whitespace)
    {
        return Err(invalid());
    }
    // The native store uses the exact configured URL, including its trailing slash.
    Ok(format!("apiKey@{server}"))
}

fn amp_key_id(key: &str) -> String {
    // The native account list identifies a stored legacy API key by this fingerprint.
    use std::fmt::Write as _;

    let mut id = String::from("credential:");
    for byte in digest(key.as_bytes()) {
        let _ = write!(id, "{byte:02x}");
    }
    id
}

fn export_amp(
    ctx: &ProviderContext,
    verified: Option<&ProviderAccount>,
) -> Result<CredentialBundle> {
    let unverified = || bad("no file-backed Amp API key for the verified account");
    let account = verified
        .filter(|row| row.id.starts_with("credential:"))
        .ok_or_else(unverified)?;
    if amp_env(ctx, "AMP_API_KEY").is_some() {
        return Err(unverified());
    }
    let slot = amp_key_slot(ctx)?;
    let raw = fs::read(amp_secrets_path(ctx)?).map_err(|_| unverified())?;
    let data: Value = serde_json::from_slice(&raw)?;
    let key = req_str(&data, &slot).map_err(|_| unverified())?;
    if amp_key_id(key) != account.id {
        return Err(unverified());
    }
    Ok(CredentialBundle {
        provider: "amp".into(),
        mode: SyncMode::Portable,
        payload: json!({ "secrets": { (slot): key } }),
        expires_at: None,
    })
}

fn export_npm(ctx: &ProviderContext) -> Result<CredentialBundle> {
    let path = home_dir(ctx)?.join(".npmrc");
    let Ok(text) = fs::read_to_string(&path) else {
        return Err(bad("no npm credentials found"));
    };
    let lines: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|line| {
            !line.starts_with('#') && !line.starts_with(';') && line.contains(":_authToken=")
        })
        .map(ToOwned::to_owned)
        .collect();
    if lines.is_empty() {
        return Err(bad("no npm auth tokens found in .npmrc"));
    }
    Ok(CredentialBundle {
        provider: "npm".into(),
        mode: SyncMode::Portable,
        payload: json!({ "lines": lines }),
        expires_at: None,
    })
}

fn vercel_dir(home: Option<&Path>) -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        Ok(resolve_home(home)?.join("Library/Application Support/com.vercel.cli"))
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(xdg_dir(home, "XDG_DATA_HOME", ".local/share")?.join("com.vercel.cli"))
    }
}

async fn export_vercel(ctx: &ProviderContext) -> Result<CredentialBundle> {
    // The CLI renews an expired token when it runs. Check the saved login, not an override.
    let mut cmd = cmd_for(ctx);
    cmd.arg("whoami").env("CI", "1").env_remove("VERCEL_TOKEN");
    run_capture(cmd, None).await?;

    let dir = vercel_dir(ctx.home.as_deref())?;
    let read = |name: &str| -> Option<Value> {
        serde_json::from_slice(&fs::read(dir.join(name)).ok()?).ok()
    };
    if read("config.json").is_some_and(|config| config["dpopLogin"] == true) {
        return Err(bad(
            "this Vercel sign-in is bound to its machine and cannot be shared",
        ));
    }
    let Some(auth) = read("auth.json") else {
        return Err(bad("no Vercel file credentials found on source host"));
    };
    let token = req_str(&auth, "token")?;
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let expires_at = match auth.get("expiresAt").and_then(Value::as_i64) {
        Some(exp) if exp <= now => return Err(bad("Vercel access token is expired")),
        Some(exp) => exp,
        None => now + NO_EXPIRY_RECHECK_SECS,
    };
    Ok(CredentialBundle {
        provider: "vercel".into(),
        mode: SyncMode::Lease,
        payload: json!({ "token": token }),
        expires_at: Some(expires_at),
    })
}

/// Top-level scalar from the Fly.io config, without its quotes.
fn fly_value(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let rest = line.strip_prefix(key)?.strip_prefix(':')?.trim();
        let unquoted = rest.trim_matches(|c| c == '"' || c == '\'');
        (!unquoted.is_empty()).then(|| unquoted.to_owned())
    })
}

fn airlift_config_path(ctx: &ProviderContext) -> Result<PathBuf> {
    if let Some(val) = ctx.extra_env.get("AIRLIFT_CONFIG") {
        return Ok(PathBuf::from(val));
    }
    if ctx.home.is_none()
        && let Some(val) = std::env::var_os("AIRLIFT_CONFIG")
    {
        let p = PathBuf::from(val);
        if p.is_absolute() {
            return Ok(p);
        }
    }
    #[cfg(target_os = "macos")]
    {
        Ok(home_dir(ctx)?.join("Library/Application Support/airlift/config.toml"))
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(xdg_dir(ctx.home.as_deref(), "XDG_CONFIG_HOME", ".config")?.join("airlift/config.toml"))
    }
}

#[derive(Default, Deserialize)]
struct AirliftConfig {
    #[serde(default)]
    default_profile: String,
    #[serde(default)]
    profiles: std::collections::BTreeMap<String, AirliftProfile>,
}

/// Profile names in the Airlift configuration.
pub(crate) fn airlift_profiles(ctx: &ProviderContext) -> Result<Vec<String>> {
    let Ok(path) = airlift_config_path(ctx) else {
        return Ok(Vec::new());
    };
    let Ok(text) = fs::read_to_string(path) else {
        return Ok(Vec::new());
    };
    let cfg: AirliftConfig = toml::from_str(&text).map_err(|_| bad("invalid Airlift config"))?;
    Ok(cfg.profiles.into_keys().collect())
}

fn airlift_env(ctx: &ProviderContext, key: &str) -> Option<String> {
    ctx.extra_env
        .get(key)
        .cloned()
        .or_else(|| std::env::var(key).ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn airlift_active_profile(ctx: &ProviderContext, cfg: &AirliftConfig) -> String {
    airlift_env(ctx, "AIRLIFT_PROFILE").unwrap_or_else(|| {
        if cfg.default_profile.is_empty() {
            "default".to_owned()
        } else {
            cfg.default_profile.clone()
        }
    })
}

#[derive(Clone, Default, Deserialize)]
struct AirliftProfile {
    #[serde(default)]
    api_url: String,
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    org: Option<String>,
    #[serde(default)]
    ca_cert: Option<String>,
    #[serde(default)]
    insecure_skip_verify: bool,
}

fn export_airlift(
    ctx: &ProviderContext,
    verified_profile: Option<&str>,
) -> Result<CredentialBundle> {
    let path = airlift_config_path(ctx)?;
    let Ok(text) = fs::read_to_string(&path) else {
        return Err(bad("no Airlift credentials found"));
    };
    let cfg: AirliftConfig = toml::from_str(&text).map_err(|_| bad("invalid Airlift config"))?;
    let active = airlift_active_profile(ctx, &cfg);
    if verified_profile.is_some_and(|profile| profile != active) {
        return Err(bad(
            "Airlift active profile changed during credential export",
        ));
    }
    let Some(profile) = cfg.profiles.get(&active) else {
        return Err(bad("no Airlift profile found"));
    };
    let api_url = profile.api_url.trim();
    if api_url.is_empty() {
        return Err(bad("Airlift profile has no api_url"));
    }
    let Some(token) = profile
        .token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err(bad("no Airlift token found"));
    };
    let mut payload = json!({
        "profile": active,
        "api_url": api_url,
        "token": token,
    });
    if let Some(org) = profile
        .org
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        payload["org"] = json!(org);
    }
    Ok(CredentialBundle {
        provider: "airlift".into(),
        mode: SyncMode::Portable,
        payload,
        expires_at: None,
    })
}

/// Where the CLI keeps the sign-in for borrowing phones. `host.json` beside it says which machine
/// offers phones, so it never leaves that machine.
fn android_fleet_path(ctx: &ProviderContext) -> Result<PathBuf> {
    if ctx.home.is_none()
        && let Some(dir) = std::env::var_os("ANDROID_FLEET_CONFIG_DIR").map(PathBuf::from)
        && dir.is_absolute()
    {
        return Ok(dir.join("credentials.json"));
    }
    Ok(xdg_dir(ctx.home.as_deref(), "XDG_CONFIG_HOME", ".config")?
        .join("android-fleet/credentials.json"))
}

fn export_android_fleet(ctx: &ProviderContext) -> Result<CredentialBundle> {
    let Ok(text) = fs::read_to_string(android_fleet_path(ctx)?) else {
        return Err(bad("no android-fleet credentials found"));
    };
    let saved: Value =
        serde_json::from_str(&text).map_err(|_| bad("invalid android-fleet credentials"))?;
    Ok(CredentialBundle {
        provider: "android-fleet".into(),
        mode: SyncMode::Portable,
        payload: json!({
            "url": req_str(&saved, "url")?,
            "token": req_str(&saved, "token")?,
            "name": req_str(&saved, "name")?,
        }),
        expires_at: None,
    })
}

fn export_fly(ctx: &ProviderContext) -> Result<CredentialBundle> {
    let path = home_dir(ctx)?.join(".fly/config.yml");
    let Ok(text) = fs::read_to_string(&path) else {
        return Err(bad("no Fly.io credentials found"));
    };
    let Some(token) = fly_value(&text, "access_token") else {
        return Err(bad("no Fly.io access_token found"));
    };
    let mut payload = json!({ "access_token": token });
    // The CLI treats a saved token without a login date as expired. Keep the source's date, so
    // the copy expires when the original sign-in does.
    if let Some(date) = fly_value(&text, "last_login") {
        payload["last_login"] = json!(date);
    }
    Ok(CredentialBundle {
        provider: "fly".into(),
        mode: SyncMode::Portable,
        payload,
        expires_at: None,
    })
}

async fn export_docker(ctx: &ProviderContext) -> Result<CredentialBundle> {
    let path = home_dir(ctx)?.join(".docker/config.json");
    let Ok(raw) = fs::read_to_string(&path) else {
        return Err(bad("no Docker config found"));
    };
    let data: Value = serde_json::from_str(&raw)?;
    let server = "https://index.docker.io/v1/";
    if let Some(auth_b64) = data
        .get("auths")
        .and_then(|a| a.get(server))
        .and_then(|e| e.get("auth"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        && let Ok(decoded) = B64.decode(auth_b64)
        && let Ok(pair) = String::from_utf8(decoded)
        && let Some((user, secret)) = pair.split_once(':')
    {
        return Ok(CredentialBundle {
            provider: "docker".into(),
            mode: SyncMode::Portable,
            payload: json!({ "server": server, "username": user, "secret": secret }),
            expires_at: None,
        });
    }
    if let Some(store) = data.get("credsStore").and_then(Value::as_str)
        && !store.is_empty()
        && store
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    {
        let mut cmd = Command::new(format!("docker-credential-{store}"));
        cmd.arg("get").kill_on_drop(true);
        let out = run_capture(cmd, Some(server)).await?;
        let cred: Value = serde_json::from_str(&out)?;
        let user = cred.get("Username").and_then(Value::as_str).unwrap_or("");
        let secret = cred.get("Secret").and_then(Value::as_str).unwrap_or("");
        if !user.is_empty() && !secret.is_empty() {
            return Ok(CredentialBundle {
                provider: "docker".into(),
                mode: SyncMode::Portable,
                payload: json!({ "server": server, "username": user, "secret": secret }),
                expires_at: None,
            });
        }
    }
    Err(AuthError::InvalidInput(
        "no portable Docker Hub credentials found".into(),
    ))
}

async fn resolved_aws_credentials(ctx: &ProviderContext) -> Result<Value> {
    let mut cmd = cmd_for(ctx);
    aws::command_env(ctx, &mut cmd);
    cmd.args(["configure", "export-credentials", "--format", "process"]);
    let current = run_capture(cmd, None).await?;
    serde_json::from_str(&current).map_err(|_| bad("cannot verify credentials for the AWS profile"))
}

const AWS_CREDENTIAL_FIELDS: [(&str, &str, &str); 3] = [
    ("accessKeyId", "AccessKeyId", "access_key_id"),
    ("secretAccessKey", "SecretAccessKey", "secret_access_key"),
    ("sessionToken", "SessionToken", "session_token"),
];

async fn aws_caller_arn(mut cmd: Command) -> Result<String> {
    cmd.args(["sts", "get-caller-identity", "--output", "json"]);
    let sts_out = run_capture(cmd, None).await?;
    let caller: Value =
        serde_json::from_str(&sts_out).map_err(|_| bad("invalid AWS caller identity"))?;
    Ok(req_str(&caller, "Arn")?.to_owned())
}

fn aws_principal(arn: &str) -> Result<&str> {
    let mut parts = arn.splitn(6, ':');
    let (Some("arn"), Some(partition), Some(service), Some(""), Some(account), Some(resource)) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err(bad("invalid AWS principal ARN"));
    };
    if partition.is_empty() || account.is_empty() || resource.is_empty() {
        return Err(bad("invalid AWS principal ARN"));
    }
    if let Some(role_session) = resource
        .strip_prefix("assumed-role/")
        .filter(|_| service == "sts")
    {
        let Some((role, session)) = role_session.rsplit_once('/') else {
            return Err(bad("invalid AWS role ARN"));
        };
        if role.is_empty() || session.is_empty() {
            return Err(bad("invalid AWS role ARN"));
        }
        return Ok(&arn[..arn.len() - session.len() - 1]);
    }
    Ok(arn)
}

async fn export_aws(ctx: &ProviderContext) -> Result<CredentialBundle> {
    let mut cmd = cmd_for(ctx);
    aws::command_env(ctx, &mut cmd);
    let caller_arn = aws_caller_arn(cmd).await?;

    let Some(cache_dir) = aws::login_cache_dir(ctx) else {
        return Err(bad("cannot locate AWS login cache directory"));
    };
    let profile = aws::active_profile(ctx);
    let profile_name = profile.as_deref().unwrap_or("default");
    let session_arn = aws::config_login_session(ctx, profile_name);
    let cache = cache_dir.join(aws::cache_filename(
        session_arn.as_deref().unwrap_or(&caller_arn),
    ));
    let cached =
        fs::read(&cache).map_err(|_| bad("no AWS login cache for the verified profile"))?;
    let cached: Value =
        serde_json::from_slice(&cached).map_err(|_| bad("invalid AWS login cache"))?;
    let access = &cached["accessToken"];
    let expiry = OffsetDateTime::parse(req_str(access, "expiresAt")?, &Rfc3339)
        .map_err(|_| bad("invalid AWS login cache expiry"))?;
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let mut exp = expiry.unix_timestamp();
    if exp <= now + 30 {
        return Err(bad("no active AWS STS session in login cache"));
    }
    let session_expires_at = aws::parse_id_token_claims(&cached)
        .map(|claims| claims.iat.saturating_add(aws::LOGIN_SESSION_MAX_AGE_SECS));
    if let Some(session_exp) = session_expires_at {
        if session_exp <= now + 30 {
            return Err(bad(
                "AWS login session exceeded the 12-hour limit; re-authenticate with `aws login`",
            ));
        }
        exp = exp.min(session_exp);
    }

    // A configured login_session can remain after the profile starts using another
    // credential source. Compare the exact credential resolved by the native CLI.
    let current = resolved_aws_credentials(ctx).await?;
    let mut payload = json!({});
    let mut cmd = cmd_for(ctx);
    aws::command_env(ctx, &mut cmd);
    for ((cache_key, native_key, payload_key), env) in AWS_CREDENTIAL_FIELDS.into_iter().zip([
        "AWS_ACCESS_KEY_ID",
        "AWS_SECRET_ACCESS_KEY",
        "AWS_SESSION_TOKEN",
    ]) {
        let cached = req_str(access, cache_key)?;
        if current[native_key].as_str() != Some(cached) {
            return Err(bad(
                "AWS login cache does not match the selected profile's credentials",
            ));
        }
        payload[payload_key] = json!(cached);
        cmd.env(env, cached);
    }
    // Ask STS for the identity of the exact credentials that will be delivered.
    // The profile lookup above may have run before a concurrent native account change.
    let lease_arn = aws_caller_arn(cmd).await?;
    let principal = aws_principal(&lease_arn)?;
    if aws_principal(&caller_arn)? != principal {
        return Err(bad("AWS login account changed during credential export"));
    }
    payload["principal"] = json!(principal);
    if let Some(session_exp) = session_expires_at {
        payload["session_expires_at"] = json!(session_exp);
    }
    Ok(CredentialBundle {
        provider: "aws".into(),
        mode: SyncMode::Lease,
        payload,
        expires_at: Some(exp),
    })
}

fn read_claude_oauth(ctx: &ProviderContext) -> Result<Map<String, Value>> {
    let path = home_dir(ctx)?.join(".claude/.credentials.json");
    let Ok(text) = fs::read_to_string(&path) else {
        return Err(bad("no Claude file credentials found on source host"));
    };
    let data: Value = serde_json::from_str(&text)?;
    match data.get("claudeAiOauth").and_then(Value::as_object) {
        Some(oauth) => Ok(oauth.clone()),
        None => Err(bad("no Claude OAuth credentials found")),
    }
}

async fn export_claude(ctx: &ProviderContext) -> Result<CredentialBundle> {
    use crate::providers::{ProviderAdapter, claude::ClaudeProvider};

    let mut oauth = read_claude_oauth(ctx)?;
    let soon = (OffsetDateTime::now_utc().unix_timestamp() + 300) * 1000;
    if oauth
        .get("expiresAt")
        .and_then(Value::as_i64)
        .is_some_and(|exp| exp < soon)
    {
        // The CLI renews a login near its end only when it calls the service. A usage check does.
        let _ = ClaudeProvider.usage(ctx, Duration::from_secs(20)).await;
        oauth = read_claude_oauth(ctx)?;
    }
    let Some(access) = oauth
        .get("accessToken")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Err(bad("missing Claude accessToken"));
    };
    let Some(exp_ms) = oauth.get("expiresAt").and_then(Value::as_i64) else {
        return Err(bad("missing Claude expiresAt"));
    };
    let exp_sec = exp_ms / 1000;
    if exp_sec <= OffsetDateTime::now_utc().unix_timestamp() + 60 {
        return Err(bad("Claude access token is expired"));
    }
    // Never include refreshToken or refreshTokenExpiresAt in leased bundles.
    let mut leased = Map::new();
    leased.insert("accessToken".into(), json!(access));
    leased.insert("expiresAt".into(), json!(exp_ms));
    for key in [
        "scopes",
        "subscriptionType",
        "rateLimitTier",
        "subscriptionTypeSource",
    ] {
        if let Some(v) = oauth.get(key) {
            leased.insert(key.into(), v.clone());
        }
    }
    Ok(CredentialBundle {
        provider: "claude".into(),
        mode: SyncMode::Lease,
        payload: json!({ "claudeAiOauth": leased }),
        expires_at: Some(exp_sec),
    })
}

// ---------- Import ----------

pub async fn import_credential(
    bundle: &CredentialBundle,
    ctx: &ProviderContext,
    group: Option<&str>,
    renew: bool,
) -> Result<bool> {
    let expected = sync_mode(&bundle.provider);
    if expected == SyncMode::None
        || expected != bundle.mode
        || (renew && (expected != SyncMode::Lease || group.is_none_or(str::is_empty)))
    {
        return Err(AuthError::InvalidInput(format!(
            "invalid sync bundle for {}",
            bundle.provider
        )));
    }
    match bundle.provider.as_str() {
        "airlift" => import_airlift(bundle, ctx).await.map(|()| true),
        "android-fleet" => import_android_fleet(bundle, ctx).map(|()| true),
        "gh" => import_gh(bundle, ctx, group, renew).await,
        "amp" => import_amp(bundle, ctx).await.map(|()| true),
        "npm" => import_npm(bundle, ctx).map(|()| true),
        "vercel" => import_vercel(bundle, ctx, group, renew),
        "fly" => import_fly(bundle, ctx).map(|()| true),
        "docker" => import_docker(bundle, ctx).await.map(|()| true),
        "aws" => import_aws(bundle, ctx, group, renew).await,
        "claude" => import_claude(bundle, ctx, group, renew),
        _ => Err(AuthError::InvalidInput(format!(
            "{} does not support credential sync",
            bundle.provider
        ))),
    }
}

async fn import_gh(
    bundle: &CredentialBundle,
    ctx: &ProviderContext,
    group: Option<&str>,
    renew: bool,
) -> Result<bool> {
    let host = req_str(&bundle.payload, "host")?;
    let token = req_str(&bundle.payload, "token")?;
    let home = home_dir(ctx)?;
    let path = lease_marker_path(&home, "gh");
    if renew {
        let Some(mut marker) = read_marker(&home, "gh") else {
            return Ok(false);
        };
        if Some(marker.group.as_str()) != group {
            return Ok(false);
        }
        if !marker
            .host
            .clone()
            .unwrap_or_else(gh_host)
            .eq_ignore_ascii_case(host)
        {
            return Err(bad("GitHub renewal came from a different host"));
        }
        // Only old markers need a native lookup to identify the intended account.
        let expected_login = match &marker.login {
            Some(login) => login.clone(),
            None => {
                let report = GhProvider::status_on_host(ctx, host, GH_LEASE_TIMEOUT).await?;
                let Some((owner, _)) =
                    verify_gh_lease(ctx, host, &marker, &report.accounts).await?
                else {
                    return Ok(false);
                };
                owner.id.clone()
            }
        };
        // Ask GitHub who owns the incoming token before native login can overwrite a stored account.
        let login = gh_bundle_login(ctx, host, token).await?;
        if !login.eq_ignore_ascii_case(&expected_login) {
            return Err(bad("GitHub renewal belongs to a different account"));
        }
        // A native sign-in or switch can finish while GitHub is answering the identity check.
        let report = GhProvider::status_on_host(ctx, host, GH_LEASE_TIMEOUT).await?;
        marker.login = Some(expected_login);
        let Some((owner, current)) = verify_gh_lease(ctx, host, &marker, &report.accounts).await?
        else {
            return Ok(false);
        };
        let incoming = digest(token.as_bytes());
        let previous = report.accounts.iter().find(|account| account.active);
        let restore_login = match previous {
            Some(active) if !active.id.eq_ignore_ascii_case(&owner.id) => Some(active.id.clone()),
            Some(_) => marker
                .github_renewal
                .as_ref()
                .and_then(|renewal| renewal.restore_login.clone())
                .filter(|login| {
                    report
                        .accounts
                        .iter()
                        .any(|row| row.id.eq_ignore_ascii_case(login))
                }),
            None => None,
        };
        marker.host = Some(host.into());
        marker.login = Some(owner.id.clone());
        if current != incoming {
            // Keep both digests until the native write and selection restore have settled.
            marker.digest = current;
            marker.github_renewal = Some(GitHubRenewal {
                digest: incoming,
                restore_login: restore_login.clone(),
            });
            save(&path, &serde_json::to_vec(&marker)?)?;
            install_gh_token(ctx, host, token).await?;
        }
        if let Some(previous) = restore_login
            && (current != incoming || owner.active)
        {
            let still_selected = match gh_token(ctx, host, None, false).await {
                Ok(current) => current == token,
                Err(_) => GhProvider::status_on_host(ctx, host, GH_LEASE_TIMEOUT)
                    .await?
                    .accounts
                    .iter()
                    .any(|row| row.active && row.id.eq_ignore_ascii_case(&owner.id)),
            };
            if still_selected {
                GhProvider::switch_on_host(ctx, host, &previous, GH_LEASE_TIMEOUT).await?;
            }
        }
        marker.digest = incoming;
        marker.github_renewal = None;
        save(&path, &serde_json::to_vec(&marker)?)?;
        return Ok(true);
    }

    let login = gh_bundle_login(ctx, host, token).await?;
    if bundle.payload["login"]
        .as_str()
        .is_some_and(|expected| !login.eq_ignore_ascii_case(expected))
    {
        return Err(bad("GitHub credential belongs to a different account"));
    }
    if let Some(marker) = read_marker(&home, "gh") {
        let existing_host = marker.host.clone().unwrap_or_else(gh_host);
        let report = GhProvider::status_on_host(ctx, &existing_host, GH_LEASE_TIMEOUT).await?;
        if let Some((owner, _)) =
            verify_gh_lease(ctx, &existing_host, &marker, &report.accounts).await?
        {
            return Err(AuthError::GitHubLeaseExists {
                host: existing_host,
                login: owner.id.clone(),
            });
        }
    }
    if let Some(group) = group {
        // The native write may complete even if the command or its status check fails.
        // A renewal verifies this specific account and digest before updating it.
        let marker = LeaseMarker {
            group: group.into(),
            digest: digest(token.as_bytes()),
            session_expires_at: None,
            host: Some(host.into()),
            login: Some(login.clone()),
            default_profile_digest: None,
            github_renewal: None,
        };
        save(&path, &serde_json::to_vec(&marker)?)?;
    }
    match install_and_verify_gh(ctx, host, &login, token).await {
        Ok(()) => Ok(true),
        Err(_) if group.is_some() => Err(AuthError::Remote(Box::new(ErrorDetail {
            reason: None,
            code: LEASE_DELIVERY_UNCONFIRMED.into(),
            message: LEASE_CONFIRMATION_MESSAGE.into(),
            retryable: true,
            hint: None,
        }))),
        Err(err) => Err(err),
    }
}

async fn gh_bundle_login(ctx: &ProviderContext, host: &str, token: &str) -> Result<String> {
    let mut whoami = cmd_for(ctx);
    whoami
        .args(["api", "--hostname", host, "--jq", ".login", "user"])
        .env("GH_TOKEN", token)
        .env("GH_ENTERPRISE_TOKEN", token)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env_remove("GH_DEBUG");
    let login = timeout(GH_LEASE_TIMEOUT, run_capture(whoami, None))
        .await
        .map_err(|_| AuthError::Timeout("GitHub credential identity check".into()))??;
    let login = login.trim();
    if !crate::providers::gh::valid_login(login) {
        return Err(bad("GitHub credential identity could not be verified"));
    }
    Ok(login.to_owned())
}

async fn install_and_verify_gh(
    ctx: &ProviderContext,
    host: &str,
    login: &str,
    token: &str,
) -> Result<()> {
    install_gh_token(ctx, host, token).await?;
    let report = GhProvider::status_on_host(ctx, host, GH_LEASE_TIMEOUT).await?;
    if report.status != ProviderAuthState::Authenticated
        || !report.account.is_some_and(|account| {
            account.credential_type != CredentialType::EnvironmentToken
                && account
                    .login
                    .is_some_and(|found| found.eq_ignore_ascii_case(login))
        })
    {
        return Err(bad(
            "imported GitHub account did not verify as authenticated",
        ));
    }
    if gh_token(ctx, host, None, false).await? != token {
        return Err(bad("GitHub no longer has the imported credential selected"));
    }
    Ok(())
}

async fn verify_gh_lease<'a>(
    ctx: &ProviderContext,
    host: &str,
    marker: &LeaseMarker,
    accounts: &'a [ProviderAccount],
) -> Result<Option<(&'a ProviderAccount, [u8; 32])>> {
    timeout(
        GH_LEASE_TIMEOUT,
        gh_lease_owner(ctx, host, marker, accounts),
    )
    .await
    .map_err(|_| AuthError::Timeout("GitHub lease verification".into()))?
}

async fn install_gh_token(ctx: &ProviderContext, host: &str, token: &str) -> Result<()> {
    let mut cmd = cmd_for(ctx);
    cmd.args(["auth", "login", "--hostname", host, "--with-token"]);
    timeout(
        GH_LEASE_TIMEOUT,
        run_capture(cmd, Some(&format!("{token}\n"))),
    )
    .await
    .map_err(|_| AuthError::Timeout("GitHub credential installation".into()))??;
    Ok(())
}

/// The native probe must see the delivered credentials, even if another sign-in works.
fn verify_airlift_account(
    bundle: &CredentialBundle,
    report: Option<&ProviderStatusReport>,
) -> bool {
    let Some(report) = report.filter(|r| r.status == ProviderAuthState::Authenticated) else {
        return false;
    };
    report.account.as_ref().is_some_and(|account| {
        account.credential_type != CredentialType::EnvironmentToken
            && account.profile.as_deref() == bundle.payload["profile"].as_str()
            && bundle.payload["api_url"]
                .as_str()
                .and_then(|url| url::Url::parse(url).ok())
                .is_some_and(|url| url.host_str() == account.host.as_deref())
    })
}

async fn verify_aws_credentials(bundle: &CredentialBundle, ctx: &ProviderContext) -> Result<bool> {
    let current = resolved_aws_credentials(ctx).await?;
    if !AWS_CREDENTIAL_FIELDS
        .into_iter()
        .all(|(_, native, payload)| current[native].as_str() == bundle.payload[payload].as_str())
    {
        return Ok(false);
    }
    let mut cmd = cmd_for(ctx);
    aws::command_env(ctx, &mut cmd);
    let arn = aws_caller_arn(cmd).await?;
    let principal = aws_principal(&arn)?;
    Ok(bundle.payload["principal"]
        .as_str()
        .is_none_or(|expected| expected == principal))
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}

/// Keep a native file write provisional through the provider check and any marker write.
struct CredentialFileEdit {
    path: PathBuf,
    original: Option<Vec<u8>>,
    written: Vec<u8>,
    committed: bool,
}

impl CredentialFileEdit {
    fn install(path: PathBuf, original: Option<Vec<u8>>, written: Vec<u8>) -> Result<Self> {
        if read_optional(&path)? != original {
            return Err(bad("native credentials changed during import"));
        }
        save(&path, &written)?;
        Ok(Self {
            path,
            original,
            written,
            committed: false,
        })
    }

    fn check_ownership(&self) -> Result<()> {
        if read_optional(&self.path)?.as_deref() != Some(&self.written) {
            return Err(bad("native credentials changed during import"));
        }
        Ok(())
    }

    fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for CredentialFileEdit {
    fn drop(&mut self) {
        if self.committed || self.check_ownership().is_err() {
            return;
        }
        let result = match &self.original {
            Some(bytes) => save(&self.path, bytes),
            None => fs::remove_file(&self.path).map_err(Into::into),
        };
        if result.is_err() {
            eprintln!("[fleet] could not restore the native credential file after a failed import");
        }
    }
}

/// A rejected import or an aborted hub request restores the store if it still owns the edit.
struct AmpKeyEdit<'a> {
    path: PathBuf,
    slot: &'a str,
    key: &'a str,
    previous_key: Option<Value>,
    original: Option<Vec<u8>>,
    written: Vec<u8>,
    pending: bool,
}

impl AmpKeyEdit<'_> {
    fn restore(&mut self) -> Result<()> {
        self.pending = false;
        let current = match fs::read(&self.path) {
            Ok(current) => current,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err.into()),
        };
        if current == self.written {
            return match &self.original {
                Some(bytes) => save(&self.path, bytes),
                None => Ok(fs::remove_file(&self.path)?),
            };
        }

        // A local edit may have changed unrelated entries while the native probe ran.
        let mut store: Map<String, Value> = serde_json::from_slice(&current)?;
        if store.get(self.slot).and_then(Value::as_str) != Some(self.key) {
            return Ok(());
        }
        if let Some(previous) = self.previous_key.take() {
            store.insert(self.slot.to_owned(), previous);
        } else {
            store.remove(self.slot);
        }
        save(&self.path, &serde_json::to_vec_pretty(&store)?)
    }
}

impl Drop for AmpKeyEdit<'_> {
    fn drop(&mut self) {
        if self.pending && self.restore().is_err() {
            eprintln!(
                "[fleet] could not restore the Amp credential store after an interrupted import"
            );
        }
    }
}

async fn import_amp(bundle: &CredentialBundle, ctx: &ProviderContext) -> Result<()> {
    if amp_env(ctx, "AMP_API_KEY").is_some() {
        return Err(bad(
            "remove the Amp API key override before importing a stored key",
        ));
    }
    let slot = amp_key_slot(ctx)?;
    let incoming = &bundle.payload["secrets"];
    let key =
        req_str(incoming, &slot).map_err(|_| bad("missing Amp API key for the target server"))?;
    if incoming.as_object().is_none_or(|keys| keys.len() != 1) {
        return Err(bad("expected exactly one Amp API key"));
    }
    let adapter = ProviderRegistry::new().get("amp")?;
    let path = amp_secrets_path(ctx)?;
    let original = match fs::read(&path) {
        Ok(bytes) => Some(bytes),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(err.into()),
    };
    let mut existing: Map<String, Value> = match original.as_deref() {
        Some(bytes) => serde_json::from_slice(bytes)?,
        None => Map::new(),
    };
    let previous_key = existing.insert(slot.clone(), json!(key));
    let written = serde_json::to_vec_pretty(&existing)?;
    save(&path, &written)?;
    let mut edit = AmpKeyEdit {
        path,
        slot: &slot,
        key,
        previous_key,
        original,
        written,
        pending: true,
    };

    let expected = amp_key_id(key);
    let selected = adapter
        .status(ctx, Duration::from_secs(15))
        .await
        .is_ok_and(|status| {
            status
                .accounts
                .iter()
                .any(|row| row.active && row.id == expected)
        });
    if selected {
        edit.pending = false;
        return Ok(());
    }
    edit.restore()?;
    Err(bad("Amp did not select the imported API key"))
}

fn import_npm(bundle: &CredentialBundle, ctx: &ProviderContext) -> Result<()> {
    let Some(arr) = bundle.payload.get("lines").and_then(Value::as_array) else {
        return Err(bad("missing npm auth lines"));
    };
    let incoming: Vec<&str> = arr
        .iter()
        .filter_map(Value::as_str)
        .filter(|l| l.contains(":_authToken=") && !l.contains('\n'))
        .collect();
    if incoming.is_empty() {
        return Err(bad("empty npm auth lines"));
    }
    let path = home_dir(ctx)?.join(".npmrc");
    let existing = fs::read_to_string(&path).unwrap_or_default();
    let incoming_prefixes: Vec<&str> = incoming
        .iter()
        .filter_map(|l| l.split_once(":_authToken=").map(|(p, _)| p))
        .collect();
    let mut out: Vec<String> = existing
        .lines()
        .filter(|line| {
            !incoming_prefixes
                .iter()
                .any(|p| line.trim().starts_with(&format!("{p}:_authToken=")))
        })
        .map(ToOwned::to_owned)
        .collect();
    for line in incoming {
        out.push(line.to_owned());
    }
    let mut text = out.join("\n");
    text.push('\n');
    save(&path, text.as_bytes())
}

fn import_vercel(
    bundle: &CredentialBundle,
    ctx: &ProviderContext,
    group: Option<&str>,
    renew: bool,
) -> Result<bool> {
    if renew
        && !may_renew(
            ctx,
            "vercel",
            group,
            leased_content("vercel", ctx.home.as_deref()).as_deref(),
        )?
    {
        return Ok(false);
    }
    let token = req_str(&bundle.payload, "token")?;
    // Store the token alone. With an expiry and no refresh token, the CLI deletes the login once
    // it expires, before a renewal can arrive. With either one left from an earlier login, a new
    // sign-in here would revoke the source's session.
    let body = serde_json::to_vec_pretty(&json!({ "token": token }))?;
    save(&vercel_dir(ctx.home.as_deref())?.join("auth.json"), &body)?;
    if let Some(g) = group {
        write_marker(&home_dir(ctx)?, "vercel", g, token.as_bytes(), None)?;
    }
    Ok(true)
}

fn valid_airlift_profile_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn toml_str(value: &str) -> Result<String> {
    serde_json::to_string(value).map_err(Into::into)
}

fn format_airlift_config(cfg: &AirliftConfig) -> Result<String> {
    let mut out = String::new();
    let default_name = if cfg.default_profile.is_empty() {
        "default"
    } else {
        cfg.default_profile.as_str()
    };
    out.push_str(&format!("default_profile = {}\n", toml_str(default_name)?));
    for (name, p) in &cfg.profiles {
        out.push('\n');
        let section = if name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            name.clone()
        } else {
            toml_str(name)?
        };
        out.push_str(&format!("[profiles.{section}]\n"));
        out.push_str(&format!("api_url = {}\n", toml_str(&p.api_url)?));
        if let Some(token) = p.token.as_deref().filter(|s| !s.is_empty()) {
            out.push_str(&format!("token = {}\n", toml_str(token)?));
        }
        if let Some(org) = p.org.as_deref().filter(|s| !s.is_empty()) {
            out.push_str(&format!("org = {}\n", toml_str(org)?));
        }
        if let Some(ca_cert) = p.ca_cert.as_deref().filter(|s| !s.is_empty()) {
            out.push_str(&format!("ca_cert = {}\n", toml_str(ca_cert)?));
        }
        if p.insecure_skip_verify {
            out.push_str("insecure_skip_verify = true\n");
        }
    }
    Ok(out)
}

/// Whether a token may be sent to `text`: HTTPS, or this machine itself.
fn valid_server_url(text: &str) -> bool {
    url::Url::parse(text).is_ok_and(|u| {
        let local = matches!(u.host_str(), Some("127.0.0.1" | "localhost"));
        (u.scheme() == "https" || (u.scheme() == "http" && local))
            && u.username().is_empty()
            && u.password().is_none()
    })
}

fn import_android_fleet(bundle: &CredentialBundle, ctx: &ProviderContext) -> Result<()> {
    let url = req_str(&bundle.payload, "url")?;
    if !valid_server_url(url) {
        return Err(bad("invalid android-fleet url"));
    }
    let saved = json!({
        "url": url,
        "token": req_str(&bundle.payload, "token")?,
        "name": req_str(&bundle.payload, "name")?,
    });
    save(
        &android_fleet_path(ctx)?,
        serde_json::to_string(&saved)?.as_bytes(),
    )
}

async fn import_airlift(bundle: &CredentialBundle, ctx: &ProviderContext) -> Result<()> {
    let profile_name = req_str(&bundle.payload, "profile")?;
    if !valid_airlift_profile_name(profile_name) {
        return Err(bad("invalid Airlift profile name"));
    }
    let api_url = req_str(&bundle.payload, "api_url")?;
    if !valid_server_url(api_url) {
        return Err(bad("invalid Airlift api_url"));
    }
    let token = req_str(&bundle.payload, "token")?;
    let org = match bundle.payload.get("org") {
        None | Some(Value::Null) => None,
        Some(_) => Some(req_str(&bundle.payload, "org")?.to_owned()),
    };
    if airlift_env(ctx, "AIRLIFT_TOKEN").is_some() {
        return Err(bad(
            "Unset AIRLIFT_TOKEN on the target before syncing Airlift.",
        ));
    }
    if airlift_env(ctx, "AIRLIFT_PROFILE").is_some_and(|profile| profile != profile_name) {
        return Err(bad(format!(
            "Set AIRLIFT_PROFILE to {profile_name} on the target or unset it, then retry.",
        )));
    }
    if airlift_env(ctx, "AIRLIFT_API_URL")
        .is_some_and(|url| url.trim_end_matches('/') != api_url.trim_end_matches('/'))
        || airlift_env(ctx, "AIRLIFT_ORG").is_some_and(|value| Some(value) != org)
    {
        return Err(bad(
            "The target's Airlift environment selects a different server or organization. Unset AIRLIFT_API_URL or AIRLIFT_ORG and retry.",
        ));
    }
    let path = airlift_config_path(ctx)?;
    let original = read_optional(&path)?;
    let mut cfg = match original.as_deref() {
        Some(bytes) => std::str::from_utf8(bytes)
            .ok()
            .and_then(|s| toml::from_str::<AirliftConfig>(s).ok())
            .ok_or_else(|| bad("cannot read the target's Airlift config"))?,
        None => AirliftConfig::default(),
    };
    let existing = cfg.profiles.get(profile_name).cloned().unwrap_or_default();
    cfg.profiles.insert(
        profile_name.to_owned(),
        AirliftProfile {
            api_url: api_url.to_owned(),
            token: Some(token.to_owned()),
            org,
            ca_cert: existing.ca_cert,
            insecure_skip_verify: existing.insecure_skip_verify,
        },
    );
    cfg.default_profile = profile_name.to_owned();
    let edit =
        CredentialFileEdit::install(path, original, format_airlift_config(&cfg)?.into_bytes())?;
    let report = Tool::Airlift.status(ctx, IMPORT_CHECK_TIMEOUT).await.ok();
    if !verify_airlift_account(bundle, report.as_ref()) {
        return Err(bad("imported credentials did not verify as authenticated"));
    }
    edit.check_ownership()?;
    edit.commit();
    Ok(())
}

fn import_fly(bundle: &CredentialBundle, ctx: &ProviderContext) -> Result<()> {
    let mut fields = vec![("access_token", req_str(&bundle.payload, "access_token")?)];
    if bundle.payload.get("last_login").is_some() {
        fields.push(("last_login", req_str(&bundle.payload, "last_login")?));
    }
    let path = home_dir(ctx)?.join(".fly/config.yml");
    let existing = fs::read_to_string(&path).unwrap_or_default();
    let mut text = String::new();
    for (key, value) in &fields {
        text.push_str(&format!("{key}: {value}\n"));
    }
    for line in existing.lines() {
        let replaced = fields.iter().any(|(key, _)| {
            line.strip_prefix(key)
                .is_some_and(|rest| rest.starts_with(':'))
        });
        if !replaced {
            text.push_str(line);
            text.push('\n');
        }
    }
    save(&path, text.as_bytes())
}

async fn import_docker(bundle: &CredentialBundle, ctx: &ProviderContext) -> Result<()> {
    let user = req_str(&bundle.payload, "username")?;
    let secret = req_str(&bundle.payload, "secret")?;
    let mut cmd = cmd_for(ctx);
    cmd.args(["login", "--username", user, "--password-stdin"]);
    let _ = run_capture(cmd, Some(&format!("{secret}\n"))).await?;
    Ok(())
}

fn aws_default_digest(content: &[u8]) -> Option<[u8; 32]> {
    let text = std::str::from_utf8(content).ok()?;
    let mut found = false;
    let mut in_default = false;
    let mut settings = Vec::new();
    for line in text.lines().map(str::trim_end) {
        if let Some(header) = crate::providers::tools::aws::section_header(line) {
            in_default = header == "default";
            if in_default && std::mem::replace(&mut found, true) {
                return None;
            }
        } else if in_default && !line.is_empty() && !line.trim_start().starts_with(['#', ';']) {
            settings.push(line);
        }
    }
    (!settings.is_empty()).then(|| digest(settings.join("\n").as_bytes()))
}

fn merge_ini_default(existing: &str, kvs: &[(&str, &str)]) -> String {
    let mut out = Vec::new();
    let mut in_default = false;
    let mut wrote_default = false;
    for line in existing.lines() {
        if let Some(header) = crate::providers::tools::aws::section_header(line) {
            in_default = header == "default";
            if in_default {
                if !wrote_default {
                    wrote_default = true;
                    out.push("[default]".to_owned());
                    for (k, v) in kvs {
                        out.push(format!("{k} = {v}"));
                    }
                }
                continue;
            }
        }
        if !in_default {
            out.push(line.to_owned());
        }
    }
    if !wrote_default {
        if !out.is_empty() && !out.last().is_some_and(|l| l.is_empty()) {
            out.push(String::new());
        }
        out.push("[default]".to_owned());
        for (k, v) in kvs {
            out.push(format!("{k} = {v}"));
        }
    }
    let mut text = out.join("\n");
    text.push('\n');
    text
}

fn strip_ini_default(existing: &str) -> String {
    let mut out = Vec::new();
    let mut in_default = false;
    for line in existing.lines() {
        if let Some(header) = crate::providers::tools::aws::section_header(line) {
            in_default = header == "default";
            if !in_default {
                out.push(line.to_owned());
            }
            continue;
        }
        if !in_default {
            out.push(line.to_owned());
        }
    }
    while out.first().is_some_and(|l| l.trim().is_empty()) {
        out.remove(0);
    }
    if out.is_empty() {
        return String::new();
    }
    let mut text = out.join("\n");
    text.push('\n');
    text
}

async fn import_aws(
    bundle: &CredentialBundle,
    ctx: &ProviderContext,
    group: Option<&str>,
    renew: bool,
) -> Result<bool> {
    let home = home_dir(ctx)?;
    let creds_path = home.join(".aws/credentials");
    if aws::credentials_path(ctx).as_deref() != Some(creds_path.as_path()) {
        return Err(bad(
            "The target uses a custom AWS credentials file. Unset AWS_SHARED_CREDENTIALS_FILE before leasing.",
        ));
    }
    if !renew && !aws::uses_default_profile(ctx) {
        return Err(bad(
            "Set AWS_PROFILE and AWS_DEFAULT_PROFILE to default on the target or unset them, then retry.",
        ));
    }
    if !renew && Tool::Aws.overrides(ctx) {
        return Err(bad(
            "Unset AWS credential environment variables on the target before leasing.",
        ));
    }
    let original = read_optional(&creds_path)?;
    if renew && !may_renew(ctx, "aws", group, original.as_deref())? {
        return Ok(false);
    }
    let key_id = req_str(&bundle.payload, "access_key_id")?;
    let secret = req_str(&bundle.payload, "secret_access_key")?;
    let session = req_str(&bundle.payload, "session_token")?;
    let session_expires_at = bundle
        .payload
        .get("session_expires_at")
        .and_then(Value::as_i64);
    let existing = std::str::from_utf8(original.as_deref().unwrap_or_default())
        .map_err(|_| bad("cannot read the target's AWS credentials file"))?;
    let merged = merge_ini_default(
        existing,
        &[
            ("aws_access_key_id", key_id),
            ("aws_secret_access_key", secret),
            ("aws_session_token", session),
        ],
    );
    let edit = CredentialFileEdit::install(creds_path, original, merged.into_bytes())?;
    let mut target = ctx.clone();
    if renew {
        // Verify the leased default profile without changing the user's selected account.
        for key in ["AWS_PROFILE", "AWS_DEFAULT_PROFILE"] {
            target.extra_env.insert(key.into(), "default".into());
        }
        for key in aws::CREDENTIAL_ENV {
            target.extra_env.insert(key.into(), String::new());
        }
    }
    if !matches!(
        timeout(
            IMPORT_CHECK_TIMEOUT,
            verify_aws_credentials(bundle, &target)
        )
        .await,
        Ok(Ok(true))
    ) {
        return Err(bad("imported credentials did not verify as authenticated"));
    }
    edit.check_ownership()?;
    if let Some(g) = group {
        write_marker(&home, "aws", g, &edit.written, session_expires_at)?;
    }
    edit.commit();
    Ok(true)
}

fn import_claude(
    bundle: &CredentialBundle,
    ctx: &ProviderContext,
    group: Option<&str>,
    renew: bool,
) -> Result<bool> {
    let home = home_dir(ctx)?;
    let creds_path = home.join(".claude/.credentials.json");
    if renew
        && !may_renew(
            ctx,
            "claude",
            group,
            leased_content("claude", ctx.home.as_deref()).as_deref(),
        )?
    {
        return Ok(false);
    }
    let Some(incoming) = bundle
        .payload
        .get("claudeAiOauth")
        .and_then(Value::as_object)
    else {
        return Err(bad("missing claudeAiOauth"));
    };
    let Some(token) = claude_token(&bundle.payload["claudeAiOauth"]) else {
        return Err(bad("missing Claude accessToken"));
    };
    let mut existing = fs::read_to_string(&creds_path)
        .ok()
        .and_then(|s| serde_json::from_str::<Map<String, Value>>(&s).ok())
        .unwrap_or_default();
    existing.insert("claudeAiOauth".into(), Value::Object(incoming.clone()));
    let body = serde_json::to_vec_pretty(&existing)?;
    save(&creds_path, &body)?;
    if let Some(g) = group {
        write_marker(&home, "claude", g, &token, None)?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::Sandbox;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;

    const AWS_CALLER: &str = "arn:aws:sts::123456789012:assumed-role/Admin/dana";

    fn fake_aws(dir: &Path) -> PathBuf {
        let bin = dir.join("fake-aws");
        fs::write(
            &bin,
            format!(
                "#!/bin/sh\ncase \"$*\" in\n  'sts get-caller-identity --output json') echo '{{\"Arn\":\"{AWS_CALLER}\",\"Account\":\"123456789012\"}}' ;;\n  'configure export-credentials --format process') /bin/cat \"$HOME/current-aws.json\" ;;\n  *) exit 1 ;;\nesac\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    fn test_ctx(dir: &Path, bin: &Path) -> ProviderContext {
        ProviderContext {
            binary: bin.to_path_buf(),
            home: Some(dir.to_path_buf()),
            extra_env: [
                "AIRLIFT_PROFILE",
                "AIRLIFT_API_URL",
                "AIRLIFT_TOKEN",
                "AIRLIFT_ORG",
            ]
            .into_iter()
            .map(|key| (key.into(), String::new()))
            .collect(),
            account: None,
            sandbox: Arc::new(Sandbox::new_in(dir, "sync-test").unwrap()),
            claude_console: false,
            claude_email: None,
            claude_sso: false,
        }
    }

    #[test]
    fn sync_mode_classifies_all_providers() {
        for p in ["airlift", "amp", "android-fleet", "docker", "fly", "npm"] {
            assert_eq!(sync_mode(p), SyncMode::Portable, "{p}");
        }
        for p in ["aws", "claude", "gh", "vercel"] {
            assert_eq!(sync_mode(p), SyncMode::Lease, "{p}");
        }
        for p in [
            "codex",
            "agy",
            "gcloud",
            "gws",
            "issue-tracker",
            "remarkable",
            "twg",
        ] {
            assert_eq!(sync_mode(p), SyncMode::None, "{p}");
        }
    }

    #[tokio::test]
    async fn fleet_profile_import_refuses_targets_that_cannot_select_the_delivered_account() {
        let dst = tempfile::tempdir().unwrap();
        let mut ctx = test_ctx(dst.path(), &fake_aws(dst.path()));
        let aws_bundle = CredentialBundle {
            provider: "aws".into(),
            mode: SyncMode::Lease,
            payload: json!({"access_key_id": "fixture-key", "secret_access_key": "fixture-secret", "session_token": "fixture-session"}),
            expires_at: None,
        };
        let aws_path = dst.path().join(".aws/credentials");
        let aws_original = b"[personal]\naws_access_key_id = fixture-personal\n";
        save(&aws_path, aws_original).unwrap();
        for (variable, value) in [
            ("AWS_PROFILE", "personal"),
            ("AWS_DEFAULT_PROFILE", "personal"),
            ("AWS_ACCESS_KEY_ID", "fixture-environment"),
            ("AWS_SHARED_CREDENTIALS_FILE", "/unused"),
        ] {
            ctx.extra_env.insert(variable.into(), value.into());
            assert!(
                import_credential(&aws_bundle, &ctx, Some("group"), false)
                    .await
                    .is_err(),
                "{variable}"
            );
            assert_eq!(fs::read(&aws_path).unwrap(), aws_original);
            assert!(!is_lease_managed("aws", Some(dst.path())));
            ctx.extra_env.remove(variable);
        }

        let airlift_bundle = CredentialBundle {
            provider: "airlift".into(),
            mode: SyncMode::Portable,
            payload: json!({"profile": "work", "api_url": "https://work.example.test/", "org": "work", "token": "fixture-airlift"}),
            expires_at: None,
        };
        let airlift_path = airlift_config_path(&ctx).unwrap();
        let airlift_original = br#"default_profile = "personal"
[profiles.personal]
api_url = "https://personal.example.test/"
token = "fixture-personal"
"#;
        save(&airlift_path, airlift_original).unwrap();
        for (variable, value) in [
            ("AIRLIFT_PROFILE", "personal"),
            ("AIRLIFT_TOKEN", "fixture-environment"),
            ("AIRLIFT_API_URL", "https://personal.example.test/"),
            ("AIRLIFT_ORG", "personal"),
        ] {
            ctx.extra_env.insert(variable.into(), value.into());
            assert!(
                import_credential(&airlift_bundle, &ctx, None, false)
                    .await
                    .is_err(),
                "{variable}"
            );
            assert_eq!(fs::read(&airlift_path).unwrap(), airlift_original);
            ctx.extra_env.insert(variable.into(), String::new());
        }

        let mut report = ProviderStatusReport {
            schema_version: crate::protocol::SCHEMA_VERSION,
            provider: "airlift".into(),
            status: ProviderAuthState::Authenticated,
            account: Some(crate::protocol::AccountInfo {
                profile: Some("personal".into()),
                host: Some("work.example.test".into()),
                ..Default::default()
            }),
            accounts: Vec::new(),
            error: None,
        };
        assert!(!verify_airlift_account(&airlift_bundle, Some(&report)));
        report.account.as_mut().unwrap().profile = Some("work".into());
        assert!(verify_airlift_account(&airlift_bundle, Some(&report)));

        let native = dst.path().join("current-aws.json");
        save(&native, br#"{"AccessKeyId":"fixture-personal","SecretAccessKey":"fixture-secret","SessionToken":"fixture-session"}"#).unwrap();
        assert!(!verify_aws_credentials(&aws_bundle, &ctx).await.unwrap());
        assert!(
            import_credential(&aws_bundle, &ctx, Some("group"), false)
                .await
                .is_err()
        );
        assert_eq!(fs::read(&aws_path).unwrap(), aws_original);
        assert!(!lease_marker_path(dst.path(), "aws").exists());
        save(&native, br#"{"AccessKeyId":"fixture-key","SecretAccessKey":"fixture-secret","SessionToken":"fixture-session"}"#).unwrap();
        assert!(verify_aws_credentials(&aws_bundle, &ctx).await.unwrap());
        let marker = lease_marker_path(dst.path(), "aws");
        fs::create_dir_all(&marker).unwrap();
        assert!(
            import_credential(&aws_bundle, &ctx, Some("group"), false)
                .await
                .is_err()
        );
        assert_eq!(fs::read(&aws_path).unwrap(), aws_original);
        assert!(marker.is_dir());
        assert!(
            import_credential(&airlift_bundle, &ctx, Some("group"), true)
                .await
                .is_err()
        );
        assert_eq!(fs::read(&airlift_path).unwrap(), airlift_original);
    }

    #[test]
    fn uncommitted_credential_file_edits_restore_only_writes_they_still_own() {
        let dst = tempfile::tempdir().unwrap();
        let path = dst.path().join("credentials");
        let edit = CredentialFileEdit::install(path.clone(), None, b"imported".to_vec()).unwrap();
        drop(edit);
        assert!(!path.exists());

        save(&path, b"previous").unwrap();
        let edit = CredentialFileEdit::install(
            path.clone(),
            Some(b"previous".to_vec()),
            b"imported".to_vec(),
        )
        .unwrap();
        save(&path, b"new native selection").unwrap();
        drop(edit);
        assert_eq!(fs::read(&path).unwrap(), b"new native selection");
    }

    #[tokio::test]
    async fn portable_file_providers_roundtrip_without_clobbering_host_state() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let bin = src.path().join("fake-airlift");
        save(
            &bin,
            b"#!/bin/sh\ntest \"$1\" = whoami || exit 1\nprintf 'profile=prod.eu\napi_url=https://airlift.example.com\nemail=dana@example.test\n'",
        )
        .unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let src_ctx = test_ctx(src.path(), &bin);
        let dst_ctx = test_ctx(dst.path(), &bin);

        // Fly: carries the login date its CLI requires, preserves target wire_guard_state
        save(
            &src.path().join(".fly/config.yml"),
            b"access_token: test-token\nlast_login: 2026-01-02T03:04:05.6-08:00\nwire_guard_state:\n  peer: source-only\n",
        )
        .unwrap();
        save(
            &dst.path().join(".fly/config.yml"),
            b"access_token: old-token\nlast_login: 2020-01-01T00:00:00Z\nwire_guard_state:\n  peer: target-keep\n",
        )
        .unwrap();
        let fly_bundle = export_verified_credential("fly", &src_ctx, None)
            .await
            .unwrap();
        assert!(format!("{fly_bundle:?}").contains("[redacted]"));
        import_credential(&fly_bundle, &dst_ctx, None, false)
            .await
            .unwrap();
        let dst_fly = fs::read_to_string(dst.path().join(".fly/config.yml")).unwrap();
        assert!(dst_fly.contains("access_token: test-token"));
        assert!(dst_fly.contains("last_login: 2026-01-02T03:04:05.6-08:00"));
        assert!(!dst_fly.contains("2020-01-01"));
        assert!(dst_fly.contains("peer: target-keep"));
        assert!(!dst_fly.contains("source-only"));

        // npm: preserves unrelated .npmrc lines
        save(
            &src.path().join(".npmrc"),
            b"registry=https://registry.npmjs.org/\n//registry.npmjs.org/:_authToken=npm-tok-1\n",
        )
        .unwrap();
        save(
            &dst.path().join(".npmrc"),
            b"save-exact=true\n//registry.npmjs.org/:_authToken=old\n",
        )
        .unwrap();
        let npm_bundle = export_verified_credential("npm", &src_ctx, None)
            .await
            .unwrap();
        import_credential(&npm_bundle, &dst_ctx, None, false)
            .await
            .unwrap();
        let dst_npm = fs::read_to_string(dst.path().join(".npmrc")).unwrap();
        assert!(dst_npm.contains("save-exact=true"));
        assert!(dst_npm.contains("//registry.npmjs.org/:_authToken=npm-tok-1"));
        assert!(!dst_npm.contains("=old"));

        // airlift: preserves other profiles and target TLS overrides
        save(
            &airlift_config_path(&src_ctx).unwrap(),
            br#"default_profile = "prod.eu"

[profiles."prod.eu"]
api_url = "https://airlift.example.com"
token = "airlift_live_tok_1"
org = "acme"
ca_cert = "/source/only.pem"
insecure_skip_verify = true
"#,
        )
        .unwrap();
        save(
            &airlift_config_path(&dst_ctx).unwrap(),
            br#"default_profile = "local"

[profiles.local]
api_url = "http://127.0.0.1:8080"
token = "local_tok"

[profiles."prod.eu"]
api_url = "https://old.example.com"
token = "old_tok"
ca_cert = "/target/keep.pem"
insecure_skip_verify = true
"#,
        )
        .unwrap();
        let airlift_bundle = export_verified_credential("airlift", &src_ctx, None)
            .await
            .unwrap();
        assert_eq!(airlift_bundle.mode, SyncMode::Portable);
        import_credential(&airlift_bundle, &dst_ctx, None, false)
            .await
            .unwrap();
        let dst_airlift = fs::read_to_string(airlift_config_path(&dst_ctx).unwrap()).unwrap();
        let parsed: AirliftConfig = toml::from_str(&dst_airlift).unwrap();
        assert_eq!(parsed.default_profile, "prod.eu");
        assert_eq!(parsed.profiles["local"].token.as_deref(), Some("local_tok"));
        let synced = &parsed.profiles["prod.eu"];
        assert_eq!(synced.api_url, "https://airlift.example.com");
        assert_eq!(synced.token.as_deref(), Some("airlift_live_tok_1"));
        assert_eq!(synced.org.as_deref(), Some("acme"));
        assert_eq!(synced.ca_cert.as_deref(), Some("/target/keep.pem"));
        assert!(synced.insecure_skip_verify);
    }

    #[tokio::test]
    async fn android_fleet_sync_copies_the_borrowing_sign_in_alone() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let bin = src.path().join("unused");
        let src_ctx = test_ctx(src.path(), &bin);
        let dst_ctx = test_ctx(dst.path(), &bin);
        let path = android_fleet_path(&src_ctx).unwrap();

        assert!(
            export_verified_credential("android-fleet", &src_ctx, None)
                .await
                .is_err()
        );
        for text in ["not json", r#"{"url":"https://fleet.example.com"}"#] {
            save(&path, text.as_bytes()).unwrap();
            assert!(
                export_verified_credential("android-fleet", &src_ctx, None)
                    .await
                    .is_err()
            );
        }

        let saved = json!({"url": "https://fleet.example.com", "token": "tok-1", "name": "desk"});
        save(&path, saved.to_string().as_bytes()).unwrap();
        save(&path.with_file_name("host.json"), b"{}").unwrap();
        let bundle = export_verified_credential("android-fleet", &src_ctx, None)
            .await
            .unwrap();
        assert_eq!(bundle.mode, SyncMode::Portable);
        assert!(!format!("{bundle:?}").contains("tok-1"));
        import_credential(&bundle, &dst_ctx, None, false)
            .await
            .unwrap();
        let target = android_fleet_path(&dst_ctx).unwrap();
        let copied: Value = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
        assert_eq!(copied, saved);
        assert!(!target.with_file_name("host.json").exists());

        for url in ["http://fleet.example.com", "https://a:b@fleet.example.com"] {
            let mut bad = bundle.clone();
            bad.payload["url"] = json!(url);
            assert!(
                import_credential(&bad, &dst_ctx, None, false)
                    .await
                    .is_err(),
                "{url}"
            );
        }
    }

    #[tokio::test]
    async fn airlift_sync_rejects_missing_and_malformed_inputs() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let bin = src.path().join("fake-airlift");
        save(
            &bin,
            b"#!/bin/sh\ntest \"$1\" = whoami || exit 1\nprintf 'profile=default\napi_url=http://localhost:8080\nemail=dana@example.test\n'",
        )
        .unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let src_ctx = test_ctx(src.path(), &bin);
        let dst_ctx = test_ctx(dst.path(), &bin);
        let src_path = airlift_config_path(&src_ctx).unwrap();

        // Missing config file
        assert!(
            export_verified_credential("airlift", &src_ctx, None)
                .await
                .is_err()
        );

        // Invalid TOML
        save(&src_path, b"not = [valid").unwrap();
        assert!(
            export_verified_credential("airlift", &src_ctx, None)
                .await
                .is_err()
        );

        // Missing default profile entry
        save(&src_path, b"default_profile = \"missing\"\n").unwrap();
        assert!(
            export_verified_credential("airlift", &src_ctx, None)
                .await
                .is_err()
        );

        // Empty api_url
        save(
            &src_path,
            b"[profiles.default]\napi_url = \"\"\ntoken = \"tok\"\n",
        )
        .unwrap();
        assert!(
            export_verified_credential("airlift", &src_ctx, None)
                .await
                .is_err()
        );

        // Missing token
        save(
            &src_path,
            b"[profiles.default]\napi_url = \"https://airlift.example.com\"\n",
        )
        .unwrap();
        assert!(
            export_verified_credential("airlift", &src_ctx, None)
                .await
                .is_err()
        );

        // Valid minimal export without org (default_profile empty falls back to "default")
        save(
            &src_path,
            b"[profiles.default]\napi_url = \"http://localhost:8080\"\ntoken = \"tok_local\"\n",
        )
        .unwrap();
        let bundle = export_verified_credential("airlift", &src_ctx, None)
            .await
            .unwrap();
        assert_eq!(bundle.payload["profile"], "default");
        assert!(bundle.payload.get("org").is_none());
        import_credential(&bundle, &dst_ctx, None, false)
            .await
            .unwrap();

        // Import validation errors
        for bad_payload in [
            json!({"profile": "bad profile!", "api_url": "https://airlift.example.com", "token": "t"}),
            json!({"profile": "default", "api_url": "not-a-url", "token": "t"}),
            json!({"profile": "default", "api_url": "http://airlift.example.com", "token": "t"}),
            json!({"profile": "default", "api_url": "https://user:pass@airlift.example.com", "token": "t"}),
            json!({"profile": "default", "api_url": "https://airlift.example.com", "token": "t", "org": 123}),
        ] {
            let bad_bundle = CredentialBundle {
                provider: "airlift".into(),
                mode: SyncMode::Portable,
                payload: bad_payload,
                expires_at: None,
            };
            assert!(
                import_credential(&bad_bundle, &dst_ctx, None, false)
                    .await
                    .is_err()
            );
        }
    }

    /// Like the real CLI, `whoami` replaces an expired login with a renewed one.
    fn fake_vercel(home: &Path) -> PathBuf {
        let bin = home.join("fake-vercel");
        let dir = vercel_dir(Some(home)).unwrap();
        let script = format!(
            r#"#!/bin/sh
[ "$*" = whoami ] || exit 1
cd '{}' || exit 1
[ ! -f renewed.json ] || mv renewed.json auth.json
"#,
            dir.display()
        );
        fs::write(&bin, script).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    #[tokio::test]
    async fn vercel_leases_only_the_token_and_renews_until_a_local_sign_in() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let bin = fake_vercel(src.path());
        let src_ctx = test_ctx(src.path(), &bin);
        let dst_ctx = test_ctx(dst.path(), &bin);
        let src_dir = vercel_dir(Some(src.path())).unwrap();
        let dst_auth = vercel_dir(Some(dst.path())).unwrap().join("auth.json");
        let read_dst =
            || -> Value { serde_json::from_slice(&fs::read(&dst_auth).unwrap()).unwrap() };
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let login = |token: &str, exp: i64| {
            serde_json::to_vec(
                &json!({"token": token, "refreshToken": "v-refresh", "expiresAt": exp}),
            )
            .unwrap()
        };

        assert!(
            export_verified_credential("vercel", &src_ctx, None)
                .await
                .is_err()
        );

        // An expired source login is leased only once its CLI has renewed it.
        save(&src_dir.join("auth.json"), &login("v-old", now - 5)).unwrap();
        let err = export_verified_credential("vercel", &src_ctx, None)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("expired"), "{err}");
        save(&src_dir.join("renewed.json"), &login("v-tok-1", now + 3600)).unwrap();
        let bundle = export_verified_credential("vercel", &src_ctx, None)
            .await
            .unwrap();
        assert_eq!(bundle.mode, SyncMode::Lease);
        assert_eq!(bundle.expires_at, Some(now + 3600));
        assert!(!bundle.payload.to_string().contains("v-refresh"));

        // Nothing of an earlier login survives beside the leased token.
        save(&dst_auth, &login("v-earlier", now - 100)).unwrap();
        assert!(
            import_credential(&bundle, &dst_ctx, Some("grp"), false)
                .await
                .unwrap()
        );
        assert_eq!(read_dst(), json!({"token": "v-tok-1"}));
        assert!(is_lease_managed("vercel", Some(dst.path())));

        // The CLI caching the account name does not end the lease.
        save(
            &dst_auth,
            br#"{"token":"v-tok-1","userId":"u1","cachedUser":{"id":"u1"}}"#,
        )
        .unwrap();
        assert!(is_lease_managed("vercel", Some(dst.path())));
        let mut renewed = bundle.clone();
        renewed.payload = json!({"token": "v-tok-2"});
        assert!(
            !import_credential(&renewed, &dst_ctx, Some("other"), true)
                .await
                .unwrap()
        );
        assert!(
            import_credential(&renewed, &dst_ctx, None, true)
                .await
                .is_err()
        );
        assert!(
            import_credential(&renewed, &dst_ctx, Some("grp"), true)
                .await
                .unwrap()
        );
        assert_eq!(read_dst(), json!({"token": "v-tok-2"}));

        // A local sign-in does.
        save(&dst_auth, &login("v-local", now + 3600)).unwrap();
        assert!(!is_lease_managed("vercel", Some(dst.path())));
        assert!(
            !import_credential(&bundle, &dst_ctx, Some("grp"), true)
                .await
                .unwrap()
        );
        assert_eq!(read_dst()["token"], "v-local");

        // A classic token has no expiry; a sign-in bound to its machine cannot be copied.
        save(&src_dir.join("auth.json"), br#"{"token":"classic"}"#).unwrap();
        let classic = export_verified_credential("vercel", &src_ctx, None)
            .await
            .unwrap();
        assert!(classic.expires_at.is_some_and(|exp| exp > now + 3600));
        save(&src_dir.join("config.json"), br#"{"dpopLogin":true}"#).unwrap();
        let err = export_verified_credential("vercel", &src_ctx, None)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("bound to its machine"), "{err}");
    }

    fn script(path: PathBuf, body: &str) -> PathBuf {
        fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[tokio::test]
    async fn amp_sync_binds_the_api_key_and_preserves_the_target_store() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let expected = amp_key_id("amp-key-1");
        let bin = script(
            src.path().join("fake-amp"),
            &format!(
                r#"[ "$*" = 'account list --json' ] || exit 2
if [ -f "$HOME/block-verification" ]; then
  : > "$HOME/verifying"
  exec /bin/sleep 15
fi
if [ -f "$HOME/reject-key" ]; then printf '{{"accounts":[]}}'; exit 0; fi
grep -q 'amp-key-1' "$XDG_DATA_HOME/amp/secrets.json" || exit 2
printf '{{"accounts":[{{"userID":"{expected}","email":null,"active":true}}]}}'
"#,
            ),
        );
        let mut src_ctx = test_ctx(src.path(), &bin);
        let mut dst_ctx = test_ctx(dst.path(), &bin);
        for ctx in [&mut src_ctx, &mut dst_ctx] {
            ctx.extra_env.insert("AMP_API_KEY".into(), String::new());
            ctx.extra_env
                .insert("AMP_URL".into(), "https://amp.example.test".into());
        }
        let src_path = amp_secrets_path(&src_ctx).unwrap();
        let dst_path = amp_secrets_path(&dst_ctx).unwrap();
        let original = br#"{"apiKey@https://another.example.test/":"unchanged","apiKey@https://amp.example.test":"old-key"}"#;
        save(&src_path, original).unwrap();
        save(&dst_path, original).unwrap();

        let verified = ProviderAccount {
            id: expected,
            account: Default::default(),
            active: true,
        };
        assert!(
            export_verified_credential("amp", &src_ctx, Some(&verified))
                .await
                .is_err()
        );
        save(
            &src_path,
            br#"{"apiKey@https://amp.example.test":"amp-key-1","unrelated":"keep-on-source"}"#,
        )
        .unwrap();
        let bundle = export_verified_credential("amp", &src_ctx, Some(&verified))
            .await
            .unwrap();
        assert_eq!(
            bundle.payload,
            json!({"secrets": {"apiKey@https://amp.example.test": "amp-key-1"}})
        );

        fs::write(dst.path().join("reject-key"), "").unwrap();
        let err = import_credential(&bundle, &dst_ctx, None, false)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("did not select"));
        assert_eq!(fs::read(&dst_path).unwrap(), original);
        fs::remove_file(dst.path().join("reject-key")).unwrap();

        let blocker = dst.path().join("block-verification");
        fs::write(&blocker, "").unwrap();
        let cancel_check = |bundle: CredentialBundle, ctx: ProviderContext| {
            tokio::spawn(async move { import_credential(&bundle, &ctx, None, false).await })
        };
        let verifying = dst.path().join("verifying");
        let slot = "apiKey@https://amp.example.test";
        let original_store: Value = serde_json::from_slice(original).unwrap();
        let concurrent_edit = json!({"local": "new setting", slot: "amp-key-1"});
        let replaced_key = json!({"local": "new setting", slot: "local replacement"});
        for (previous, local_edit, restored) in [
            (Some(original.as_slice()), None, Some(original_store)),
            (None, None, None),
            (
                Some(original.as_slice()),
                Some(concurrent_edit),
                Some(json!({"local": "new setting", slot: "old-key"})),
            ),
            (
                Some(original.as_slice()),
                Some(replaced_key.clone()),
                Some(replaced_key),
            ),
        ] {
            if let Some(bytes) = previous {
                save(&dst_path, bytes).unwrap();
            } else {
                fs::remove_file(&dst_path).unwrap();
            }
            let import = cancel_check(bundle.clone(), dst_ctx.clone());
            let started = tokio::time::timeout(Duration::from_secs(3), async {
                while !verifying.exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await;
            if let Some(local_edit) = local_edit {
                save(&dst_path, &serde_json::to_vec(&local_edit).unwrap()).unwrap();
            }
            import.abort();
            assert!(import.await.unwrap_err().is_cancelled());
            started.expect("Amp never began verifying the imported key");
            let store = fs::read(&dst_path)
                .ok()
                .map(|bytes| serde_json::from_slice::<Value>(&bytes).unwrap());
            assert_eq!(store, restored);
            fs::remove_file(&verifying).unwrap();
        }
        fs::remove_file(blocker).unwrap();
        save(&dst_path, original).unwrap();
        import_credential(&bundle, &dst_ctx, None, false)
            .await
            .unwrap();
        let installed: Value = serde_json::from_slice(&fs::read(&dst_path).unwrap()).unwrap();
        assert_eq!(installed["apiKey@https://amp.example.test"], "amp-key-1");
        assert_eq!(
            installed["apiKey@https://another.example.test/"],
            "unchanged"
        );

        let invalid = b"damaged store";
        save(&dst_path, invalid).unwrap();
        assert!(
            import_credential(&bundle, &dst_ctx, None, false)
                .await
                .is_err()
        );
        assert_eq!(fs::read(&dst_path).unwrap(), invalid);
        dst_ctx
            .extra_env
            .insert("AMP_URL".into(), "https://different.example.test/".into());
        assert!(
            import_credential(&bundle, &dst_ctx, None, false)
                .await
                .is_err()
        );
        assert_eq!(fs::read(&dst_path).unwrap(), invalid);
    }

    #[tokio::test]
    async fn gh_leases_the_access_token_until_a_local_sign_in_or_sign_out() {
        use ProviderAuthState::{Authenticated, Error, Unauthenticated};
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let bin = script(
            src.path().join("fake-gh"),
            r#"case "$1 $2" in
  "auth token")
    [ "$3 $4" = '--hostname git.example.test' ] || exit 2
    login=octo
    if [ "$5" = '--user' ]; then login="$6"
    elif [ -f "$HOME/active" ]; then login=$(cat "$HOME/active"); fi
    if [ "$5" != '--user' ] && [ -f "$HOME/fail-active-token" ]; then
      /bin/rm "$HOME/fail-active-token"
      exit 3
    fi
    if [ "$login" = 'bob' ]; then cat "$HOME/bob-token"; else cat "$HOME/token"; fi ;;
  "auth status")
    if [ -f "$HOME/status.json" ]; then
      cat "$HOME/status.json"
    elif [ ! -f "$HOME/token" ]; then
      echo '{"hosts":{}}'
    elif [ "$(cat "$HOME/active")" = 'bob' ]; then
      echo '{"hosts":{"git.example.test":[{"login":"octo","state":"success","active":false},{"login":"bob","state":"success","active":true}]}}'
    else
      echo '{"hosts":{"git.example.test":[{"login":"octo","state":"success","active":true},{"login":"bob","state":"success","active":false}]}}'
    fi ;;
  "api --hostname")
    [ "$GH_TOKEN" = "$GH_ENTERPRISE_TOKEN" ] || exit 3
    if [ -f "$HOME/sign-in-during-owner-check" ]; then
      /bin/rm "$HOME/sign-in-during-owner-check"
      printf 'gho_local\n' > "$HOME/token"
      printf octo > "$HOME/active"
    fi
    case "$GH_ENTERPRISE_TOKEN" in
      fixture-other) echo bob ;;
      gho_*) echo octo ;;
      *) exit 3 ;;
    esac ;;
  "auth login")
    read -r token
    if [ -f "$HOME/fail-install" ]; then
      /bin/rm "$HOME/fail-install"
      exit 3
    fi
    if [ "$token" = fixture-other ]; then
      printf '%s\n' "$token" > "$HOME/bob-token"
      printf bob > "$HOME/active"
    else
      printf '%s\n' "$token" > "$HOME/token"
      printf octo > "$HOME/active"
    fi ;;
  "auth switch")
    if [ -f "$HOME/fail-restore" ]; then
      /bin/rm "$HOME/fail-restore"
      exit 3
    fi
    printf '%s' "$6" > "$HOME/active" ;;
esac
"#,
        );
        let src_ctx = test_ctx(src.path(), &bin);
        let dst_ctx = test_ctx(dst.path(), &bin);
        let host = "git.example.test";
        let verified = ProviderAccount {
            id: "octo".into(),
            account: crate::protocol::AccountInfo {
                host: Some(host.into()),
                ..Default::default()
            },
            active: true,
        };
        let now = OffsetDateTime::now_utc();
        let source = |token: &str, expires: Option<OffsetDateTime>| {
            let mut entry = json!({"active": true, "state": "success", "login": "octo"});
            if let Some(at) = expires {
                entry["tokenExpiresAt"] = json!(at.format(&Rfc3339).unwrap());
            }
            fs::write(src.path().join("token"), format!("{token}\n")).unwrap();
            let status = json!({"hosts": {host: [entry]}}).to_string();
            fs::write(src.path().join("status.json"), status).unwrap();
        };
        let held = || fs::read_to_string(dst.path().join("token")).unwrap();
        let managed = || is_lease_managed("gh", Some(dst.path()));

        source("gho_plain", None);
        let plain = export_verified_credential("gh", &src_ctx, Some(&verified))
            .await
            .unwrap();
        assert!(plain.expires_at.unwrap() > now.unix_timestamp() + 3600);
        source("gho_old", Some(now - time::Duration::minutes(1)));
        assert!(
            export_verified_credential("gh", &src_ctx, Some(&verified))
                .await
                .is_err()
        );
        source("gho_1", Some(now + time::Duration::hours(8)));
        let bundle = export_verified_credential("gh", &src_ctx, Some(&verified))
            .await
            .unwrap();
        assert_eq!(bundle.mode, SyncMode::Lease);
        assert_eq!(bundle.expires_at, Some(now.unix_timestamp() + 8 * 3600));

        assert!(
            import_credential(&bundle, &dst_ctx, Some("grp"), false)
                .await
                .unwrap()
        );
        assert_eq!(held(), "gho_1\n");
        fs::write(dst.path().join("bob-token"), "local-bob\n").unwrap();
        settle_gh_lease(&dst_ctx, Authenticated).await;
        settle_gh_lease(&dst_ctx, Error).await;
        assert!(managed());

        source("gho_2", Some(now + time::Duration::hours(16)));
        let renewed = export_verified_credential("gh", &src_ctx, Some(&verified))
            .await
            .unwrap();
        fs::write(dst.path().join("active"), "bob").unwrap();
        settle_gh_lease(&dst_ctx, Authenticated).await;
        assert!(managed(), "switching away must keep the lease");
        let mut different_host = renewed.clone();
        different_host.payload["host"] = json!("other.example.test");
        let error = import_credential(&different_host, &dst_ctx, Some("grp"), true)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("different host"));
        let mut different_account = renewed.clone();
        different_account.payload["token"] = json!("fixture-other");
        let error = import_credential(&different_account, &dst_ctx, Some("grp"), true)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("different account"));
        assert_eq!(
            fs::read_to_string(dst.path().join("bob-token")).unwrap(),
            "local-bob\n"
        );
        assert_eq!(held(), "gho_1\n");

        fs::write(dst.path().join("fail-active-token"), "").unwrap();
        for (group, accepted) in [("other", false), ("grp", true)] {
            let result = import_credential(&renewed, &dst_ctx, Some(group), true).await;
            assert_eq!(result.unwrap(), accepted, "{group}");
        }
        assert_eq!(held(), "gho_2\n");
        assert_eq!(
            fs::read_to_string(dst.path().join("active")).unwrap(),
            "bob"
        );
        assert!(
            import_credential(&renewed, &dst_ctx, Some("grp"), true)
                .await
                .unwrap()
        );

        source("gho_3", Some(now + time::Duration::hours(20)));
        let renewed = export_verified_credential("gh", &src_ctx, Some(&verified))
            .await
            .unwrap();
        fs::write(dst.path().join("fail-restore"), "").unwrap();
        assert!(
            import_credential(&renewed, &dst_ctx, Some("grp"), true)
                .await
                .is_err()
        );
        assert_eq!(held(), "gho_3\n");
        assert_eq!(
            fs::read_to_string(dst.path().join("active")).unwrap(),
            "octo"
        );
        settle_gh_lease(&dst_ctx, Authenticated).await;
        assert!(
            managed(),
            "the pending update still owns the installed token"
        );
        source("gho_4", Some(now + time::Duration::hours(24)));
        let renewed = export_verified_credential("gh", &src_ctx, Some(&verified))
            .await
            .unwrap();
        fs::write(dst.path().join("fail-install"), "").unwrap();
        assert!(
            import_credential(&renewed, &dst_ctx, Some("grp"), true)
                .await
                .is_err()
        );
        assert_eq!(held(), "gho_3\n");
        assert!(
            import_credential(&renewed, &dst_ctx, Some("grp"), true)
                .await
                .unwrap()
        );
        assert_eq!(
            fs::read_to_string(dst.path().join("active")).unwrap(),
            "bob"
        );

        source("gho_5", Some(now + time::Duration::hours(30)));
        let renewed = export_verified_credential("gh", &src_ctx, Some(&verified))
            .await
            .unwrap();
        fs::write(dst.path().join("fail-restore"), "").unwrap();
        assert!(
            import_credential(&renewed, &dst_ctx, Some("grp"), true)
                .await
                .is_err()
        );
        // Explicitly selecting the leased account cancels the unfinished switch-back.
        crate::providers::ProviderAdapter::switch_account(
            &GhProvider,
            &dst_ctx,
            "octo",
            GH_LEASE_TIMEOUT,
        )
        .await
        .unwrap();
        assert!(
            import_credential(&renewed, &dst_ctx, Some("grp"), true)
                .await
                .unwrap()
        );
        assert_eq!(
            fs::read_to_string(dst.path().join("active")).unwrap(),
            "octo"
        );

        // A native sign-in can finish after GitHub begins verifying the incoming token.
        fs::write(dst.path().join("sign-in-during-owner-check"), "").unwrap();
        assert!(
            !import_credential(&renewed, &dst_ctx, Some("grp"), true)
                .await
                .unwrap()
        );
        assert_eq!(held(), "gho_local\n");
        assert_eq!(
            fs::read_to_string(dst.path().join("active")).unwrap(),
            "octo"
        );
        settle_gh_lease(&dst_ctx, Authenticated).await;
        assert!(!managed());

        import_credential(&renewed, &dst_ctx, Some("grp"), false)
            .await
            .unwrap();
        assert!(managed());
        settle_gh_lease(&dst_ctx, Unauthenticated).await;
        assert!(
            managed(),
            "an unrelated host check must not clear this lease"
        );
        fs::remove_file(dst.path().join("token")).unwrap();
        settle_gh_lease(&dst_ctx, Unauthenticated).await;
        assert!(!managed());
    }

    #[tokio::test]
    async fn an_idle_claude_source_renews_before_it_is_leased() {
        let src = tempfile::tempdir().unwrap();
        let creds = src.path().join(".claude/.credentials.json");
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let login = |token: &str, exp: i64| {
            json!({"claudeAiOauth": {"accessToken": token, "refreshToken": "r", "expiresAt": exp * 1000}})
                .to_string()
        };
        // Like the real CLI, only a run that calls the service renews the login.
        let bin = script(
            src.path().join("fake-claude"),
            r#"[ "$1" = auth ] && { echo '{"loggedIn":true}'; exit 0; }
cp "$HOME/renewed.json" "$HOME/.claude/.credentials.json"
"#,
        );
        let ctx = test_ctx(src.path(), &bin);
        fs::write(src.path().join("renewed.json"), login("new", now + 28_800)).unwrap();

        save(&creds, login("fresh", now + 900).as_bytes()).unwrap();
        let bundle = export_verified_credential("claude", &ctx, None)
            .await
            .unwrap();
        assert_eq!(bundle.payload["claudeAiOauth"]["accessToken"], "fresh");

        for left in [240, -600] {
            save(&creds, login("old", now + left).as_bytes()).unwrap();
            let bundle = export_verified_credential("claude", &ctx, None)
                .await
                .unwrap();
            assert_eq!(bundle.payload["claudeAiOauth"]["accessToken"], "new");
        }
    }

    #[tokio::test]
    async fn lease_providers_strip_refresh_tokens_and_respect_local_override() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let bin = fake_aws(src.path());
        let src_ctx = test_ctx(src.path(), &bin);
        let dst_ctx = test_ctx(dst.path(), &bin);

        // Claude: strips refreshToken, preserves target mcpOAuth, stops renewal on local edit
        let future_ms = (OffsetDateTime::now_utc().unix_timestamp() + 3600) * 1000;
        save(
            &src.path().join(".claude/.credentials.json"),
            serde_json::to_vec(&json!({
                "claudeAiOauth": {
                    "accessToken": "cl-access-1",
                    "refreshToken": "cl-refresh-secret",
                    "expiresAt": future_ms,
                    "subscriptionType": "max"
                }
            }))
            .unwrap()
            .as_slice(),
        )
        .unwrap();
        save(
            &dst.path().join(".claude/.credentials.json"),
            br#"{"mcpOAuth":{"local":"keep"}}"#,
        )
        .unwrap();
        let claude_bundle = export_verified_credential("claude", &src_ctx, None)
            .await
            .unwrap();
        assert!(
            claude_bundle.payload["claudeAiOauth"]
                .get("refreshToken")
                .is_none()
        );
        import_credential(&claude_bundle, &dst_ctx, Some("grp1"), false)
            .await
            .unwrap();
        assert!(is_lease_managed("claude", Some(dst.path())));
        let dst_cl = fs::read_to_string(dst.path().join(".claude/.credentials.json")).unwrap();
        assert!(dst_cl.contains("cl-access-1"));
        assert!(dst_cl.contains("\"local\":\"keep\"") || dst_cl.contains("\"local\": \"keep\""));
        assert!(!dst_cl.contains("cl-refresh-secret"));
        // Renewal succeeds while unmodified
        assert!(
            import_credential(&claude_bundle, &dst_ctx, Some("grp1"), true)
                .await
                .unwrap()
        );
        // The CLI saving an MCP sign-in beside the login does not end the lease
        let mut file: Value = serde_json::from_str(&dst_cl).unwrap();
        file["mcpOAuth"]["server"] = json!({"accessToken": ""});
        save(
            &dst.path().join(".claude/.credentials.json"),
            file.to_string().as_bytes(),
        )
        .unwrap();
        assert!(is_lease_managed("claude", Some(dst.path())));
        assert!(
            import_credential(&claude_bundle, &dst_ctx, Some("grp1"), true)
                .await
                .unwrap()
        );
        // Local edit breaks lease
        save(
            &dst.path().join(".claude/.credentials.json"),
            b"{\"local\":true}",
        )
        .unwrap();
        assert!(!is_lease_managed("claude", Some(dst.path())));
        assert!(
            !import_credential(&claude_bundle, &dst_ctx, Some("grp1"), true)
                .await
                .unwrap()
        );

        // AWS: export from login cache + import preserving non-default profiles + lease guard
        let future_rfc = (OffsetDateTime::now_utc() + time::Duration::minutes(15))
            .format(&Rfc3339)
            .unwrap();
        save(
            &src.path()
                .join(".aws/login/cache")
                .join(crate::providers::tools::aws::cache_filename(AWS_CALLER)),
            serde_json::to_vec(&json!({
                "accessToken": {
                    "accessKeyId": "ASIA1",
                    "secretAccessKey": "SEC1",
                    "sessionToken": "TOK1",
                    "expiresAt": future_rfc
                },
                "refreshToken": "do-not-export"
            }))
            .unwrap()
            .as_slice(),
        )
        .unwrap();
        save(
            &src.path().join("current-aws.json"),
            br#"{"AccessKeyId":"ASIA1","SecretAccessKey":"SEC1","SessionToken":"TOK1"}"#,
        )
        .unwrap();
        let aws_bundle = export_verified_credential("aws", &src_ctx, None)
            .await
            .unwrap();
        assert!(aws_bundle.payload.get("refreshToken").is_none());
        assert!(aws_bundle.expires_at.is_some());
        assert_eq!(
            aws_bundle.payload["principal"],
            "arn:aws:sts::123456789012:assumed-role/Admin"
        );
        fs::copy(
            src.path().join("current-aws.json"),
            dst.path().join("current-aws.json"),
        )
        .unwrap();
        save(
            &dst.path().join(".aws/credentials"),
            b"[prod]\naws_access_key_id = PRODKEY\n",
        )
        .unwrap();
        assert!(
            import_credential(&aws_bundle, &dst_ctx, Some("grp2"), false)
                .await
                .unwrap()
        );
        assert!(is_lease_managed("aws", Some(dst.path())));
        let dst_aws = fs::read_to_string(dst.path().join(".aws/credentials")).unwrap();
        assert!(dst_aws.contains("[prod]"));
        assert!(dst_aws.contains("PRODKEY"));
        assert!(dst_aws.contains("aws_access_key_id = ASIA1"));
        let creds_path = dst.path().join(".aws/credentials");
        let edited = dst_aws.replace("PRODKEY", "UPDATED-PRODKEY");
        save(&creds_path, edited.as_bytes()).unwrap();
        assert!(is_lease_managed("aws", Some(dst.path())));
        assert!(
            import_credential(&aws_bundle, &dst_ctx, Some("grp2"), true)
                .await
                .unwrap()
        );
        assert!(
            fs::read_to_string(&creds_path)
                .unwrap()
                .contains("UPDATED-PRODKEY")
        );
        assert!(
            !import_credential(&aws_bundle, &dst_ctx, Some("other"), true)
                .await
                .unwrap()
        );

        // AWS lease cleanup removes [default] and lease marker while preserving non-default profiles
        clear_aws_lease(&dst_ctx).unwrap();
        assert!(!is_lease_managed("aws", Some(dst.path())));
        let after_clear = fs::read_to_string(dst.path().join(".aws/credentials")).unwrap();
        assert!(after_clear.contains("[prod]"));
        assert!(after_clear.contains("PRODKEY"));
        assert!(!after_clear.contains("[default]"));
        assert!(!after_clear.contains("ASIA1"));
    }

    #[tokio::test]
    async fn aws_export_rejects_stale_login_sessions_and_propagates_session_expiry() {
        use crate::providers::tools::aws;
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;

        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let bin = fake_aws(src.path());
        let src_ctx = test_ctx(src.path(), &bin);
        let dst_ctx = test_ctx(dst.path(), &bin);
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let future_rfc = (OffsetDateTime::now_utc() + time::Duration::minutes(15))
            .format(&Rfc3339)
            .unwrap();
        let make_jwt = |iat: i64| {
            let hdr = URL_SAFE_NO_PAD.encode(r#"{"alg":"ES256","typ":"JWT"}"#);
            let body = URL_SAFE_NO_PAD.encode(
                json!({
                    "iat": iat,
                    "exp": iat + 900,
                    "sub": "arn:aws:sts::123456789012:assumed-role/Admin/dana"
                })
                .to_string(),
            );
            format!("{hdr}.{body}.sig")
        };

        let cache_file = src
            .path()
            .join(".aws/login/cache")
            .join(aws::cache_filename(AWS_CALLER));
        save(
            &src.path().join(".aws/config"),
            b"[default]\nlogin_session = arn:aws:sts::123456789012:assumed-role/Admin/dana\n",
        )
        .unwrap();

        // Stale (>12h) login session is rejected even when the 15-minute accessToken is fresh
        save(
            &cache_file,
            serde_json::to_vec(&json!({
                "accessToken": {
                    "accessKeyId": "ASIASTALE",
                    "secretAccessKey": "SECSTALE",
                    "sessionToken": "TOKSTALE",
                    "expiresAt": future_rfc
                },
                "idToken": make_jwt(now - aws::LOGIN_SESSION_MAX_AGE_SECS - 3600),
                "refreshToken": "do-not-export"
            }))
            .unwrap()
            .as_slice(),
        )
        .unwrap();
        let err = export_verified_credential("aws", &src_ctx, None)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("12-hour limit"),
            "unexpected error: {err}"
        );

        // Fresh login session exports session_expires_at and caps expires_at to the 12h ceiling
        let near_ceiling_iat = now - aws::LOGIN_SESSION_MAX_AGE_SECS + 300;
        let expected_session_exp = near_ceiling_iat + aws::LOGIN_SESSION_MAX_AGE_SECS;
        save(
            &cache_file,
            serde_json::to_vec(&json!({
                "accessToken": {
                    "accessKeyId": "ASIAFRESH",
                    "secretAccessKey": "SECFRESH",
                    "sessionToken": "TOKFRESH",
                    "expiresAt": future_rfc
                },
                "idToken": make_jwt(near_ceiling_iat),
                "refreshToken": "do-not-export"
            }))
            .unwrap()
            .as_slice(),
        )
        .unwrap();
        let stray = cache_file.with_file_name("unrelated-session.json");
        fs::rename(&cache_file, &stray).unwrap();
        let missing = export_verified_credential("aws", &src_ctx, None)
            .await
            .unwrap_err();
        assert!(
            missing
                .to_string()
                .contains("no AWS login cache for the verified profile")
        );
        fs::rename(&stray, &cache_file).unwrap();
        let current = src.path().join("current-aws.json");
        save(
            &current,
            br#"{"AccessKeyId":"OTHER","SecretAccessKey":"SECFRESH","SessionToken":"TOKFRESH"}"#,
        )
        .unwrap();
        let mismatch = export_verified_credential("aws", &src_ctx, None)
            .await
            .unwrap_err();
        assert!(mismatch.to_string().contains("does not match"));
        save(&current, br#"{"AccessKeyId":"ASIAFRESH","SecretAccessKey":"SECFRESH","SessionToken":"TOKFRESH"}"#).unwrap();
        let bundle = export_verified_credential("aws", &src_ctx, None)
            .await
            .unwrap();
        assert_eq!(bundle.expires_at, Some(expected_session_exp));
        assert_eq!(
            bundle
                .payload
                .get("session_expires_at")
                .and_then(Value::as_i64),
            Some(expected_session_exp)
        );

        // Target persists session_expires_at in the lease marker and detects expiry at/after ceiling
        fs::copy(current, dst.path().join("current-aws.json")).unwrap();
        import_credential(&bundle, &dst_ctx, Some("grp-exp"), false)
            .await
            .unwrap();
        assert_eq!(
            aws_lease_session_expires_at(dst.path()),
            Some(expected_session_exp)
        );
        assert!(aws::check_session_freshness(&dst_ctx, None, expected_session_exp - 1).is_none());
        let expired = aws::check_session_freshness(&dst_ctx, None, expected_session_exp).unwrap();
        assert_eq!(expired.code, "session_expired");
    }

    #[test]
    fn aws_principal_matches_role_sessions_without_matching_other_roles_or_accounts() {
        let original = aws_principal(AWS_CALLER).unwrap();
        assert_eq!(
            aws_principal("arn:aws:sts::123456789012:assumed-role/Admin/next").unwrap(),
            original
        );
        assert_ne!(
            aws_principal("arn:aws:sts::123456789012:assumed-role/Other/dana").unwrap(),
            original
        );
        assert_ne!(
            aws_principal("arn:aws:sts::123456789013:assumed-role/Admin/dana").unwrap(),
            original
        );
        let user = "arn:aws:iam::123456789012:user/dana";
        assert_eq!(aws_principal(user).unwrap(), user);
        assert!(aws_principal("arn:aws:sts::123456789012:assumed-role/Admin").is_err());
        assert!(aws_principal("malformed").is_err());
    }

    #[tokio::test]
    async fn cli_backed_providers_export_and_import() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();

        // Fake docker binary + config.json auths
        let docker_bin = src.path().join("fake-docker");
        fs::write(
            &docker_bin,
            "#!/bin/sh\ncat > \"$HOME/docker-imported.txt\"\n",
        )
        .unwrap();
        fs::set_permissions(&docker_bin, fs::Permissions::from_mode(0o755)).unwrap();
        save(
            &src.path().join(".docker/config.json"),
            serde_json::to_vec(&json!({
                "auths": {
                    "https://index.docker.io/v1/": {
                        "auth": B64.encode("alice:dckr_pat_999")
                    }
                }
            }))
            .unwrap()
            .as_slice(),
        )
        .unwrap();
        let docker_bundle =
            export_verified_credential("docker", &test_ctx(src.path(), &docker_bin), None)
                .await
                .unwrap();
        assert_eq!(docker_bundle.payload["username"], "alice");
        import_credential(
            &docker_bundle,
            &test_ctx(dst.path(), &docker_bin),
            None,
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            fs::read_to_string(dst.path().join("docker-imported.txt"))
                .unwrap()
                .trim(),
            "dckr_pat_999"
        );

        // Unsupported provider rejected
        assert!(
            export_verified_credential("agy", &test_ctx(src.path(), &docker_bin), None)
                .await
                .is_err()
        );
        assert!(
            import_credential(
                &CredentialBundle {
                    provider: "agy".into(),
                    mode: SyncMode::None,
                    payload: json!({}),
                    expires_at: None,
                },
                &test_ctx(dst.path(), &docker_bin),
                None,
                false,
            )
            .await
            .is_err()
        );
    }
}

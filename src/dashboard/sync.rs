//! Portable credential export/import and owner-backed short-lived leasing for fleet sync.
//!
//! Credentials flow only over the authenticated hub<->machine WebSocket (`HubMessage`) and are
//! never written to hub disk or logs. Rotating providers (`aws`, `claude`, `gh`, `vercel`) export only short-lived
//! access credentials; the source machine retains its refresh token and renews targets centrally.
use crate::{
    error::{AuthError, Result},
    protocol::ProviderAuthState,
    providers::ProviderContext,
};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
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
}

fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    #[cfg(unix)]
    {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let mut f = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        fs::write(&tmp, bytes)?;
    }
    fs::rename(&tmp, path)?;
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
        // Only the GitHub CLI can read its keyring. `settle_gh_lease` removes a stale marker.
        "gh" => true,
        _ => leased_content(provider, home).is_some_and(|bytes| digest(&bytes) == marker.digest),
    })
}

/// Forget a GitHub lease once this machine has signed out or signed in on its own.
pub(crate) async fn settle_gh_lease(ctx: &ProviderContext, status: ProviderAuthState) {
    let Ok(home) = home_dir(ctx) else { return };
    let Some(marker) = read_marker(&home, "gh") else {
        return;
    };
    let replaced = match status {
        ProviderAuthState::Authenticated => gh_token(ctx, &gh_host())
            .await
            .is_ok_and(|token| digest(token.as_bytes()) != marker.digest),
        ProviderAuthState::Unauthenticated => true,
        _ => false,
    };
    if replaced {
        let _ = fs::remove_file(lease_marker_path(&home, "gh"));
    }
}

pub(crate) fn aws_lease_session_expires_at(home: &Path) -> Option<i64> {
    is_lease_managed("aws", Some(home))
        .then(|| read_marker(home, "aws"))??
        .session_expires_at
}

pub(crate) fn clear_aws_lease(ctx: &ProviderContext) -> Result<()> {
    let home = home_dir(ctx)?;
    if !is_lease_managed("aws", ctx.home.as_deref()) {
        return Ok(());
    }
    let creds_path = home.join(".aws/credentials");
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
    current: Option<Vec<u8>>,
) -> Result<bool> {
    let marker = read_marker(&home_dir(ctx)?, provider);
    Ok(marker.is_some_and(|marker| {
        Some(marker.group.as_str()) == group
            && current.is_some_and(|bytes| digest(&bytes) == marker.digest)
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
    let mode = sync_mode(provider);
    if mode == SyncMode::None {
        return Err(AuthError::InvalidInput(format!(
            "{provider} does not support credential sync"
        )));
    }
    match provider {
        "airlift" => export_airlift(ctx),
        "android-fleet" => export_android_fleet(ctx),
        "gh" => export_gh(ctx).await,
        "amp" => export_amp(ctx),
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
async fn gh_token(ctx: &ProviderContext, host: &str) -> Result<String> {
    let mut cmd = cmd_for(ctx);
    cmd.args(["auth", "token", "--hostname", host]);
    Ok(run_capture(cmd, None).await?.trim().to_owned())
}

async fn export_gh(ctx: &ProviderContext) -> Result<CredentialBundle> {
    let host = gh_host();
    let token = gh_token(ctx, &host).await?;
    if token.is_empty() {
        return Err(AuthError::InvalidInput("no GitHub CLI token found".into()));
    }
    let mut cmd = cmd_for(ctx);
    cmd.args([
        "auth",
        "status",
        "--hostname",
        &host,
        "--active",
        "--json",
        "hosts",
    ]);
    let status: Value = serde_json::from_str(&run_capture(cmd, None).await?)?;
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let expires_at = match status["hosts"][&host][0]["tokenExpiresAt"].as_str() {
        Some(text) => match OffsetDateTime::parse(text, &Rfc3339) {
            Ok(exp) if exp.unix_timestamp() > now => exp.unix_timestamp(),
            _ => return Err(bad("GitHub access token is expired")),
        },
        None => now + NO_EXPIRY_RECHECK_SECS,
    };
    Ok(CredentialBundle {
        provider: "gh".into(),
        mode: SyncMode::Lease,
        payload: json!({ "host": host, "token": token }),
        expires_at: Some(expires_at),
    })
}

fn amp_secrets_path(ctx: &ProviderContext) -> Result<PathBuf> {
    Ok(xdg_dir(ctx.home.as_deref(), "XDG_DATA_HOME", ".local/share")?.join("amp/secrets.json"))
}

fn export_amp(ctx: &ProviderContext) -> Result<CredentialBundle> {
    let path = amp_secrets_path(ctx)?;
    let Ok(raw) = fs::read_to_string(&path) else {
        return Err(bad("no Amp credentials found"));
    };
    let data: Value = serde_json::from_str(&raw)?;
    let Some(obj) = data.as_object().filter(|m| !m.is_empty()) else {
        return Err(bad("Amp credentials file is empty"));
    };
    Ok(CredentialBundle {
        provider: "amp".into(),
        mode: SyncMode::Portable,
        payload: json!({ "secrets": obj }),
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

/// Profile names in the Airlift configuration and the currently selected one.
pub(crate) fn airlift_profiles(ctx: &ProviderContext) -> Result<(Vec<String>, String)> {
    let empty = |default: String| (Vec::new(), default);
    let Ok(path) = airlift_config_path(ctx) else {
        return Ok(empty("default".into()));
    };
    let Ok(text) = fs::read_to_string(path) else {
        return Ok(empty("default".into()));
    };
    let cfg: AirliftConfig = toml::from_str(&text).map_err(|_| bad("invalid Airlift config"))?;
    let selected = ctx
        .extra_env
        .get("AIRLIFT_PROFILE")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            (ctx.home.is_none())
                .then(|| std::env::var("AIRLIFT_PROFILE").ok())
                .flatten()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| {
            if cfg.default_profile.is_empty() {
                "default".to_owned()
            } else {
                cfg.default_profile.clone()
            }
        });
    Ok((cfg.profiles.into_keys().collect(), selected))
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

fn export_airlift(ctx: &ProviderContext) -> Result<CredentialBundle> {
    let path = airlift_config_path(ctx)?;
    let Ok(text) = fs::read_to_string(&path) else {
        return Err(bad("no Airlift credentials found"));
    };
    let cfg: AirliftConfig = toml::from_str(&text).map_err(|_| bad("invalid Airlift config"))?;
    let active = if ctx.home.is_none() {
        std::env::var("AIRLIFT_PROFILE")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    } else {
        None
    }
    .unwrap_or_else(|| {
        if cfg.default_profile.is_empty() {
            "default".to_owned()
        } else {
            cfg.default_profile.clone()
        }
    });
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

async fn export_aws(ctx: &ProviderContext) -> Result<CredentialBundle> {
    use crate::providers::tools::aws;

    // Trigger native refresh via STS check first so login cache holds fresh STS creds.
    let mut cmd = cmd_for(ctx);
    cmd.args(["sts", "get-caller-identity", "--output", "json"])
        .env("AWS_PAGER", "")
        .env("AWS_CLI_AUTO_PROMPT", "off");
    let sts_out = run_capture(cmd, None).await?;
    let caller_arn = serde_json::from_str::<Value>(&sts_out)
        .ok()
        .and_then(|v| v.get("Arn").and_then(Value::as_str).map(ToOwned::to_owned));

    let Some(cache_dir) = aws::login_cache_dir(ctx) else {
        return Err(bad("cannot locate AWS login cache directory"));
    };
    let now = OffsetDateTime::now_utc().unix_timestamp();

    let mut candidates: Vec<PathBuf> = Vec::new();
    let profile = aws::active_profile(ctx);
    let profile_name = profile.as_deref().unwrap_or("default");
    if let Some(session_arn) = aws::config_login_session(ctx, profile_name) {
        let p = cache_dir.join(aws::cache_filename(&session_arn));
        if p.is_file() {
            candidates.push(p);
        }
    }
    if candidates.is_empty()
        && let Some(arn) = caller_arn.as_deref()
    {
        let p = cache_dir.join(aws::cache_filename(arn));
        if p.is_file() {
            candidates.push(p);
        }
    }
    if candidates.is_empty() {
        let Ok(entries) = fs::read_dir(&cache_dir) else {
            return Err(bad("no AWS login cache found on source host"));
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) == Some("json") {
                candidates.push(p);
            }
        }
    }

    let mut best: Option<(i64, Value)> = None;
    let mut saw_stale_session = false;
    for p in candidates {
        let Ok(text) = fs::read_to_string(&p) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let Some(at) = val.get("accessToken").and_then(Value::as_object) else {
            continue;
        };
        let (Some(key_id), Some(secret), Some(session), Some(exp_str)) = (
            at.get("accessKeyId").and_then(Value::as_str),
            at.get("secretAccessKey").and_then(Value::as_str),
            at.get("sessionToken").and_then(Value::as_str),
            at.get("expiresAt").and_then(Value::as_str),
        ) else {
            continue;
        };
        let Ok(exp_dt) = OffsetDateTime::parse(exp_str, &Rfc3339) else {
            continue;
        };
        let mut exp = exp_dt.unix_timestamp();
        if exp <= now + 30 {
            continue;
        }
        let session_expires_at = aws::parse_id_token_claims(&val)
            .map(|c| c.iat.saturating_add(aws::LOGIN_SESSION_MAX_AGE_SECS));
        if let Some(session_exp) = session_expires_at {
            if session_exp <= now + 30 {
                saw_stale_session = true;
                continue;
            }
            exp = exp.min(session_exp);
        }
        if best.as_ref().is_none_or(|(b_exp, _)| exp > *b_exp) {
            let mut payload = json!({
                "access_key_id": key_id,
                "secret_access_key": secret,
                "session_token": session,
            });
            if let Some(session_exp) = session_expires_at {
                payload["session_expires_at"] = json!(session_exp);
            }
            best = Some((exp, payload));
        }
    }
    let Some((exp, payload)) = best else {
        if saw_stale_session {
            return Err(bad(
                "AWS login session exceeded the 12-hour limit; re-authenticate with `aws login`",
            ));
        }
        return Err(bad("no active AWS STS session in login cache"));
    };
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
    if expected == SyncMode::None || expected != bundle.mode {
        return Err(AuthError::InvalidInput(format!(
            "invalid sync bundle for {}",
            bundle.provider
        )));
    }
    match bundle.provider.as_str() {
        "airlift" => import_airlift(bundle, ctx).map(|()| true),
        "android-fleet" => import_android_fleet(bundle, ctx).map(|()| true),
        "gh" => import_gh(bundle, ctx, group, renew).await,
        "amp" => import_amp(bundle, ctx).map(|()| true),
        "npm" => import_npm(bundle, ctx).map(|()| true),
        "vercel" => import_vercel(bundle, ctx, group, renew),
        "fly" => import_fly(bundle, ctx).map(|()| true),
        "docker" => import_docker(bundle, ctx).await.map(|()| true),
        "aws" => import_aws(bundle, ctx, group, renew),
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
    if renew {
        let current = gh_token(ctx, host).await.ok().map(String::into_bytes);
        if !may_renew(ctx, "gh", group, current)? {
            return Ok(false);
        }
    }
    let mut cmd = cmd_for(ctx);
    cmd.args(["auth", "login", "--hostname", host, "--with-token"]);
    let _ = run_capture(cmd, Some(&format!("{token}\n"))).await?;
    if let Some(g) = group {
        write_marker(&home_dir(ctx)?, "gh", g, token.as_bytes(), None)?;
    }
    Ok(true)
}

fn import_amp(bundle: &CredentialBundle, ctx: &ProviderContext) -> Result<()> {
    let Some(incoming) = bundle.payload.get("secrets").and_then(Value::as_object) else {
        return Err(bad("missing Amp secrets"));
    };
    let path = amp_secrets_path(ctx)?;
    let mut existing = fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<Map<String, Value>>(&s).ok())
        .unwrap_or_default();
    for (k, v) in incoming {
        existing.insert(k.clone(), v.clone());
    }
    let body = serde_json::to_vec_pretty(&existing)?;
    save(&path, &body)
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
            leased_content("vercel", ctx.home.as_deref()),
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

fn import_airlift(bundle: &CredentialBundle, ctx: &ProviderContext) -> Result<()> {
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
    let path = airlift_config_path(ctx)?;
    let mut cfg = fs::read_to_string(&path)
        .ok()
        .and_then(|s| toml::from_str::<AirliftConfig>(&s).ok())
        .unwrap_or_default();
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
    let encoded = format_airlift_config(&cfg)?;
    save(&path, encoded.as_bytes())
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

fn merge_ini_default(existing: &str, kvs: &[(&str, &str)]) -> String {
    let mut out = Vec::new();
    let mut in_default = false;
    let mut wrote_default = false;
    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_default {
                in_default = false;
            }
            if trimmed == "[default]" {
                in_default = true;
                wrote_default = true;
                out.push("[default]".to_owned());
                for (k, v) in kvs {
                    out.push(format!("{k} = {v}"));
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
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_default = trimmed == "[default]";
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

fn import_aws(
    bundle: &CredentialBundle,
    ctx: &ProviderContext,
    group: Option<&str>,
    renew: bool,
) -> Result<bool> {
    let home = home_dir(ctx)?;
    let creds_path = home.join(".aws/credentials");
    if renew
        && !may_renew(
            ctx,
            "aws",
            group,
            leased_content("aws", ctx.home.as_deref()),
        )?
    {
        return Ok(false);
    }
    let key_id = req_str(&bundle.payload, "access_key_id")?;
    let secret = req_str(&bundle.payload, "secret_access_key")?;
    let session = req_str(&bundle.payload, "session_token")?;
    let session_expires_at = bundle
        .payload
        .get("session_expires_at")
        .and_then(Value::as_i64);
    let existing = fs::read_to_string(&creds_path).unwrap_or_default();
    let merged = merge_ini_default(
        &existing,
        &[
            ("aws_access_key_id", key_id),
            ("aws_secret_access_key", secret),
            ("aws_session_token", session),
        ],
    );
    save(&creds_path, merged.as_bytes())?;
    if let Some(g) = group {
        write_marker(&home, "aws", g, merged.as_bytes(), session_expires_at)?;
    }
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
            leased_content("claude", ctx.home.as_deref()),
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

    fn fake_aws(dir: &Path) -> PathBuf {
        let bin = dir.join("fake-aws");
        fs::write(
            &bin,
            "#!/bin/sh\n[ \"$*\" = 'sts get-caller-identity --output json' ] || exit 1\necho '{}'\n",
        )
        .unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    fn test_ctx(dir: &Path, bin: &Path) -> ProviderContext {
        ProviderContext {
            binary: bin.to_path_buf(),
            home: Some(dir.to_path_buf()),
            extra_env: Default::default(),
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
    async fn portable_file_providers_roundtrip_without_clobbering_host_state() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let bin = src.path().join("unused");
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
        let fly_bundle = export_credential("fly", &src_ctx).await.unwrap();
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
        let npm_bundle = export_credential("npm", &src_ctx).await.unwrap();
        import_credential(&npm_bundle, &dst_ctx, None, false)
            .await
            .unwrap();
        let dst_npm = fs::read_to_string(dst.path().join(".npmrc")).unwrap();
        assert!(dst_npm.contains("save-exact=true"));
        assert!(dst_npm.contains("//registry.npmjs.org/:_authToken=npm-tok-1"));
        assert!(!dst_npm.contains("=old"));

        // amp
        save(
            &amp_secrets_path(&src_ctx).unwrap(),
            br#"{"apiKey@https://ampcode.com/":"amp-key-1"}"#,
        )
        .unwrap();
        let amp_bundle = export_credential("amp", &src_ctx).await.unwrap();
        import_credential(&amp_bundle, &dst_ctx, None, false)
            .await
            .unwrap();
        assert!(
            fs::read_to_string(amp_secrets_path(&dst_ctx).unwrap())
                .unwrap()
                .contains("amp-key-1")
        );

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
        let airlift_bundle = export_credential("airlift", &src_ctx).await.unwrap();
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

        assert!(export_credential("android-fleet", &src_ctx).await.is_err());
        for text in ["not json", r#"{"url":"https://fleet.example.com"}"#] {
            save(&path, text.as_bytes()).unwrap();
            assert!(export_credential("android-fleet", &src_ctx).await.is_err());
        }

        let saved = json!({"url": "https://fleet.example.com", "token": "tok-1", "name": "desk"});
        save(&path, saved.to_string().as_bytes()).unwrap();
        save(&path.with_file_name("host.json"), b"{}").unwrap();
        let bundle = export_credential("android-fleet", &src_ctx).await.unwrap();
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
        let bin = src.path().join("unused");
        let src_ctx = test_ctx(src.path(), &bin);
        let dst_ctx = test_ctx(dst.path(), &bin);
        let src_path = airlift_config_path(&src_ctx).unwrap();

        // Missing config file
        assert!(export_credential("airlift", &src_ctx).await.is_err());

        // Invalid TOML
        save(&src_path, b"not = [valid").unwrap();
        assert!(export_credential("airlift", &src_ctx).await.is_err());

        // Missing default profile entry
        save(&src_path, b"default_profile = \"missing\"\n").unwrap();
        assert!(export_credential("airlift", &src_ctx).await.is_err());

        // Empty api_url
        save(
            &src_path,
            b"[profiles.default]\napi_url = \"\"\ntoken = \"tok\"\n",
        )
        .unwrap();
        assert!(export_credential("airlift", &src_ctx).await.is_err());

        // Missing token
        save(
            &src_path,
            b"[profiles.default]\napi_url = \"https://airlift.example.com\"\n",
        )
        .unwrap();
        assert!(export_credential("airlift", &src_ctx).await.is_err());

        // Valid minimal export without org (default_profile empty falls back to "default")
        save(
            &src_path,
            b"[profiles.default]\napi_url = \"http://localhost:8080\"\ntoken = \"tok_local\"\n",
        )
        .unwrap();
        let bundle = export_credential("airlift", &src_ctx).await.unwrap();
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

        assert!(export_credential("vercel", &src_ctx).await.is_err());

        // An expired source login is leased only once its CLI has renewed it.
        save(&src_dir.join("auth.json"), &login("v-old", now - 5)).unwrap();
        let err = export_credential("vercel", &src_ctx).await.unwrap_err();
        assert!(err.to_string().contains("expired"), "{err}");
        save(&src_dir.join("renewed.json"), &login("v-tok-1", now + 3600)).unwrap();
        let bundle = export_credential("vercel", &src_ctx).await.unwrap();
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
            !import_credential(&renewed, &dst_ctx, None, true)
                .await
                .unwrap()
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
        let classic = export_credential("vercel", &src_ctx).await.unwrap();
        assert!(classic.expires_at.is_some_and(|exp| exp > now + 3600));
        save(&src_dir.join("config.json"), br#"{"dpopLogin":true}"#).unwrap();
        let err = export_credential("vercel", &src_ctx).await.unwrap_err();
        assert!(err.to_string().contains("bound to its machine"), "{err}");
    }

    fn script(path: PathBuf, body: &str) -> PathBuf {
        fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[tokio::test]
    async fn gh_leases_the_access_token_until_a_local_sign_in_or_sign_out() {
        use ProviderAuthState::{Authenticated, Error, Unauthenticated};
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let bin = script(
            src.path().join("fake-gh"),
            r#"case "$1 $2" in
  "auth token") cat "$HOME/token" ;;
  "auth status") cat "$HOME/status.json" ;;
  "auth login") cat > "$HOME/token" ;;
esac
"#,
        );
        let src_ctx = test_ctx(src.path(), &bin);
        let dst_ctx = test_ctx(dst.path(), &bin);
        let host = gh_host();
        let now = OffsetDateTime::now_utc();
        let source = |token: &str, expires: Option<OffsetDateTime>| {
            let mut entry = json!({"active": true, "state": "success"});
            if let Some(at) = expires {
                entry["tokenExpiresAt"] = json!(at.format(&Rfc3339).unwrap());
            }
            fs::write(src.path().join("token"), format!("{token}\n")).unwrap();
            let status = json!({"hosts": {&host: [entry]}}).to_string();
            fs::write(src.path().join("status.json"), status).unwrap();
        };
        let held = || fs::read_to_string(dst.path().join("token")).unwrap();
        let managed = || is_lease_managed("gh", Some(dst.path()));

        source("gho_plain", None);
        let plain = export_credential("gh", &src_ctx).await.unwrap();
        assert!(plain.expires_at.unwrap() > now.unix_timestamp() + 3600);
        source("gho_old", Some(now - time::Duration::minutes(1)));
        assert!(export_credential("gh", &src_ctx).await.is_err());
        source("gho_1", Some(now + time::Duration::hours(8)));
        let bundle = export_credential("gh", &src_ctx).await.unwrap();
        assert_eq!(bundle.mode, SyncMode::Lease);
        assert_eq!(bundle.expires_at, Some(now.unix_timestamp() + 8 * 3600));

        assert!(
            import_credential(&bundle, &dst_ctx, Some("grp"), false)
                .await
                .unwrap()
        );
        assert_eq!(held(), "gho_1\n");
        settle_gh_lease(&dst_ctx, Authenticated).await;
        settle_gh_lease(&dst_ctx, Error).await;
        assert!(managed());

        source("gho_2", Some(now + time::Duration::hours(16)));
        let renewed = export_credential("gh", &src_ctx).await.unwrap();
        for (group, accepted) in [("other", false), ("grp", true)] {
            let result = import_credential(&renewed, &dst_ctx, Some(group), true).await;
            assert_eq!(result.unwrap(), accepted, "{group}");
        }
        assert_eq!(held(), "gho_2\n");

        // A local sign-in is kept, whether or not a check has noticed it yet.
        fs::write(dst.path().join("token"), "gho_local\n").unwrap();
        assert!(
            !import_credential(&renewed, &dst_ctx, Some("grp"), true)
                .await
                .unwrap()
        );
        assert_eq!(held(), "gho_local\n");
        settle_gh_lease(&dst_ctx, Authenticated).await;
        assert!(!managed());

        import_credential(&renewed, &dst_ctx, Some("grp"), false)
            .await
            .unwrap();
        assert!(managed());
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
        let bundle = export_credential("claude", &ctx).await.unwrap();
        assert_eq!(bundle.payload["claudeAiOauth"]["accessToken"], "fresh");

        for left in [240, -600] {
            save(&creds, login("old", now + left).as_bytes()).unwrap();
            let bundle = export_credential("claude", &ctx).await.unwrap();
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
        let claude_bundle = export_credential("claude", &src_ctx).await.unwrap();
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
            &src.path().join(".aws/login/cache/session.json"),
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
        let aws_bundle = export_credential("aws", &src_ctx).await.unwrap();
        assert!(aws_bundle.payload.get("refreshToken").is_none());
        assert!(aws_bundle.expires_at.is_some());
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
        assert!(
            import_credential(&aws_bundle, &dst_ctx, Some("grp2"), true)
                .await
                .unwrap()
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
            .join(aws::cache_filename(
                "arn:aws:sts::123456789012:assumed-role/Admin/dana",
            ));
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
        let err = export_credential("aws", &src_ctx).await.unwrap_err();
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
        let bundle = export_credential("aws", &src_ctx).await.unwrap();
        assert_eq!(bundle.expires_at, Some(expected_session_exp));
        assert_eq!(
            bundle
                .payload
                .get("session_expires_at")
                .and_then(Value::as_i64),
            Some(expected_session_exp)
        );

        // Target persists session_expires_at in the lease marker and detects expiry at/after ceiling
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
        let docker_bundle = export_credential("docker", &test_ctx(src.path(), &docker_bin))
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
            export_credential("agy", &test_ctx(src.path(), &docker_bin))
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

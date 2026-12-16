//! File-backed Codex external login. Native sign-in and sign-out take precedence.
use super::tokens::save;
use crate::{
    error::{AuthError, Result},
    protocol::now_rfc3339,
    providers::ProviderContext,
    session::store,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
use time::OffsetDateTime;

#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct Grant {
    pub group: String,
    pub access: String,
}
impl std::fmt::Debug for Grant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Grant([redacted])")
    }
}

fn invalid() -> AuthError {
    AuthError::InvalidInput("Invalid or expired Codex fleet sign-in".into())
}

impl Grant {
    // The authenticated hub supplies the token. Claims here select the Codex workspace and
    // renewal time only. Codex itself must verify the resulting login.
    pub fn claims(&self) -> Result<(String, i64)> {
        store::validate_session_id(&self.group)?;
        let mut parts = self.access.split('.');
        let data = URL_SAFE_NO_PAD
            .decode(parts.nth(1).ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
        let claims: Value = serde_json::from_slice(&data)?;
        let account = claims["https://api.openai.com/auth"]["chatgpt_account_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(invalid)?;
        let exp = claims["exp"]
            .as_i64()
            .filter(|t| *t > OffsetDateTime::now_utc().unix_timestamp())
            .ok_or_else(invalid)?;
        Ok((account.into(), exp))
    }
}

pub fn home(ctx: &ProviderContext) -> Option<PathBuf> {
    let dir = ctx
        .home
        .as_ref()
        .map(|p| p.join(".codex"))
        .or_else(|| std::env::var_os("CODEX_HOME").map(PathBuf::from))
        .or_else(|| dirs::home_dir().map(|p| p.join(".codex")))?;
    match fs::read_to_string(dir.join("config.toml")) {
        Ok(data) => {
            let config: toml::Table = toml::from_str(&data).ok()?;
            if config
                .get("cli_auth_credentials_store")
                .is_some_and(|v| v.as_str() != Some("file"))
            {
                return None;
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return None,
    }
    Some(dir)
}

#[derive(Deserialize, Serialize)]
struct Marker {
    group: String,
    digest: [u8; 32],
}

fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn marker(home: &Path) -> Option<Marker> {
    let marker: Marker =
        serde_json::from_slice(&fs::read(home.join("agent-auth-fleet.json")).ok()?).ok()?;
    let path = home.join("auth.json");
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    (digest(&fs::read(path).ok()?) == marker.digest).then_some(marker)
}

pub fn managed(home: &Path) -> Option<String> {
    marker(home).map(|m| m.group)
}

struct LoginLock(File);

impl Drop for LoginLock {
    fn drop(&mut self) {
        // A concurrently spawned child can inherit the open file description until exec.
        // Closing our descriptor alone would leave the lock held during that window.
        let _ = self.0.unlock();
    }
}

fn lock(home: &Path) -> Result<LoginLock> {
    fs::create_dir_all(home)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(home.join("auth.lock"))?;
    file.try_lock().map_err(std::io::Error::from)?;
    Ok(LoginLock(file))
}

pub fn install(home: &Path, grant: &Grant, renew: bool) -> Result<bool> {
    let (account, _) = grant.claims()?;
    let _lock = lock(home)?;
    let path = home.join("auth.json");
    if renew {
        if managed(home).as_ref() != Some(&grant.group) {
            return Ok(false);
        }
    } else if !matches!(path.symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound) {
        return Ok(false);
    }
    let doc = json!({"auth_mode":"chatgptAuthTokens","last_refresh":now_rfc3339(),
        "tokens":{"account_id":account,"id_token":grant.access,"access_token":grant.access,"refresh_token":""}});
    let marker = Marker {
        group: grant.group.clone(),
        digest: digest(&serde_json::to_vec(&doc)?),
    };
    save(&home.join("agent-auth-fleet.json"), &marker)?;
    save(&path, &doc)?;
    Ok(true)
}

pub fn rollback(home: &Path, group: &str) -> Result<()> {
    let _lock = lock(home)?;
    if managed(home).as_deref() == Some(group) {
        fs::remove_file(home.join("auth.json"))?;
        fs::remove_file(home.join("agent-auth-fleet.json"))?;
    }
    Ok(())
}

/// Codex rejects account/login/start on externally managed auth. Stage a native replacement
/// on the same filesystem, leaving the current session usable until approval succeeds.
pub struct Replacement {
    parent: PathBuf,
    group: String,
    temp: tempfile::TempDir,
}

impl Replacement {
    pub fn prepare(ctx: &ProviderContext) -> Result<Option<Self>> {
        let Some(parent) = home(ctx) else {
            return Ok(None);
        };
        let Some(group) = managed(&parent) else {
            return Ok(None);
        };
        let temp = tempfile::Builder::new()
            .prefix(".agent-auth-login-")
            .tempdir_in(&parent)?;
        Ok(Some(Self {
            parent,
            group,
            temp,
        }))
    }
    pub fn context(&self, ctx: &ProviderContext) -> ProviderContext {
        let mut staged = ctx.clone();
        staged.home = Some(self.temp.path().into());
        staged
    }
    pub fn commit(self) -> Result<()> {
        let _lock = lock(&self.parent)?;
        if managed(&self.parent).as_ref() != Some(&self.group) {
            return Err(AuthError::InvalidInput(
                "Login changed during approval. Existing account preserved.".into(),
            ));
        }
        fs::rename(
            self.temp.path().join(".codex/auth.json"),
            self.parent.join("auth.json"),
        )?;
        fs::remove_file(self.parent.join("agent-auth-fleet.json"))?;
        Ok(())
    }
}

pub fn verified(report: &crate::protocol::ProviderStatusReport) -> bool {
    report.status == crate::protocol::ProviderAuthState::Authenticated
        && report
            .account
            .as_ref()
            .and_then(|a| a.auth_method.as_deref())
            == Some("chatgpt")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        providers::{ProviderRegistry, codex::CodexProvider},
        sandbox::Sandbox,
    };
    use std::{
        os::unix::fs::{PermissionsExt, symlink},
        sync::Arc,
    };

    fn grant(exp: i64) -> Grant {
        let claims =
            json!({"exp":exp, "https://api.openai.com/auth":{"chatgpt_account_id":"test"}});
        let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
        Grant {
            group: "sample".into(),
            access: format!("e30.{payload}.fixture"),
        }
    }

    #[test]
    fn releasing_the_guard_unlocks_even_with_an_inherited_descriptor() {
        let dir = tempfile::tempdir().unwrap();
        let guard = lock(dir.path()).unwrap();
        let inherited = guard.0.try_clone().unwrap();
        assert!(lock(dir.path()).is_err());
        drop(guard);
        let _next = lock(dir.path()).unwrap();
        drop(inherited);
    }

    #[test]
    fn expired_malformed_and_conflicting_credentials_cannot_be_installed() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let path = home.join("auth.json");
        let mut token = grant(0);
        assert!(install(home, &token, false).is_err());
        token.access = "bad".into();
        assert!(install(home, &token, false).is_err());
        assert!(!path.exists());
        let fresh = grant(OffsetDateTime::now_utc().unix_timestamp() + 600);
        assert!(!format!("{fresh:?}").contains(&fresh.access));
        symlink(home.join("missing"), &path).unwrap();
        assert!(!install(home, &fresh, false).unwrap());
        fs::remove_file(&path).unwrap();
        assert!(install(home, &fresh, false).unwrap());
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(!install(home, &fresh, false).unwrap());
        assert!(
            !install(
                home,
                &Grant {
                    group: "other".into(),
                    ..fresh.clone()
                },
                true
            )
            .unwrap()
        );
        rollback(home, "other").unwrap();
        assert!(path.exists());
        rollback(home, &fresh.group).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn cancelled_replacement_preserves_login_and_a_concurrent_local_edit_wins() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ProviderRegistry::new()
            .build_context(
                &CodexProvider,
                Some(&std::env::current_exe().unwrap()),
                Some(dir.path().into()),
                Arc::new(Sandbox::new_in(dir.path(), "test").unwrap()),
            )
            .unwrap();
        let base = home(&ctx).unwrap();
        fs::create_dir_all(&base).unwrap();
        for store in ["keyring", "auto", "ephemeral"] {
            fs::write(
                base.join("config.toml"),
                format!("cli_auth_credentials_store='{store}'"),
            )
            .unwrap();
            assert!(home(&ctx).is_none());
        }
        fs::write(
            base.join("config.toml"),
            "cli_auth_credentials_store='file'",
        )
        .unwrap();
        let token = grant(OffsetDateTime::now_utc().unix_timestamp() + 600);
        assert!(install(&base, &token, false).unwrap());
        let replacement = Replacement::prepare(&ctx).unwrap().unwrap();
        let temp = replacement.temp.path().to_owned();
        drop(replacement);
        assert!(!temp.exists());
        assert_eq!(managed(&base), Some(token.group.clone()));
        let replacement = Replacement::prepare(&ctx).unwrap().unwrap();
        let path = base.join("auth.json");
        let mut edited = fs::read_to_string(&path).unwrap();
        edited.push('\n');
        fs::write(&path, &edited).unwrap();
        assert!(replacement.commit().is_err());
        assert!(!install(&base, &token, true).unwrap());
        rollback(&base, &token.group).unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), edited);
    }
}

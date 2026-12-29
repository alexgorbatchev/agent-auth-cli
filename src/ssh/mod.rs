//! Local OpenSSH identities. Remote requests address fingerprints, never paths or sockets.
pub(crate) mod envelope;
mod native;
use crate::{AuthError, Result};
use serde::{Deserialize, Serialize};
use ssh_key::{HashAlg, PrivateKey, PublicKey};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

pub fn invalid(msg: &str) -> AuthError {
    AuthError::InvalidInput(msg.into())
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Identity {
    pub fingerprint: String,
    pub algorithm: String,
    pub file: Option<String>,
    pub loaded: bool,
    pub name: Option<String>,
    pub requested: bool,
}
#[derive(Serialize, Deserialize)]
pub struct Inventory {
    pub available: bool,
    pub socket: String,
    pub keys: Vec<Identity>,
}

pub type Groups = BTreeMap<String, Vec<serde_json::Value>>;

impl Inventory {
    pub fn group(&self, machine: &str, groups: &mut Groups) {
        for key in &self.keys {
            let status = if !self.available {
                "unavailable"
            } else if key.loaded {
                "loaded"
            } else {
                "not_loaded"
            };
            groups
                .entry(key.fingerprint.clone())
                .or_default()
                .push(serde_json::json!({"machine":machine,"status":status,"key":key}));
        }
    }
}

pub struct Agent {
    home: PathBuf,
    socket: PathBuf,
}

/// A hub retains one name for a fingerprint even when some copies are offline.
/// Standalone dashboards and the local CLI share a separate, per-user directory.
#[derive(Clone)]
pub struct Labels(pub PathBuf);

impl Labels {
    pub fn hub_reply(&self, action: Action, body: serde_json::Value) -> Result<serde_json::Value> {
        match action {
            Action::List {} => {
                let mut inventory: Inventory = serde_json::from_value(body)?;
                for key in &mut inventory.keys {
                    if let Some(name) = self.get(&key.fingerprint) {
                        key.name = Some(name);
                    }
                }
                return Ok(serde_json::to_value(inventory)?);
            }
            Action::Name { fingerprint, name } => {
                if body["status"] != "ok" || body["fingerprint"] != fingerprint {
                    return Err(invalid("Invalid SSH rename response"));
                }
                self.set(&fingerprint, &name)?;
            }
            _ => {}
        }
        Ok(body)
    }

    fn path(&self, fp: &str) -> PathBuf {
        self.0.join(crate::dashboard::machines::hash_token(fp))
    }

    pub fn get(&self, fp: &str) -> Option<String> {
        fs::read_to_string(self.path(fp)).ok()
    }

    pub fn set(&self, fp: &str, name: &str) -> Result<()> {
        if name.is_empty()
            || name.len() > 64
            || name.trim() != name
            || name.chars().any(char::is_control)
            || name.starts_with("SHA256:")
            || name.starts_with('-')
        {
            return Err(invalid("Invalid key name"));
        }
        crate::session::store::ensure_runtime_dir(&self.0)?;
        let mut f = tempfile::NamedTempFile::new_in(&self.0)?;
        f.write_all(name.as_bytes())?;
        f.persist(self.path(fp)).map_err(|e| e.error)?;
        Ok(())
    }
}

pub fn data(home: &Path) -> PathBuf {
    home.join(".local/state/agent-auth/ssh")
}

fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

const PRIVATE_KEY_MAX_BYTES: u64 = 1024 * 1024;
const PUBLIC_KEY_MAX_BYTES: u64 = 16384;

fn private_key_meta_ok(meta: &fs::Metadata) -> bool {
    meta.is_file()
        && meta.len() < PRIVATE_KEY_MAX_BYTES
        && meta.mode() & 0o077 == 0
        && meta.uid() == rustix::process::geteuid().as_raw()
}

fn safe_file(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| private_key_meta_ok(&m))
}

fn resolve_in_home(canonical_home: &Path, path: &Path) -> Option<PathBuf> {
    let target = fs::canonicalize(path).ok()?;
    (target != canonical_home && target.starts_with(canonical_home)).then_some(target)
}

fn safe_home_private_key(canonical_home: &Path, path: &Path) -> Option<PathBuf> {
    resolve_in_home(canonical_home, path).filter(|target| safe_file(target))
}

fn read_public_key(canonical_home: &Path, path: &Path) -> Option<PublicKey> {
    let target = resolve_in_home(canonical_home, path)?;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&target)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() >= PUBLIC_KEY_MAX_BYTES {
        return None;
    }
    let mut text = String::new();
    file.take(PUBLIC_KEY_MAX_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    PublicKey::from_openssh(text.trim_end()).ok()
}

fn open_private_key(home: &Path, path: &Path) -> Result<Zeroizing<Vec<u8>>> {
    let canonical_home = fs::canonicalize(home).map_err(|_| invalid("Home unavailable"))?;
    let target =
        resolve_in_home(&canonical_home, path).ok_or_else(|| invalid("Insecure SSH key path"))?;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&target)?;
    let meta = file.metadata()?;
    if !private_key_meta_ok(&meta) {
        return Err(invalid("Insecure SSH key permissions"));
    }
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(PRIVATE_KEY_MAX_BYTES).read_to_end(&mut bytes)?;
    Ok(bytes)
}

impl Agent {
    pub fn open(service: bool) -> Result<Self> {
        let home = dirs::home_dir().ok_or_else(|| invalid("Home unavailable"))?;
        let inherited = env::var_os("SSH_AUTH_SOCK").map(PathBuf::from);
        let session =
            env::var_os("SSH_CONNECTION").is_some() || env::var_os("SSH_CLIENT").is_some();
        let socket = env::var_os("AGENT_AUTH_SSH_SOCKET")
            .map(PathBuf::from)
            .or_else(|| {
                if service || session {
                    None
                } else {
                    inherited.clone()
                }
            })
            .filter(|s| s.is_absolute())
            .ok_or_else(|| invalid("Select a local agent with AGENT_AUTH_SSH_SOCKET"))?;
        if session
            && let Some(peer) = inherited
            && (peer == socket
                || matches!((peer.metadata(), socket.metadata()),
                (Ok(a), Ok(b)) if a.dev() == b.dev() && a.ino() == b.ino()))
        {
            return Err(invalid("Refusing a potentially forwarded agent"));
        }
        Ok(Self { home, socket })
    }
    fn labels(&self) -> Labels {
        Labels(data(&self.home).join("labels"))
    }
    pub fn rename(&self, fp: &str, name: &str) -> Result<()> {
        self.labels().set(fp, name)
    }
    fn files(&self) -> BTreeMap<String, (String, PublicKey)> {
        let mut found = BTreeMap::new();
        let Ok(canonical_home) = fs::canonicalize(&self.home) else {
            return found;
        };
        let dir = self.home.join(".ssh");
        let Ok(entries) = fs::read_dir(&dir) else {
            return found;
        };
        for item in entries.flatten() {
            let Some(name) = item
                .file_name()
                .to_str()
                .and_then(|s| s.strip_suffix(".pub"))
                .map(str::to_owned)
            else {
                continue;
            };
            if name.chars().any(char::is_control)
                || safe_home_private_key(&canonical_home, &dir.join(&name)).is_none()
            {
                continue;
            }
            if let Some(key) = read_public_key(&canonical_home, &item.path()) {
                let fp = fingerprint(&key);
                if found
                    .get(&fp)
                    .is_none_or(|(old, _): &(String, PublicKey)| name < *old)
                {
                    found.insert(fp, (name, key));
                }
            }
        }
        found
    }
    async fn loaded(&self) -> Result<BTreeMap<String, PublicKey>> {
        let output = self.run(&["-L"], &[], None).await?;
        if output.status.code() == Some(1)
            && String::from_utf8_lossy(&output.stdout).contains("no identities")
        {
            return Ok(BTreeMap::new());
        }
        if !output.status.success() {
            return Err(invalid("SSH agent unavailable"));
        }
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|s| PublicKey::from_openssh(s).ok())
            .map(|k| (fingerprint(&k), k))
            .collect())
    }
    pub async fn list(&self) -> Inventory {
        let result = self.loaded().await;
        let available = result.is_ok();
        let loaded = result.unwrap_or_default();
        let mut keys = BTreeMap::new();
        for (fp, key) in &loaded {
            keys.insert(
                fp.clone(),
                Identity {
                    fingerprint: fp.clone(),
                    algorithm: key.algorithm().to_string(),
                    file: None,
                    loaded: true,
                    name: None,
                    requested: false,
                },
            );
        }
        for (fp, (file, key)) in self.files() {
            keys.insert(
                fp.clone(),
                Identity {
                    fingerprint: fp.clone(),
                    algorithm: key.algorithm().to_string(),
                    file: Some(file),
                    loaded: loaded.contains_key(&fp),
                    name: None,
                    requested: envelope::requested(&fp),
                },
            );
        }
        let labels = self.labels();
        for k in keys.values_mut() {
            k.name = labels.get(&k.fingerprint);
            if k.loaded {
                envelope::clear(&k.fingerprint);
                k.requested = false;
            }
        }
        Inventory {
            available,
            socket: cli_command_kit::fold_home(&self.socket, &self.home),
            keys: keys.into_values().collect(),
        }
    }
    pub async fn change(&self, fp: &str, secret: Option<&[u8]>, seconds: u32) -> Result<()> {
        if let Some(s) = secret
            && (s.len() > 1023 || s.iter().any(|c| matches!(c, 0 | 10 | 13)))
        {
            return Err(invalid("Expected a single passphrase up to 1023 bytes"));
        }
        let mut loaded = self.loaded().await?;
        let outcome = if let Some(secret) = secret {
            if loaded.contains_key(fp) {
                return Ok(());
            }
            let (name, _) = self
                .files()
                .remove(fp)
                .ok_or_else(|| invalid("No matching private key"))?;
            let path = self.home.join(".ssh").join(name);
            let bytes = open_private_key(&self.home, &path)?;
            let key = PrivateKey::from_openssh(&*bytes)
                .map_err(|_| invalid("Unsupported OpenSSH private key"))?;
            if key.fingerprint(HashAlg::Sha256).to_string() != fp {
                return Err(invalid("Private key fingerprint mismatch"));
            }
            let ttl = seconds.to_string();
            let mut args = vec!["-k"];
            if seconds > 0 {
                args.extend(["-t", &ttl])
            }
            args.push("-");
            self.run(&args, &bytes, Some(secret)).await?
        } else {
            let key = loaded
                .remove(fp)
                .ok_or_else(|| invalid("Identity is not loaded"))?;
            let public = key
                .to_openssh()
                .map_err(|_| invalid("Invalid public identity"))?;
            self.run(&["-k", "-d", "-"], public.as_bytes(), None)
                .await?
        };
        if !outcome.status.success() || self.loaded().await?.contains_key(fp) != secret.is_some() {
            return Err(invalid("ssh-add failed. Check the passphrase and agent."));
        }
        envelope::clear(fp);
        Ok(())
    }
}

pub fn lifetime(input: &str) -> Result<u32> {
    let (n, factor) = match input.as_bytes().last() {
        Some(b'm') => (&input[..input.len() - 1], 60),
        Some(b'h') => (&input[..input.len() - 1], 3600),
        Some(b'd') => (&input[..input.len() - 1], 86400),
        _ => (input, 1),
    };
    n.parse::<u32>()
        .ok()
        .and_then(|n| n.checked_mul(factor))
        .filter(|v| *v <= i32::MAX as u32)
        .ok_or_else(|| invalid("Use seconds, 30m, 8h or 1d"))
}
pub use native::askpass;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    List {},
    Request {
        fingerprint: String,
    },
    Name {
        fingerprint: String,
        name: String,
    },
    Remove {
        fingerprint: String,
    },
    Challenge {
        fingerprint: String,
        machine: String,
        seconds: u32,
    },
    Add {
        fingerprint: String,
        machine: String,
        seconds: u32,
        sealed: envelope::Sealed,
    },
}
pub async fn dispatch(action: Action, home: Option<&Path>) -> Result<serde_json::Value> {
    use serde_json::json;
    let mut agent = Agent::open(true)?;
    if let Some(home) = home {
        agent.home = home.to_owned();
    }
    let inventory = agent.list().await;
    let fp = match &action {
        Action::List {} => return Ok(serde_json::to_value(inventory)?),
        Action::Request { fingerprint }
        | Action::Name { fingerprint, .. }
        | Action::Remove { fingerprint }
        | Action::Challenge { fingerprint, .. }
        | Action::Add { fingerprint, .. } => fingerprint.clone(),
    };
    let key = inventory
        .keys
        .iter()
        .find(|k| k.fingerprint == fp)
        .ok_or_else(|| invalid("Unknown SSH fingerprint"))?;
    if !matches!(action, Action::Name { .. } | Action::Remove { .. })
        && (!inventory.available || key.loaded || key.file.is_none())
    {
        return Err(invalid("Key is not available to load"));
    }
    match action {
        Action::List {} => unreachable!(),
        Action::Request { .. } => {
            envelope::request(&fp);
            return Ok(json!({"status":"awaiting_user","fingerprint":fp,"expires_in":600}));
        }
        Action::Name { name, .. } => agent.rename(&fp, &name)?,
        Action::Remove { .. } => agent.change(&fp, None, 0).await?,
        Action::Challenge {
            machine, seconds, ..
        } => {
            crate::dashboard::machines::validate_name(&machine).map_err(AuthError::InvalidInput)?;
            if seconds > i32::MAX as u32 {
                return Err(invalid("Invalid lifetime"));
            }
            return Ok(serde_json::to_value(
                agent.challenge(&machine, &fp, seconds)?,
            )?);
        }
        Action::Add {
            machine,
            seconds,
            sealed,
            ..
        } => {
            let secret = envelope::open(sealed, &machine, &fp, seconds)?;
            agent.change(&fp, Some(&secret), seconds).await?
        }
    }
    Ok(json!({"status":"ok","fingerprint":fp}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wire_requests_reject_plaintext_and_client_supplied_paths() {
        for value in [
            json!({"action":"list","passphrase":"forbidden"}),
            json!({"action":"request","fingerprint":"test","file":"not-allowed"}),
            json!({"action":"remove","fingerprint":"test","socket":"not-allowed"}),
            json!({"action":"add","machine":"dev","fingerprint":"test","seconds":0,"passphrase":"forbidden"}),
            json!({"action":"add","machine":"dev","fingerprint":"test","seconds":0,
                   "sealed":{"id":"test","sender":"test","ciphertext":"test","passphrase":"forbidden"}}),
        ] {
            assert!(serde_json::from_value::<Action>(value).is_err());
        }
    }

    #[test]
    fn hub_only_saves_a_confirmed_name_for_the_same_key() {
        let dir = tempfile::tempdir().unwrap();
        let labels = Labels(dir.path().to_owned());
        let rename = || Action::Name {
            fingerprint: "key-one".into(),
            name: "shared".into(),
        };
        for reply in [
            json!({"status":"failed","fingerprint":"key-one"}),
            json!({"status":"ok","fingerprint":"key-two"}),
        ] {
            assert!(labels.hub_reply(rename(), reply).is_err());
            assert!(labels.get("key-one").is_none());
        }
        labels
            .hub_reply(rename(), json!({"status":"ok","fingerprint":"key-one"}))
            .unwrap();
        assert_eq!(labels.get("key-one").as_deref(), Some("shared"));
        assert!(labels.get("key-two").is_none());
    }

    fn keygen(path: &Path) -> String {
        let status = std::process::Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", "test", "-f"])
            .arg(path)
            .status()
            .unwrap();
        assert!(status.success());
        let pub_text = fs::read_to_string(format!("{}.pub", path.display())).unwrap();
        fingerprint(&PublicKey::from_openssh(pub_text.trim_end()).unwrap())
    }

    #[test]
    fn files_follow_safe_home_symlinks_and_reject_unsafe_targets() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let ssh_dir = home.path().join(".ssh");
        let dotfiles_ssh = home.path().join(".dotfiles/tools/ssh");
        fs::create_dir_all(&ssh_dir).unwrap();
        fs::create_dir_all(&dotfiles_ssh).unwrap();

        let agent = Agent {
            home: home.path().to_owned(),
            socket: PathBuf::from("/unused"),
        };

        // Valid symlinked private + .pub pair inside $HOME.
        let linked_target = dotfiles_ssh.join("id_rsa");
        let linked_fp = keygen(&linked_target);
        fs::set_permissions(&linked_target, fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&linked_target, ssh_dir.join("id_rsa")).unwrap();
        symlink(dotfiles_ssh.join("id_rsa.pub"), ssh_dir.join("id_rsa.pub")).unwrap();

        // Alphabetical tie-breaking: valid symlink "aaa_link" beats "id_rsa" for the same key.
        symlink(&linked_target, ssh_dir.join("aaa_link")).unwrap();
        symlink(
            dotfiles_ssh.join("id_rsa.pub"),
            ssh_dir.join("aaa_link.pub"),
        )
        .unwrap();
        let files = agent.files();
        assert_eq!(
            files.get(&linked_fp).map(|(n, _)| n.as_str()),
            Some("aaa_link")
        );
        fs::remove_file(ssh_dir.join("aaa_link")).unwrap();
        fs::remove_file(ssh_dir.join("aaa_link.pub")).unwrap();

        // Symlink pointing outside $HOME (private key and .pub) must be rejected.
        let outside_key = outside.path().join("ext_key");
        let outside_fp = keygen(&outside_key);
        fs::set_permissions(&outside_key, fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&outside_key, ssh_dir.join("ext_priv")).unwrap();
        fs::copy(
            outside.path().join("ext_key.pub"),
            ssh_dir.join("ext_priv.pub"),
        )
        .unwrap();
        fs::copy(&outside_key, ssh_dir.join("ext_pub")).unwrap();
        fs::set_permissions(ssh_dir.join("ext_pub"), fs::Permissions::from_mode(0o600)).unwrap();
        symlink(
            outside.path().join("ext_key.pub"),
            ssh_dir.join("ext_pub.pub"),
        )
        .unwrap();

        // Broken symlinks must be rejected.
        symlink(dotfiles_ssh.join("missing"), ssh_dir.join("broken")).unwrap();
        symlink(dotfiles_ssh.join("missing.pub"), ssh_dir.join("broken.pub")).unwrap();

        // Symlink to 0644 private key inside $HOME must be rejected.
        let loose_target = dotfiles_ssh.join("loose");
        let loose_fp = keygen(&loose_target);
        fs::set_permissions(&loose_target, fs::Permissions::from_mode(0o644)).unwrap();
        symlink(&loose_target, ssh_dir.join("loose")).unwrap();
        symlink(dotfiles_ssh.join("loose.pub"), ssh_dir.join("loose.pub")).unwrap();

        // Symlink to non-regular file (directory) must be rejected.
        let subdir = dotfiles_ssh.join("subdir");
        fs::create_dir(&subdir).unwrap();
        symlink(&subdir, ssh_dir.join("dir_key")).unwrap();
        symlink(&subdir, ssh_dir.join("dir_key.pub")).unwrap();
        // Valid private key paired with a directory .pub symlink must also be rejected.
        symlink(&linked_target, ssh_dir.join("bad_pub_dir")).unwrap();
        symlink(&subdir, ssh_dir.join("bad_pub_dir.pub")).unwrap();

        // Oversized .pub file (>= 16 KiB) must be rejected.
        let big_target = dotfiles_ssh.join("big_pub");
        let big_fp = keygen(&big_target);
        fs::set_permissions(&big_target, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(
            dotfiles_ssh.join("big_pub.pub"),
            vec![b'a'; PUBLIC_KEY_MAX_BYTES as usize],
        )
        .unwrap();
        symlink(&big_target, ssh_dir.join("big_pub")).unwrap();
        symlink(
            dotfiles_ssh.join("big_pub.pub"),
            ssh_dir.join("big_pub.pub"),
        )
        .unwrap();

        // Oversized private key (>= 1 MiB) must be rejected.
        let huge_priv = dotfiles_ssh.join("huge_priv");
        let huge_fp = keygen(&huge_priv);
        fs::write(&huge_priv, vec![b'x'; PRIVATE_KEY_MAX_BYTES as usize]).unwrap();
        fs::set_permissions(&huge_priv, fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&huge_priv, ssh_dir.join("huge_priv")).unwrap();
        symlink(
            dotfiles_ssh.join("huge_priv.pub"),
            ssh_dir.join("huge_priv.pub"),
        )
        .unwrap();

        let files = agent.files();
        assert_eq!(files.len(), 1);
        assert_eq!(
            files.get(&linked_fp).map(|(n, _)| n.as_str()),
            Some("id_rsa")
        );
        assert!(!files.contains_key(&outside_fp));
        assert!(!files.contains_key(&loose_fp));
        assert!(!files.contains_key(&big_fp));
        assert!(!files.contains_key(&huge_fp));

        // Direct open_private_key verification (TOCTOU-safe canonical open).
        assert!(open_private_key(home.path(), &ssh_dir.join("id_rsa")).is_ok());
        assert!(open_private_key(home.path(), &ssh_dir.join("ext_priv")).is_err());
        assert!(open_private_key(home.path(), &ssh_dir.join("broken")).is_err());
        assert!(open_private_key(home.path(), &ssh_dir.join("loose")).is_err());
        assert!(open_private_key(home.path(), &ssh_dir.join("dir_key")).is_err());
        assert!(open_private_key(home.path(), &ssh_dir.join("huge_priv")).is_err());
        assert!(open_private_key(&home.path().join("missing"), &ssh_dir.join("id_rsa")).is_err());

        let missing_agent = Agent {
            home: home.path().join("missing"),
            socket: PathBuf::from("/unused"),
        };
        assert!(missing_agent.files().is_empty());
    }
}

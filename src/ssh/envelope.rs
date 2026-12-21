//! An independent Ed25519 pin authenticates a one-use P-256 recipient key. The signed
//! transcript also binds both HKDF and AES-GCM to the target, action, key and lifetime.
use super::{Agent, invalid};
use crate::Result;
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use ring::{
    aead, agreement, hkdf,
    rand::{SecureRandom, SystemRandom},
    signature::{self, Ed25519KeyPair, KeyPair},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::Write,
    path::Path,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const TTL: Duration = Duration::from_secs(120);
struct Pending {
    created: Instant,
    private: agreement::EphemeralPrivateKey,
    context: String,
}
static PENDING: LazyLock<Mutex<HashMap<String, Pending>>> = LazyLock::new(Default::default);
static REQUESTS: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Default::default);

pub fn requested(fp: &str) -> bool {
    REQUESTS
        .lock()
        .unwrap()
        .get(fp)
        .is_some_and(|t| t.elapsed() < Duration::from_secs(600))
}
pub fn request(fp: &str) {
    let mut requests = REQUESTS.lock().unwrap();
    requests.retain(|_, t| t.elapsed() < Duration::from_secs(600));
    requests.insert(fp.into(), Instant::now());
}
pub fn clear(fp: &str) {
    REQUESTS.lock().unwrap().remove(fp);
}

fn bad<T>(_: T) -> crate::AuthError {
    invalid("Invalid SSH unlock envelope or machine identity")
}
fn decode(s: &str) -> Result<Vec<u8>> {
    B64.decode(s).map_err(bad)
}
fn ephemeral() -> Result<agreement::EphemeralPrivateKey> {
    agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &SystemRandom::new())
        .map_err(bad)
}
fn public(key: &agreement::EphemeralPrivateKey) -> Result<String> {
    Ok(B64.encode(key.compute_public_key().map_err(bad)?))
}
fn cipher(
    private: agreement::EphemeralPrivateKey,
    peer: &str,
    context: &str,
) -> Result<aead::LessSafeKey> {
    let peer = agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, decode(peer)?);
    let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, b"agent-auth/ssh/v1");
    let prk =
        agreement::agree_ephemeral(private, &peer, |shared| salt.extract(shared)).map_err(bad)?;
    let info = [context.as_bytes()];
    let key: aead::UnboundKey = prk.expand(&info, &aead::AES_256_GCM).map_err(bad)?.into();
    Ok(aead::LessSafeKey::new(key))
}
// Each side creates a fresh ephemeral key for exactly one message.
fn nonce() -> aead::Nonce {
    aead::Nonce::assume_unique_for_key([0; 12])
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Challenge {
    pub id: String,
    pub recipient: String,
    pub signature: String,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Sealed {
    pub id: String,
    pub sender: String,
    pub ciphertext: String,
}

fn context(machine: &str, fp: &str, ttl: u32, id: &str, recipient: &str) -> String {
    format!("agent-auth/ssh/v1\n{machine}\n{fp}\n{ttl}\n{id}\n{recipient}")
}

fn signer(home: &Path) -> Result<Ed25519KeyPair> {
    let dir = super::data(home);
    crate::session::store::ensure_runtime_dir(&dir)?;
    let path = dir.join("identity");
    if !path.exists() {
        let bytes = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).map_err(bad)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        temp.write_all(bytes.as_ref())?;
        if let Err(e) = temp.persist_noclobber(&path)
            && !path.exists()
        {
            return Err(e.error.into());
        }
    }
    if !super::safe_file(&path) {
        return Err(invalid("Insecure identity permissions"));
    }
    Ed25519KeyPair::from_pkcs8(&Zeroizing::new(fs::read(path)?)).map_err(bad)
}

pub fn pin(home: &Path) -> Result<String> {
    Ok(B64.encode(signer(home)?.public_key().as_ref()))
}

impl Agent {
    pub fn challenge(&self, machine: &str, fp: &str, ttl: u32) -> Result<Challenge> {
        let private = ephemeral()?;
        let recipient = public(&private)?;
        let mut random = [0; 24];
        SystemRandom::new().fill(&mut random).map_err(bad)?;
        let id = B64.encode(random);
        let context = context(machine, fp, ttl, &id, &recipient);
        let signature = B64.encode(signer(&self.home)?.sign(context.as_bytes()).as_ref());
        let mut pending = PENDING.lock().unwrap();
        pending.retain(|_, p| p.created.elapsed() < TTL);
        if pending.len() >= 128 {
            return Err(invalid("Too many pending SSH unlocks"));
        }
        pending.insert(
            id.clone(),
            Pending {
                created: Instant::now(),
                private,
                context,
            },
        );
        Ok(Challenge {
            id,
            recipient,
            signature,
        })
    }
}

pub fn seal(
    challenge: Challenge,
    pin: &str,
    machine: &str,
    fp: &str,
    ttl: u32,
    secret: &[u8],
) -> Result<Sealed> {
    let context = context(machine, fp, ttl, &challenge.id, &challenge.recipient);
    signature::UnparsedPublicKey::new(&signature::ED25519, decode(pin)?)
        .verify(context.as_bytes(), &decode(&challenge.signature)?)
        .map_err(bad)?;
    let private = ephemeral()?;
    let sender = public(&private)?;
    let mut data = Zeroizing::new(secret.to_vec());
    cipher(private, &challenge.recipient, &context)?
        .seal_in_place_append_tag(nonce(), aead::Aad::from(context.as_bytes()), &mut *data)
        .map_err(bad)?;
    Ok(Sealed {
        id: challenge.id,
        sender,
        ciphertext: B64.encode(&*data),
    })
}

pub fn open(sealed: Sealed, machine: &str, fp: &str, ttl: u32) -> Result<Zeroizing<Vec<u8>>> {
    let p = PENDING
        .lock()
        .unwrap()
        .remove(&sealed.id)
        .ok_or_else(|| invalid("Expired or used SSH challenge"))?;
    if p.created.elapsed() >= TTL
        || p.context != context(machine, fp, ttl, &sealed.id, &public(&p.private)?)
    {
        return Err(bad(()));
    }
    let mut data = Zeroizing::new(decode(&sealed.ciphertext)?);
    let len = cipher(p.private, &sealed.sender, &p.context)?
        .open_in_place(nonce(), aead::Aad::from(p.context.as_bytes()), &mut data)
        .map_err(bad)?
        .len();
    data.truncate(len);
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_pinned_target_can_open_once() {
        let home = tempfile::tempdir().unwrap();
        let agent = Agent {
            home: home.path().into(),
            socket: "unused".into(),
        };
        let pin = pin(home.path()).unwrap();
        let challenge = || agent.challenge("dev", "SHA256:fixture", 3600).unwrap();
        let seal_one = || {
            seal(
                challenge(),
                &pin,
                "dev",
                "SHA256:fixture",
                3600,
                b"fixture password",
            )
            .unwrap()
        };
        let message = serde_json::to_value(seal_one()).unwrap();
        assert!(!message.to_string().contains("fixture password"));
        let receive = || {
            open(
                serde_json::from_value(message.clone()).unwrap(),
                "dev",
                "SHA256:fixture",
                3600,
            )
        };
        assert_eq!(&**receive().unwrap(), b"fixture password");
        assert!(receive().is_err());
        assert!(
            seal(
                challenge(),
                &B64.encode([0; 32]),
                "dev",
                "SHA256:fixture",
                3600,
                b""
            )
            .is_err()
        );
        assert!(seal(challenge(), &pin, "other", "SHA256:fixture", 3600, b"").is_err());
        assert!(open(seal_one(), "dev", "other", 3600).is_err());
        assert!(open(seal_one(), "dev", "SHA256:fixture", 0).is_err());
        let mut message = seal_one();
        message.ciphertext = B64.encode([0; 32]);
        assert!(open(message, "dev", "SHA256:fixture", 3600).is_err());
        let expired = seal_one();
        PENDING
            .lock()
            .unwrap()
            .get_mut(&expired.id)
            .unwrap()
            .created -= TTL;
        assert!(open(expired, "dev", "SHA256:fixture", 3600).is_err());
    }
}

//! Machine tokens for the hub: the enrollment line format, token hashing, and the machines file.
//!
//! A machine keeps its token in a `0600` file. The hub keeps only `<name> sha256:<hex>` lines, so a
//! leaked machines file cannot be used to connect as a machine.

use crate::error::{AuthError, Result};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, fs, io::ErrorKind, path::Path};

const HASH_PREFIX: &str = "sha256:";
const MAX_NAME_LEN: usize = 63;

/// One enrolled machine: its display name and the SHA-256 of its token.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MachineEntry {
    pub name: String,
    pub token_sha256: String,
}

impl MachineEntry {
    /// The line to add to the hub's machines file.
    pub fn line(&self) -> String {
        format!("{} {HASH_PREFIX}{}", self.name, self.token_sha256)
    }

    /// The same entry as a `dashboard hub --machine` value.
    pub fn flag(&self) -> String {
        format!("{}={HASH_PREFIX}{}", self.name, self.token_sha256)
    }
}

/// Lowercase letters, digits, `.`, `_` and `-`, starting with a letter or digit, at most 63 long.
pub fn validate_name(name: &str) -> std::result::Result<(), String> {
    let mut chars = name.chars();
    let valid = name.len() <= MAX_NAME_LEN
        && chars
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c));
    if valid {
        Ok(())
    } else {
        Err(format!(
            "invalid machine name {name:?}; use up to {MAX_NAME_LEN} lowercase letters, digits, '.', '_' or '-', starting with a letter or digit"
        ))
    }
}

/// Hex SHA-256 of a token, ignoring surrounding whitespace.
pub fn hash_token(token: &str) -> String {
    Sha256::digest(token.trim().as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A human label is presentation only; enrollment names still identify and authorize machines.
pub fn parse_display_name(value: &str) -> std::result::Result<String, String> {
    let name = value.trim();
    if name.is_empty() || name.chars().count() > 80 || value.chars().any(char::is_control) {
        return Err("display name must contain 1–80 characters and no control characters".into());
    }
    Ok(name.to_owned())
}

/// Parse a machines file: one `<name> sha256:<hex>` per line, `#` comments, blank lines ignored.
pub fn parse_machines(body: &str) -> std::result::Result<Vec<MachineEntry>, String> {
    let mut entries = Vec::new();
    let mut names = HashSet::new();
    let mut hashes = HashSet::new();
    for (index, raw) in body.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let at = |msg: String| format!("line {}: {msg}", index + 1);
        let mut fields = line.split_whitespace();
        let (Some(name), Some(hash), None) = (fields.next(), fields.next(), fields.next()) else {
            return Err(at("expected `<name> sha256:<hex>`".into()));
        };
        validate_name(name).map_err(at)?;
        let hex = parse_hash(hash).map_err(at)?;
        if !names.insert(name.to_owned()) {
            return Err(at(format!("machine {name} is listed twice")));
        }
        if !hashes.insert(hex.clone()) {
            return Err(at(format!("machine {name} reuses another machine's token")));
        }
        entries.push(MachineEntry {
            name: name.to_owned(),
            token_sha256: hex,
        });
    }
    Ok(entries)
}

fn parse_hash(hash: &str) -> std::result::Result<String, String> {
    hash.strip_prefix(HASH_PREFIX)
        .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| format!("expected a {HASH_PREFIX} followed by 64 hex digits"))
}

/// Parse one `--machine <name>=sha256:<hex>` value.
pub fn parse_machine_flag(value: &str) -> std::result::Result<MachineEntry, String> {
    let (name, hash) = value
        .split_once('=')
        .ok_or_else(|| format!("expected <name>=sha256:<hex>, got {value:?}"))?;
    let name = name.trim();
    validate_name(name)?;
    Ok(MachineEntry {
        name: name.to_owned(),
        token_sha256: parse_hash(hash.trim())?,
    })
}

/// Reject a machine name or token that appears more than once across every source.
pub fn check_unique(entries: &[MachineEntry]) -> Result<()> {
    let mut names = HashSet::new();
    let mut hashes = HashSet::new();
    for entry in entries {
        if !names.insert(entry.name.as_str()) {
            return Err(AuthError::Usage(format!(
                "machine {} is listed twice",
                entry.name
            )));
        }
        if !hashes.insert(entry.token_sha256.as_str()) {
            return Err(AuthError::Usage(format!(
                "machine {} reuses another machine's token",
                entry.name
            )));
        }
    }
    Ok(())
}

/// Read and parse the hub's machines file.
pub fn load_machines(path: &Path) -> Result<Vec<MachineEntry>> {
    let body = fs::read_to_string(path)?;
    parse_machines(&body)
        .map_err(|msg| AuthError::InvalidInput(format!("machines file {}: {msg}", path.display())))
}

/// Read an existing token file; a machine token must come from `dashboard enroll`.
pub fn read_token(path: &Path) -> Result<String> {
    match fs::read_to_string(path) {
        Ok(body) if !body.trim().is_empty() => Ok(body.trim().to_owned()),
        Ok(_) => Err(AuthError::InvalidInput(format!(
            "token file {} is empty",
            path.display()
        ))),
        Err(err) if err.kind() == ErrorKind::NotFound => Err(AuthError::InvalidInput(format!(
            "token file {} does not exist; create it with `agent-auth dashboard enroll <name> --token-file <path>`",
            path.display()
        ))),
        Err(err) => Err(err.into()),
    }
}

/// Find the machine whose token hashes to the same value, comparing in constant time.
pub fn find_by_token<'a>(entries: &'a [MachineEntry], token: &str) -> Option<&'a MachineEntry> {
    let hash = hash_token(token);
    let mut found = None;
    for entry in entries {
        let same = entry.token_sha256.len() == hash.len()
            && entry
                .token_sha256
                .bytes()
                .zip(hash.bytes())
                .fold(0u8, |acc, (a, b)| acc | (a ^ b))
                == 0;
        if same {
            found = Some(entry);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH_A: &str = "a665a45920422f9d417e4867efdc4fb8a04a1f3fff1fa07e998e86f7f7a27ae3";

    #[test]
    fn names_are_validated() {
        for ok in ["build-box", "a", "build-01", "laptop.home", "x_y"] {
            assert!(validate_name(ok).is_ok(), "{ok}");
        }
        for bad in ["", "-x", "Dev", "has space", "a/b", &"a".repeat(64)] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn hashes_ignore_surrounding_whitespace() {
        assert_eq!(hash_token("123"), HASH_A);
        assert_eq!(hash_token(" 123\n"), HASH_A);
        let entry = MachineEntry {
            name: "build-box".into(),
            token_sha256: HASH_A.into(),
        };
        assert_eq!(entry.line(), format!("build-box sha256:{HASH_A}"));
    }

    #[test]
    fn machines_file_parses_and_rejects_mistakes() {
        let body = format!(
            "# hub machines\n\nbuild-box sha256:{}  # the build-box\nlaptop sha256:{}\n",
            HASH_A.to_uppercase(),
            hash_token("other")
        );
        let entries = parse_machines(&body).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].token_sha256, HASH_A);
        assert_eq!(find_by_token(&entries, "123").unwrap().name, "build-box");
        assert_eq!(find_by_token(&entries, "other").unwrap().name, "laptop");
        assert!(find_by_token(&entries, "nope").is_none());

        let cases = [
            ("build-box", "line 1: expected"),
            ("build-box sha256:abc", "64 hex digits"),
            (&format!("build-box md5:{HASH_A}"), "64 hex digits"),
            (&format!("Dev sha256:{HASH_A}"), "invalid machine name"),
            (&format!("a sha256:{HASH_A} extra"), "expected"),
            (
                &format!("a sha256:{HASH_A}\na sha256:{}", hash_token("x")),
                "listed twice",
            ),
            (
                &format!("a sha256:{HASH_A}\nb sha256:{HASH_A}"),
                "reuses another machine's token",
            ),
        ];
        for (body, needle) in cases {
            let err = parse_machines(body).unwrap_err();
            assert!(err.contains(needle), "{body:?}: {err}");
        }
        assert!(parse_machines("").unwrap().is_empty());
    }

    #[test]
    fn machine_flags_parse_and_duplicates_are_refused() {
        let entry =
            parse_machine_flag(&format!(" build-box = sha256:{} ", HASH_A.to_uppercase())).unwrap();
        assert_eq!(entry.name, "build-box");
        assert_eq!(entry.token_sha256, HASH_A);
        assert_eq!(entry.flag(), format!("build-box=sha256:{HASH_A}"));
        assert_eq!(parse_machine_flag(&entry.flag()).unwrap(), entry);
        for bad in [
            "build-box".to_owned(),
            format!("Bad=sha256:{HASH_A}"),
            "build-box=sha256:abc".to_owned(),
        ] {
            assert!(parse_machine_flag(&bad).is_err(), "{bad}");
        }

        let other = MachineEntry {
            name: "laptop".into(),
            token_sha256: hash_token("other"),
        };
        assert!(check_unique(&[entry.clone(), other.clone()]).is_ok());
        let twice = check_unique(&[entry.clone(), entry.clone()]).unwrap_err();
        assert_eq!(twice.code(), "invalid_arguments");
        assert!(twice.to_string().contains("listed twice"));
        let shared = MachineEntry {
            name: "laptop".into(),
            token_sha256: HASH_A.into(),
        };
        let reused = check_unique(&[entry, shared]).unwrap_err();
        assert!(
            reused
                .to_string()
                .contains("reuses another machine's token")
        );
    }

    #[test]
    fn files_load_and_tokens_must_exist() {
        let tmp = tempfile::tempdir().unwrap();
        let machines = tmp.path().join("machines");
        fs::write(&machines, format!("build-box sha256:{HASH_A}\n")).unwrap();
        assert_eq!(load_machines(&machines).unwrap().len(), 1);
        fs::write(&machines, "broken").unwrap();
        let err = load_machines(&machines).unwrap_err();
        assert_eq!(err.code(), "invalid_input");
        assert!(err.to_string().contains("line 1"));
        assert_eq!(
            load_machines(&tmp.path().join("missing"))
                .unwrap_err()
                .code(),
            "io_error"
        );

        let token = tmp.path().join("token");
        let err = read_token(&token).unwrap_err();
        assert!(err.to_string().contains("dashboard enroll"));
        fs::write(&token, " \n").unwrap();
        assert!(
            read_token(&token)
                .unwrap_err()
                .to_string()
                .contains("empty")
        );
        fs::write(&token, "abc\n").unwrap();
        assert_eq!(read_token(&token).unwrap(), "abc");
        assert_eq!(read_token(tmp.path()).unwrap_err().code(), "io_error");
    }
}

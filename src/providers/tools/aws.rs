use crate::{
    protocol::{ErrorDetail, format_rfc3339},
    providers::ProviderContext,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};
use time::OffsetDateTime;

/// AWS `aws login` sign-in sessions have a 12-hour ceiling for asynchronous service-side
/// authorization even though the cached refresh token continues minting 15-minute STS tokens.
pub(crate) const LOGIN_SESSION_MAX_AGE_SECS: i64 = 12 * 3600;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct IdTokenClaims {
    pub iat: i64,
    pub sub: Option<String>,
}

fn home_dir(ctx: &ProviderContext) -> Option<PathBuf> {
    ctx.home.clone().or_else(dirs::home_dir)
}

fn env_override(ctx: &ProviderContext, key: &str, inherit_when_isolated: bool) -> Option<String> {
    if let Some(val) = ctx.extra_env.get(key) {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    if (inherit_when_isolated || ctx.home.is_none())
        && let Ok(val) = std::env::var(key)
    {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    None
}

pub(crate) fn active_profile(ctx: &ProviderContext) -> Option<String> {
    env_override(ctx, "AWS_PROFILE", true)
}

/// User profile section names in an AWS config file, excluding service and SSO metadata sections.
pub(crate) fn profile_names(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let header = line.trim().strip_prefix('[')?.strip_suffix(']')?.trim();
            if header.starts_with("sso-session ")
                || header.starts_with("services ")
                || header == "plugins"
            {
                return None;
            }
            Some(
                header
                    .strip_prefix("profile ")
                    .unwrap_or(header)
                    .trim()
                    .to_owned(),
            )
        })
        .filter(|name| !name.is_empty())
        .collect()
}

pub(crate) fn config_path(ctx: &ProviderContext) -> Option<PathBuf> {
    if let Some(path) = env_override(ctx, "AWS_CONFIG_FILE", false) {
        return Some(PathBuf::from(path));
    }
    home_dir(ctx).map(|h| h.join(".aws/config"))
}

pub(crate) fn login_cache_dir(ctx: &ProviderContext) -> Option<PathBuf> {
    if let Some(path) = env_override(ctx, "AWS_LOGIN_CACHE_DIRECTORY", false) {
        return Some(PathBuf::from(path));
    }
    home_dir(ctx).map(|h| h.join(".aws/login/cache"))
}

pub(crate) fn config_has_region(ctx: &ProviderContext) -> bool {
    let Some(path) = config_path(ctx) else {
        return false;
    };
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    text.lines()
        .map(str::trim)
        .any(|line| line.starts_with("region") && line.contains('='))
}

fn section_matches_profile(header: &str, profile: &str) -> bool {
    let inner = header.trim();
    if profile == "default" {
        return inner == "default";
    }
    if inner == profile {
        return true;
    }
    inner
        .strip_prefix("profile")
        .is_some_and(|rest| rest.starts_with(char::is_whitespace) && rest.trim() == profile)
}

pub(crate) fn config_login_session(ctx: &ProviderContext, profile: &str) -> Option<String> {
    let path = config_path(ctx)?;
    let text = fs::read_to_string(path).ok()?;
    parse_config_login_session(&text, profile)
}

fn parse_config_login_session(text: &str, profile: &str) -> Option<String> {
    let mut in_section = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(header) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            in_section = section_matches_profile(header, profile);
            continue;
        }
        if !in_section {
            continue;
        }
        if let Some((k, v)) = line.split_once('=')
            && k.trim() == "login_session"
        {
            let val = v.trim();
            if !val.is_empty() {
                return Some(val.to_owned());
            }
        }
    }
    None
}

pub(crate) fn cache_filename(login_session: &str) -> String {
    let digest = Sha256::digest(login_session.as_bytes());
    let mut out = String::with_capacity(digest.len() * 2 + 5);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out.push_str(".json");
    out
}

pub(crate) fn parse_id_token_claims(val: &Value) -> Option<IdTokenClaims> {
    let token = val.get("idToken").and_then(Value::as_str)?;
    let mut parts = token.split('.');
    let _header = parts.next()?;
    let payload = parts.next()?;
    let _sig = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let decoded = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    let claims: Value = serde_json::from_slice(&decoded).ok()?;
    let iat = claims
        .get("iat")
        .and_then(Value::as_i64)
        .filter(|&t| t > 0)?;
    let sub = claims
        .get("sub")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    Some(IdTokenClaims { iat, sub })
}

fn read_cache_claims(path: &Path) -> Option<IdTokenClaims> {
    let text = fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&text).ok()?;
    parse_id_token_claims(&val)
}

pub(crate) fn find_login_session_created_at(
    ctx: &ProviderContext,
    caller_arn: Option<&str>,
) -> Option<i64> {
    let cache_dir = login_cache_dir(ctx)?;
    let profile = active_profile(ctx);
    let profile_name = profile.as_deref().unwrap_or("default");

    if let Some(session_arn) = config_login_session(ctx, profile_name)
        && let Some(claims) = read_cache_claims(&cache_dir.join(cache_filename(&session_arn)))
    {
        return Some(claims.iat);
    }

    if let Some(arn) = caller_arn {
        if let Some(claims) = read_cache_claims(&cache_dir.join(cache_filename(arn))) {
            return Some(claims.iat);
        }
        if let Ok(entries) = fs::read_dir(&cache_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.extension().and_then(|e| e.to_str()) != Some("json") {
                    continue;
                }
                if let Some(claims) = read_cache_claims(&p)
                    && claims.sub.as_deref() == Some(arn)
                {
                    return Some(claims.iat);
                }
            }
        }
    }

    None
}

pub(crate) fn session_expired_error(created_at: i64) -> ErrorDetail {
    let started = OffsetDateTime::from_unix_timestamp(created_at)
        .map(format_rfc3339)
        .unwrap_or_else(|_| created_at.to_string());
    ErrorDetail {
        reason: Some("session_expired".into()),
        code: "session_expired".into(),
        message: format!(
            "AWS login session exceeded the 12-hour limit (started {started}). Asynchronous AWS operations fail until you sign in again."
        ),
        retryable: false,
        hint: Some(
            "Run `agent-auth provider login aws` (or `aws login`) to start a fresh session.".into(),
        ),
    }
}

pub(crate) fn check_session_freshness(
    ctx: &ProviderContext,
    caller_arn: Option<&str>,
    now: i64,
) -> Option<ErrorDetail> {
    if let Some(created_at) = find_login_session_created_at(ctx, caller_arn) {
        if now >= created_at.saturating_add(LOGIN_SESSION_MAX_AGE_SECS) {
            return Some(session_expired_error(created_at));
        }
        return None;
    }

    if let Some(home) = home_dir(ctx)
        && let Some(expires_at) = crate::dashboard::sync::aws_lease_session_expires_at(&home)
        && now >= expires_at
    {
        return Some(session_expired_error(
            expires_at.saturating_sub(LOGIN_SESSION_MAX_AGE_SECS),
        ));
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn make_jwt(claims: &Value) -> String {
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"ES256","typ":"JWT"}"#);
        let body = URL_SAFE_NO_PAD.encode(claims.to_string());
        format!("{header}.{body}.sig")
    }

    #[test]
    fn parses_config_login_session_for_default_and_named_profiles() {
        let cfg = r#"
# comment
[default]
region = us-east-2
login_session = arn:aws:sts::123456789012:assumed-role/Admin/default-sess

[profile staging]
login_session = arn:aws:sts::123456789012:assumed-role/Admin/staging-sess
"#;
        assert_eq!(
            parse_config_login_session(cfg, "default").as_deref(),
            Some("arn:aws:sts::123456789012:assumed-role/Admin/default-sess")
        );
        assert_eq!(
            parse_config_login_session(cfg, "staging").as_deref(),
            Some("arn:aws:sts::123456789012:assumed-role/Admin/staging-sess")
        );
        assert_eq!(parse_config_login_session(cfg, "missing"), None);
    }

    #[test]
    fn computes_aws_cli_sha256_cache_filename() {
        assert_eq!(
            cache_filename("arn:aws:sts::123456789012:assumed-role/Admin/example-session"),
            "42db082f1624bb0e526655957b9d3a7cb338d8dab55d06b493f87980b23c15c9.json"
        );
    }

    #[test]
    fn parses_id_token_iat_and_sub() {
        let jwt = make_jwt(&json!({
            "iat": 1700000000,
            "exp": 1700000900,
            "sub": "arn:aws:sts::123456789012:assumed-role/Admin/abc"
        }));
        let claims = parse_id_token_claims(&json!({ "idToken": jwt })).unwrap();
        assert_eq!(claims.iat, 1700000000);
        assert_eq!(
            claims.sub.as_deref(),
            Some("arn:aws:sts::123456789012:assumed-role/Admin/abc")
        );
        assert!(parse_id_token_claims(&json!({ "idToken": "not-a-jwt" })).is_none());
        assert!(parse_id_token_claims(&json!({ "idToken": "a.b.c.d" })).is_none());
        assert!(parse_id_token_claims(&json!({})).is_none());
    }
}

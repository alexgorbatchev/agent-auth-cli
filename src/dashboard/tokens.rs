//! Dashboard API credentials are independent of browser cookies and connector enrollment.
use super::{
    api::ApiError,
    http::{Gate, constant_time_eq},
    machines::hash_token,
    runtime,
};
use crate::{error::Result, session::store};
use axum::{
    Json,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{fs, io::Write, path::PathBuf, sync::Mutex};
use time::OffsetDateTime;

#[derive(Clone, Serialize, Deserialize, Debug)]
struct Token {
    id: String,
    name: String,
    expires_at: i64,
    digest: String,
    group: Option<String>,
    #[serde(default)]
    upgrades: bool,
}

#[derive(Default, Debug)]
pub(super) struct Tokens {
    file: PathBuf,
    records: Mutex<Vec<Token>>,
    grants: Mutex<std::collections::BTreeMap<String, (super::lease::Grant, Vec<String>)>>,
}

pub(super) fn save(path: &std::path::Path, data: &impl Serialize) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    file.write_all(&serde_json::to_vec(data)?)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}

fn now() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

impl Tokens {
    pub fn open(file: PathBuf) -> Result<Self> {
        let records = match fs::read(&file) {
            Ok(data) => serde_json::from_slice(&data)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self {
            file,
            records: Mutex::new(records),
            grants: Mutex::default(),
        })
    }
    pub fn publish(&self, id: &str, value: Option<(super::lease::Grant, Vec<String>)>) {
        let mut grants = self.grants.lock().unwrap();
        grants.remove(id);
        if let Some(grant) = value {
            grants.insert(id.to_owned(), grant);
        } else if self
            .records
            .lock()
            .unwrap()
            .iter()
            .any(|t| t.group.as_deref() == Some(id))
        {
            // No enrolled machine remains. End matching CLI followers as well.
            if self
                .update(|items| {
                    items.retain(|t| t.group.as_deref() != Some(id));
                    true
                })
                .is_err()
            {
                eprintln!("[hub] Could not retire inactive CLI tokens");
            }
        }
    }
    fn find(&self, value: &str) -> Option<Token> {
        let (scheme, key) = value.split_once(' ')?;
        if !scheme.eq_ignore_ascii_case("bearer") || !key.starts_with("aa_") {
            return None;
        }
        let hash = hash_token(key);
        self.records
            .lock()
            .unwrap()
            .iter()
            .find(|t| t.expires_at > now() && constant_time_eq(&hash, &t.digest))
            .cloned()
    }
    pub fn permits(&self, value: &str, path: &str) -> bool {
        let Some(token) = self.find(value) else {
            return false;
        };
        if token.upgrades {
            return path == "/api/cli/upgrades";
        }
        if token.group.is_some() {
            return path == "/api/cli/codex";
        }
        let Some(route) = path.strip_prefix("/api/cli/") else {
            return false;
        };
        let parts: Vec<_> = route.split('/').collect();

        let action = match parts.as_slice() {
            ["machines", name, tail @ ..] if super::machines::validate_name(name).is_ok() => tail,
            other => other,
        };
        action
            .iter()
            .all(|part| store::validate_session_id(part).is_ok())
            && matches!(
                action,
                ["dashboard" | "hub" | "ssh"]
                    | ["providers", _, "login" | "switch"]
                    | ["sessions", _, "submit" | "cancel"]
            )
    }
    fn update(
        &self,
        mutate: impl FnOnce(&mut Vec<Token>) -> bool,
    ) -> std::result::Result<(), ApiError> {
        let mut records = self.records.lock().unwrap();
        let mut next = records.clone();
        next.retain(|t| t.expires_at > now());
        if !mutate(&mut next) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "token_conflict",
                "Unknown token or duplicate name.",
            ));
        }
        save(&self.file, &next).map_err(|_| unavailable())?;
        *records = next;
        Ok(())
    }
}

fn unavailable() -> ApiError {
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "token_store",
        "Could not save CLI tokens. Check the dashboard state directory.",
    )
}

#[derive(Deserialize)]
pub(super) struct Create {
    name: String,
    days: u16,
    group: Option<String>,
    #[serde(default)]
    upgrades: bool,
}

pub(super) async fn list(State(gate): State<Gate>) -> Response {
    let grants = gate.tokens.grants.lock().unwrap();
    let groups: Vec<_> = grants
        .iter()
        .map(|(id, (_, machines))| json!({"id":id,"machines":machines}))
        .collect();
    let records = gate.tokens.records.lock().unwrap();
    let items: Vec<_> = records
        .iter()
        .filter(|t| t.expires_at > now())
        .map(|t| json!({"id":t.id,"name":t.name,"expires_at":t.expires_at,"group":t.group,"upgrades":t.upgrades}))
        .collect();
    Json(json!({"schema_version":1,"tokens":items,"groups":groups})).into_response()
}

pub(super) async fn create(
    State(gate): State<Gate>,
    body: axum::body::Bytes,
) -> std::result::Result<Response, ApiError> {
    let input: Create = super::http::parse_body(&body)?;
    let name = input.name.trim();
    if input.upgrades && (input.group.is_some() || gate.mode != super::http::PageMode::Hub) {
        return Err(ApiError::not_found());
    }
    if name.is_empty()
        || name.len() > 80
        || name.chars().any(char::is_control)
        || !(1..=365).contains(&input.days)
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_token",
            "Use a name up to 80 bytes and a lifetime of 1–365 days.",
        ));
    }
    if let Some(id) = &input.group
        && !gate.tokens.grants.lock().unwrap().contains_key(id)
    {
        return Err(ApiError::not_found());
    }
    let secret = format!(
        "aa_{}",
        runtime::generate_token().map_err(|_| unavailable())?
    );
    let token = Token {
        id: store::generate_session_id().map_err(|_| unavailable())?,
        name: name.into(),
        expires_at: now() + i64::from(input.days) * 86400,
        digest: hash_token(&secret),
        group: input.group,
        upgrades: input.upgrades,
    };
    let response = json!({"schema_version":1,"token":secret,"id":token.id,"name":token.name,"expires_at":token.expires_at,"group":token.group,"upgrades":token.upgrades});
    gate.tokens.update(|items| {
        if items.iter().any(|t| t.name == name) {
            return false;
        }
        items.push(token);
        true
    })?;
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(response),
    )
        .into_response())
}

pub(super) async fn revoke(
    State(gate): State<Gate>,
    Path(id): Path<String>,
) -> std::result::Result<StatusCode, ApiError> {
    gate.tokens.update(|items| {
        let before = items.len();
        items.retain(|t| t.id != id);
        before != items.len()
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// A cookie, control token or machine enrollment can never redeem a handoff.
pub(super) async fn receive(
    State(gate): State<Gate>,
    headers: axum::http::HeaderMap,
) -> std::result::Result<Response, ApiError> {
    let group = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| gate.tokens.find(v))
        .and_then(|t| t.group)
        .ok_or_else(ApiError::unauthorized)?;
    let grants = gate.tokens.grants.lock().unwrap();
    let (grant, _) = grants
        .get(&group)
        .filter(|(g, _)| g.claims().is_ok())
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "grant_unavailable",
                "The hub has no current Codex grant.",
            )
        })?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(grant)).into_response())
}

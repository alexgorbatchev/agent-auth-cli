//! Hub-coordinated credential sync and owner-backed short-lived leasing.
//!
//! Portable providers (`amp`, `docker`, `fly`, `gh`, `npm`) are exported from a signed-in
//! source host and imported on selected target hosts in memory over the enrolled WebSocket.
//! Rotating providers (`aws`, `claude`, `vercel`) persist only lease group membership (never secrets) so the
//! hub can request fresh short-lived access bundles from the source host before expiry and push
//! renewals to leased targets.
use super::{Hub, HubMessage, HubState, lock, log_action};
use crate::{
    dashboard::{
        api::{ApiError, MachineState},
        sync::{CredentialBundle, SyncMode, sync_mode},
        tokens::save,
    },
    error::Result,
    protocol::{ProviderAuthState, SCHEMA_VERSION},
    session::store,
};
use axum::{
    Json,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    future::Future,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::task::JoinSet;

#[derive(Clone, Debug, Deserialize, Serialize)]
struct LeaseGroup {
    id: String,
    provider: String,
    source: String,
    source_hash: String,
    members: BTreeMap<String, String>,
}

pub(super) struct SyncBroker {
    root: PathBuf,
    tasks: Mutex<JoinSet<()>>,
}

impl SyncBroker {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            tasks: Mutex::default(),
        }
    }

    fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        let mut tasks = lock(&self.tasks);
        while tasks.try_join_next().is_some() {}
        tasks.spawn(task);
    }

    pub fn resume(&self, hub: &Arc<Hub>) -> Result<()> {
        if !self.root.exists() {
            return Ok(());
        }
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Ok(data) = fs::read(&path) else {
                continue;
            };
            let Ok(group) = serde_json::from_slice::<LeaseGroup>(&data) else {
                continue;
            };
            if sync_mode(&group.provider) != SyncMode::Lease || group.members.is_empty() {
                let _ = fs::remove_file(&path);
                continue;
            }
            self.spawn(maintain_lease(hub.clone(), self.root.clone(), group, None));
        }
        Ok(())
    }

    pub async fn drain(&self) {
        let mut tasks = std::mem::take(&mut *lock(&self.tasks));
        while tasks.join_next().await.is_some() {}
    }
}

#[derive(Deserialize)]
struct SyncRequest {
    provider: String,
    source: String,
    targets: Vec<String>,
}

#[derive(Serialize)]
pub(super) struct TargetResult {
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Serialize)]
pub(super) struct SyncResponse {
    schema_version: u32,
    provider: String,
    mode: SyncMode,
    source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    group: Option<String>,
    results: BTreeMap<String, TargetResult>,
}

fn error_message(body: &Value, status: u16) -> String {
    body.get("error")
        .and_then(|e| {
            e.as_str()
                .or_else(|| e.get("message").and_then(Value::as_str))
        })
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("target returned status {status}"))
}

fn renewal_lead_secs(provider: &str) -> i64 {
    match provider {
        "aws" => 180,
        "claude" => 1200,
        // The Vercel CLI renews a token only once it has expired.
        "vercel" => -5,
        _ => 300,
    }
}

fn group_path(root: &Path, id: &str) -> PathBuf {
    root.join(format!("{id}.json"))
}

pub(super) async fn sync_credentials(
    State(state): State<HubState>,
    headers: HeaderMap,
    body: Bytes,
) -> std::result::Result<Json<SyncResponse>, ApiError> {
    let req: SyncRequest = super::http::parse_body(&body)?;
    let mode = sync_mode(&req.provider);
    if mode == SyncMode::None {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "unsupported_sync",
            format!("{} does not support credential sync", req.provider),
        ));
    }

    let targets: BTreeSet<String> = req
        .targets
        .into_iter()
        .filter(|t| t != &req.source)
        .collect();
    if targets.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_targets",
            "select at least one target machine different from the source",
        ));
    }

    let views = state.hub.views();
    let Some(source_view) = views.iter().find(|v| v.name == req.source) else {
        return Err(ApiError::machine_not_found(&req.source));
    };
    if source_view.state != MachineState::Online {
        return Err(ApiError::machine_offline(&req.source));
    }
    let Some(source_card) = source_view
        .providers
        .iter()
        .find(|c| c.descriptor.id == req.provider)
    else {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "provider_not_found",
            format!("{} is not enabled on {}", req.provider, req.source),
        ));
    };
    if source_card
        .check
        .report
        .as_ref()
        .is_none_or(|r| r.status != ProviderAuthState::Authenticated)
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "source_unauthenticated",
            format!("{} is not signed in to {}", req.source, req.provider),
        ));
    }
    if mode == SyncMode::Lease && source_card.fleet_managed {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "source_is_leased",
            format!(
                "{} holds a leased {} credential; sync from a machine signed in directly",
                req.source, req.provider
            ),
        ));
    }

    for target in &targets {
        if !views.iter().any(|v| v.name == *target) {
            return Err(ApiError::machine_not_found(target));
        }
    }

    log_action(
        &state,
        &headers,
        &req.source,
        &format!("fleet/sync/{}", req.provider),
    );

    let (status, export_body) = state
        .hub
        .send(&req.source, |id| HubMessage::ExportCredential {
            id,
            provider: req.provider.clone(),
        })
        .await?;
    if status != 200 {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "export_failed",
            error_message(&export_body, status),
        ));
    }
    let Ok(bundle) = serde_json::from_value::<CredentialBundle>(export_body) else {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "invalid_bundle",
            "source host returned an invalid credential bundle",
        ));
    };

    let group_id = if mode == SyncMode::Lease {
        let Ok(gid) = store::generate_session_id() else {
            return Err(ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "lease_id_failed",
                "failed to allocate lease group id",
            ));
        };
        Some(gid)
    } else {
        None
    };

    let mut results = BTreeMap::new();
    let mut jobs = JoinSet::new();
    for target in targets {
        let Some(view) = views.iter().find(|v| v.name == target) else {
            continue;
        };
        if view.state != MachineState::Online {
            results.insert(
                target,
                TargetResult {
                    status: "failed",
                    error: Some("machine is offline".into()),
                },
            );
            continue;
        }
        let hub = state.hub.clone();
        let bundle = bundle.clone();
        let group = group_id.clone();
        jobs.spawn(async move {
            let outcome = hub
                .send(&target, |id| HubMessage::ImportCredential {
                    id,
                    bundle,
                    group,
                    renew: false,
                })
                .await;
            (target, outcome)
        });
    }

    let mut synced_members = BTreeMap::new();
    while let Some(joined) = jobs.join_next().await {
        let Ok((target, outcome)) = joined else {
            continue;
        };
        match outcome {
            Ok((200, _)) => {
                if let Some(entry) = state.hub.machines.iter().find(|m| m.name == target) {
                    synced_members.insert(target.clone(), entry.token_sha256.clone());
                }
                results.insert(
                    target,
                    TargetResult {
                        status: "synced",
                        error: None,
                    },
                );
            }
            Ok((code, body)) => {
                results.insert(
                    target,
                    TargetResult {
                        status: "failed",
                        error: Some(error_message(&body, code)),
                    },
                );
            }
            Err(err) => {
                results.insert(
                    target,
                    TargetResult {
                        status: "failed",
                        error: Some(err.body.error.message),
                    },
                );
            }
        }
    }

    let active_group = if mode == SyncMode::Lease && !synced_members.is_empty() {
        let id = group_id.unwrap();
        let source_hash = state
            .hub
            .machines
            .iter()
            .find(|m| m.name == req.source)
            .map(|m| m.token_sha256.clone())
            .unwrap_or_default();
        let group = LeaseGroup {
            id: id.clone(),
            provider: req.provider.clone(),
            source: req.source.clone(),
            source_hash,
            members: synced_members,
        };
        let _ = store::ensure_runtime_dir(&state.sync.root);
        if save(&group_path(&state.sync.root, &id), &group).is_ok() {
            state.sync.spawn(maintain_lease(
                state.hub.clone(),
                state.sync.root.clone(),
                group,
                bundle.expires_at,
            ));
            Some(id)
        } else {
            None
        }
    } else {
        None
    };

    Ok(Json(SyncResponse {
        schema_version: SCHEMA_VERSION,
        provider: req.provider,
        mode,
        source: req.source,
        group: active_group,
        results,
    }))
}

async fn maintain_lease(
    hub: Arc<Hub>,
    root: PathBuf,
    mut group: LeaseGroup,
    mut expires_at: Option<i64>,
) {
    let path = group_path(&root, &group.id);
    let mut stop = hub.shutdown.subscribe();
    let mut changes = hub.events.subscribe();
    let mut tick = tokio::time::interval(Duration::from_secs(60));
    tick.tick().await;
    let lead = renewal_lead_secs(&group.provider);

    loop {
        let source_still_enrolled = hub
            .machines
            .iter()
            .any(|m| m.name == group.source && m.token_sha256 == group.source_hash);
        let old_len = group.members.len();
        group.members.retain(|name, hash| {
            hub.machines
                .iter()
                .any(|m| m.name == *name && m.token_sha256 == *hash)
        });
        if !source_still_enrolled || group.members.is_empty() {
            let _ = fs::remove_file(&path);
            return;
        }
        if group.members.len() != old_len {
            let _ = save(&path, &group);
        }

        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        if expires_at.is_none_or(|exp| now >= exp - lead)
            && let Ok((200, body)) = hub
                .send(&group.source, |id| HubMessage::ExportCredential {
                    id,
                    provider: group.provider.clone(),
                })
                .await
            && let Ok(bundle) = serde_json::from_value::<CredentialBundle>(body)
        {
            expires_at = bundle.expires_at;
            let mut dropped = Vec::new();
            let mut jobs = JoinSet::new();
            for target in group.members.keys().cloned() {
                let hub = hub.clone();
                let bundle = bundle.clone();
                let gid = group.id.clone();
                jobs.spawn(async move {
                    let res = hub
                        .send(&target, |id| HubMessage::ImportCredential {
                            id,
                            bundle,
                            group: Some(gid),
                            renew: true,
                        })
                        .await;
                    (target, res)
                });
            }
            while let Some(joined) = jobs.join_next().await {
                if let Ok((target, Ok((409, _)))) = joined {
                    dropped.push(target);
                }
            }
            if !dropped.is_empty() {
                for target in dropped {
                    group.members.remove(&target);
                }
                if group.members.is_empty() {
                    let _ = fs::remove_file(&path);
                    return;
                }
                let _ = save(&path, &group);
            }
        }

        tokio::select! {
            _ = stop.wait_for(|s| *s) => return,
            _ = tick.tick() => {}
            _ = changes.recv() => {}
        }
    }
}

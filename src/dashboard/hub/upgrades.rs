//! Desired versions survive hub replacement. Only the deployment manager can publish releases.
//! A machine receives a version, never a download URL or command.
use super::*;
use crate::dashboard::tokens;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::PathBuf;
use time::OffsetDateTime;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Default, Clone, Serialize, Deserialize)]
struct Plan {
    latest: Option<String>,
    checked: i64,
    hub: Option<String>,
    policies: BTreeMap<String, String>,
    requested: BTreeMap<String, String>,
    results: BTreeMap<String, String>,
    containers: Vec<String>,
    seen: BTreeMap<String, String>,
}

pub(super) struct Upgrades {
    file: PathBuf,
    plan: Mutex<Plan>,
}

fn now() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}
fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "invalid_upgrade",
        "Check the machine, policy and stable release version.",
    )
}
fn unavailable() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "upgrade_unavailable",
        "No recent deployment manager report. Check the updater.",
    )
}
pub(crate) fn version(s: &str) -> Option<[u32; 3]> {
    let mut parts = s.split('.');
    let mut result = [0; 3];
    for n in &mut result {
        let part = parts.next()?;
        *n = part.parse().ok()?;
        if n.to_string() != part {
            return None;
        }
    }
    parts.next().is_none().then_some(result)
}

impl Upgrades {
    pub(super) fn open(file: PathBuf) -> Result<Self> {
        let plan = match std::fs::read(&file) {
            Ok(data) => serde_json::from_slice(&data)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Plan::default(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self {
            file,
            plan: Mutex::new(plan),
        })
    }

    fn change(
        &self,
        f: impl FnOnce(&mut Plan) -> std::result::Result<(), ApiError>,
    ) -> std::result::Result<(), ApiError> {
        let mut plan = lock(&self.plan);
        let mut next = plan.clone();
        f(&mut next)?;
        tokens::save(&self.file, &next).map_err(|_| unavailable())?;
        *plan = next;
        Ok(())
    }
}

impl Plan {
    fn ready(&self) -> bool {
        self.latest.is_some() && now() - self.checked < 600
    }
    fn target(&self, name: &str) -> Option<&str> {
        match self
            .policies
            .get(name)
            .map(String::as_str)
            .unwrap_or("auto")
        {
            "auto" => self
                .hub
                .as_deref()
                .filter(|s| version(s) > version(VERSION))
                .or(Some(VERSION)),
            "manual" => self.requested.get(name).map(String::as_str),
            pin => Some(pin),
        }
    }
    fn report(&self, state: &HubState) -> Value {
        let views = state.hub.views();
        let active = state.fleet.busy()
            || views
                .iter()
                .any(|v| v.state == MachineState::Online && busy(&v.providers));
        let hub_wait = self
            .hub
            .as_deref()
            .is_some_and(|v| version(v) > version(VERSION));
        let hub_status = if !hub_wait {
            "current"
        } else if active {
            "sign_in"
        } else {
            self.results.get("").map(String::as_str).unwrap_or("queued")
        };
        let machines: Vec<_> = views
            .iter()
            .map(|v| {
                let name = &v.name;
                let installed = v.version.as_ref().or_else(|| self.seen.get(name));
                let target = self.target(name);
                let policy = self
                    .policies
                    .get(name)
                    .map(String::as_str)
                    .unwrap_or("auto");
                let status = if v.state != MachineState::Online {
                    "offline"
                } else if target.is_none() {
                    "manual"
                } else if installed.map(String::as_str) == target {
                    "current"
                } else if installed.is_none_or(|s| version(s).is_none()) {
                    "unknown"
                } else if installed.and_then(|s| version(s)) > target.and_then(version) {
                    "ahead"
                } else if hub_wait || target.and_then(version) > version(VERSION) {
                    "waiting_hub"
                } else if busy(&v.providers) || state.fleet.busy() {
                    "sign_in"
                } else {
                    self.results
                        .get(name)
                        .map(String::as_str)
                        .unwrap_or("queued")
                };
                json!({"name":name, "installed":installed, "target":target, "policy":policy,
                "status":status, "container":self.containers.contains(name)})
            })
            .collect();
        json!({"schema_version":1,"latest":self.latest,"ready":self.ready(),"checked_at":self.checked,
               "hub":{"installed":VERSION,"target":self.hub,"status":hub_status},"machines":machines})
    }
}
pub(crate) fn busy(cards: &[ProviderCard]) -> bool {
    cards
        .iter()
        .any(|c| c.session.as_ref().is_some_and(|s| !s.status.is_terminal()))
}

pub(super) async fn status(State(state): State<HubState>) -> Json<Value> {
    Json(lock(&state.upgrades.plan).report(&state))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Apply { machine: Option<String> },
    Policy { machine: String, policy: String },
}
pub(super) async fn configure(
    State(state): State<HubState>,
    body: Bytes,
) -> std::result::Result<Json<Value>, ApiError> {
    let action = http::parse_body(&body)?;
    let known = |name: &str| state.hub.machines.iter().any(|m| m.name == name);
    state.upgrades.change(|p| {
        match action {
            Action::Apply { machine } => {
                if !p.ready() {
                    return Err(unavailable());
                }
                let latest = p.latest.clone().ok_or_else(unavailable)?;
                if version(&latest) < version(VERSION) {
                    return Err(invalid());
                }
                if let Some(name) = machine {
                    if !known(&name) || p.policies.get(&name).is_some_and(|s| version(s).is_some())
                    {
                        return Err(invalid());
                    }
                    p.requested.insert(name.clone(), latest.clone());
                    p.results.remove(&name);
                } else {
                    p.results
                        .retain(|k, _| p.policies.get(k).is_some_and(|s| s != "auto"));
                }
                p.results.remove("");
                p.hub = Some(latest);
            }
            Action::Policy { machine, policy } => {
                if !known(&machine) {
                    return Err(invalid());
                }
                if !matches!(policy.as_str(), "manual" | "auto") {
                    let pin = version(&policy).ok_or_else(invalid)?;
                    let installed = state
                        .hub
                        .views()
                        .into_iter()
                        .find(|m| m.name == machine)
                        .and_then(|m| m.version);
                    if installed
                        .as_ref()
                        .or_else(|| p.seen.get(&machine))
                        .and_then(|s| version(s))
                        .is_some_and(|v| v > pin)
                        || Some(pin) > p.latest.as_deref().and_then(version).max(version(VERSION))
                    {
                        return Err(invalid());
                    }
                }
                p.results.remove(&machine);
                p.requested.remove(&machine);
                p.policies.insert(machine, policy);
            }
        }
        Ok(())
    })?;
    Ok(status(State(state)).await)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    latest: String,
    containers: Vec<String>,
    #[serde(default)]
    results: BTreeMap<String, String>,
}

// Browser-authority only. A scoped upgrade token can request a release but cannot designate one.
pub(super) async fn reconcile(
    State(state): State<HubState>,
    body: Bytes,
) -> std::result::Result<Json<Value>, ApiError> {
    let report: Report = http::parse_body(&body)?;
    let views = state.hub.views();
    if version(&report.latest).is_none()
        || report
            .containers
            .iter()
            .any(|k| !views.iter().any(|v| &v.name == k))
        || report.results.iter().any(|(k, v)| {
            (!k.is_empty() && !report.containers.contains(k))
                || !matches!(
                    v.as_str(),
                    "installing" | "failed" | "rolled_back" | "queued"
                )
        })
    {
        return Err(invalid());
    }
    state.upgrades.change(|p| {
        p.latest = Some(report.latest);
        p.checked = now();
        p.containers = report.containers;
        p.results.extend(report.results);
        for v in &views {
            if let Some(s) = &v.version
                && version(s).is_some()
            {
                p.seen.insert(v.name.clone(), s.clone());
            }
        }
        Ok(())
    })?;
    let snapshot = lock(&state.upgrades.plan).report(&state);
    let mut tasks = tokio::task::JoinSet::new();
    for row in snapshot["machines"].as_array().into_iter().flatten() {
        if row["container"] == true
            || !matches!(
                row["status"].as_str(),
                Some("queued" | "installing" | "unmanaged" | "failed")
            )
        {
            continue;
        }
        let Some(name) = row["name"].as_str().map(str::to_owned) else {
            continue;
        };
        let target = row["target"].clone();
        let hub = state.hub.clone();
        tasks.spawn(async move {
            let result = hub
                .send(&name, |id| HubMessage::Request {
                    id,
                    method: "UPGRADE".into(),
                    path: String::new(),
                    body: target.clone(),
                })
                .await;
            let status = match result {
                Ok((202, _)) => "installing",
                Ok((409, _)) => "rolled_back",
                Ok((422, _)) => "failed",
                Ok((423, _)) | Err(_) => "queued",
                _ => "unmanaged",
            };
            (name, target, status)
        });
    }
    while let Some(Ok((name, target, result))) = tasks.join_next().await {
        state.upgrades.change(|p| {
            if p.target(&name) == target.as_str() {
                p.results.insert(name, result.to_owned());
            }
            Ok(())
        })?;
    }
    Ok(status(State(state)).await)
}

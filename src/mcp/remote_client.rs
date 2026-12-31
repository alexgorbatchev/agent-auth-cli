//! Validated HTTP clients for MCP remote, token, and fleet tools.
//!
//! Enforces the same security invariants as `agent-auth remote` and `agent-auth token`:
//! - HTTPS is required off loopback; plain HTTP is permitted only for loopback hosts.
//! - Credentials, query strings, fragments, and HTTP redirects are rejected.
//! - Secrets are read from private files and attached with `set_sensitive(true)`; never returned.

use crate::{
    dashboard::{
        api::{DashboardReport, HubReport, MachineState},
        lease::{self, Grant},
        machines,
    },
    error::{AuthError, Result},
    protocol::{ProviderAuthState, ProviderStatusReport, SCHEMA_VERSION, SessionSnapshot},
    providers::{ProviderAdapter, ProviderRegistry, codex::CodexProvider},
    sandbox::Sandbox,
    session::store,
};
use reqwest::{Client, RequestBuilder, Response, header, redirect};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

fn invalid(msg: &str) -> AuthError {
    AuthError::InvalidInput(msg.into())
}

fn invalid_token_response(_: reqwest::Error) -> AuthError {
    invalid("Invalid dashboard token response")
}

fn invalid_fleet_response(_: reqwest::Error) -> AuthError {
    invalid("Invalid hub fleet response")
}

fn invalid_dashboard_response<E>(_: E) -> AuthError {
    invalid("Invalid dashboard response")
}

fn cannot_reach(_: reqwest::Error) -> AuthError {
    AuthError::Timeout("Cannot reach dashboard".into())
}

pub fn build_endpoint(raw_url: &str) -> Result<(Client, String)> {
    build_endpoint_with_opts(raw_url, false)
}

pub fn build_endpoint_with_opts(
    raw_url: &str,
    allow_insecure_http: bool,
) -> Result<(Client, String)> {
    let url = url::Url::parse(raw_url).map_err(|_| invalid("Invalid dashboard URL"))?;
    let loopback = match url.host() {
        Some(url::Host::Ipv4(v)) => v.is_loopback(),
        Some(url::Host::Ipv6(v)) => v.is_loopback(),
        Some(url::Host::Domain("localhost")) => true,
        _ => false,
    };
    let scheme_ok =
        url.scheme() == "https" || (url.scheme() == "http" && (loopback || allow_insecure_http));
    if !scheme_ok
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.query().is_some()
    {
        return Err(invalid(
            "Use an HTTPS base URL without credentials, query or fragment. HTTP requires loopback.",
        ));
    }
    let client = Client::builder()
        .redirect(redirect::Policy::none())
        .timeout(Duration::from_secs(50))
        .build()
        .map_err(|_| invalid("Cannot initialize the dashboard client"))?;
    Ok((client, url.as_str().trim_end_matches('/').to_owned()))
}

enum AdminAuth {
    Cookie(header::HeaderValue),
    TrustedUser(header::HeaderName, header::HeaderValue),
}

/// Client authenticated with the dashboard/hub administrator access token file or trusted proxy header.
pub struct AdminClient {
    client: Client,
    base: String,
    auth: AdminAuth,
}

#[derive(Deserialize, Serialize)]
struct TokenMetadata {
    id: String,
    name: String,
    expires_at: i64,
    group: Option<String>,
    #[serde(default)]
    upgrades: bool,
}

#[derive(Deserialize, Serialize)]
struct TokenGroup {
    id: String,
    machines: Vec<String>,
}

#[derive(Deserialize, Serialize)]
struct TokenListing {
    tokens: Vec<TokenMetadata>,
    groups: Vec<TokenGroup>,
}

#[derive(Deserialize)]
struct IssuedToken {
    token: String,
    #[serde(flatten)]
    metadata: TokenMetadata,
}

impl AdminClient {
    pub fn open(url: &str, dashboard_token_file: &Path, allow_insecure_http: bool) -> Result<Self> {
        let (client, base) = build_endpoint_with_opts(url, allow_insecure_http)?;
        let key = fs::read_to_string(dashboard_token_file)?;
        let key = key.trim();
        if key.is_empty() || key.starts_with("aa_") || key.contains(';') {
            return Err(invalid(
                "Use the dashboard access token file, not a CLI token",
            ));
        }
        let mut cookie = header::HeaderValue::from_str(&format!("agent_auth_dashboard={key}"))
            .map_err(|_| invalid("Invalid dashboard token"))?;
        cookie.set_sensitive(true);
        Ok(Self {
            client,
            base,
            auth: AdminAuth::Cookie(cookie),
        })
    }

    pub fn open_trusted_user(
        url: &str,
        header_name: &str,
        header_value: &str,
        allow_insecure_http: bool,
    ) -> Result<Self> {
        let (client, base) = build_endpoint_with_opts(url, allow_insecure_http)?;
        let name = header::HeaderName::from_bytes(header_name.trim().as_bytes())
            .map_err(|_| invalid("Invalid trusted user header name"))?;
        let val = header::HeaderValue::from_str(header_value.trim())
            .map_err(|_| invalid("Invalid trusted user header value"))?;
        Ok(Self {
            client,
            base,
            auth: AdminAuth::TrustedUser(name, val),
        })
    }

    async fn send(&self, req: RequestBuilder, err_409: &str, err_404: &str) -> Result<Response> {
        let req = match &self.auth {
            AdminAuth::Cookie(cookie) => req.header(header::COOKIE, cookie),
            AdminAuth::TrustedUser(name, val) => req.header(name, val),
        };
        let res = req.send().await.map_err(cannot_reach)?;
        if res.status().is_success() {
            return Ok(res);
        }
        let status = res.status().as_u16();
        if let Ok(body) = res.json::<Value>().await
            && let Some(msg) = body
                .get("error")
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
        {
            return Err(invalid(msg));
        }
        Err(invalid(match status {
            300..=399 | 401 | 403 => "Dashboard administrator access required",
            409 => err_409,
            404 => err_404,
            503 => "Hub fleet service is unavailable",
            _ => "Dashboard rejected request",
        }))
    }

    pub async fn token_list(&self) -> Result<Value> {
        let url = format!("{}/api/tokens", self.base);
        let listing = self
            .send(
                self.client.get(url),
                "Duplicate token name or unknown token ID",
                "Unknown group or incompatible dashboard",
            )
            .await?
            .json::<TokenListing>()
            .await
            .map_err(invalid_token_response)?;
        let mut value = serde_json::to_value(listing)?;
        value["schema_version"] = json!(SCHEMA_VERSION);
        Ok(value)
    }

    pub async fn token_create(
        &self,
        name: &str,
        output: &Path,
        days: u16,
        group: Option<&str>,
        upgrades: bool,
    ) -> Result<Value> {
        if !(1..=365).contains(&days) {
            return Err(invalid("Token lifetime days must be between 1 and 365"));
        }
        if upgrades && group.is_some() {
            return Err(invalid("upgrades and group cannot both be set"));
        }
        if output.symlink_metadata().is_ok() {
            return Err(invalid("Output already exists"));
        }
        let mut file =
            tempfile::NamedTempFile::new_in(output.parent().unwrap_or_else(|| Path::new(".")))?;
        let url = format!("{}/api/tokens", self.base);
        let payload = json!({
            "name": name,
            "days": days,
            "group": group,
            "upgrades": upgrades,
        });
        let issued = self
            .send(
                self.client.post(&url).json(&payload),
                "Duplicate token name or unknown token ID",
                "Unknown group or incompatible dashboard",
            )
            .await?
            .json::<IssuedToken>()
            .await
            .map_err(invalid_token_response)?;
        store::validate_session_id(&issued.metadata.id)?;
        if !issued
            .token
            .strip_prefix("aa_")
            .is_some_and(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(invalid("Invalid dashboard token response"));
        }
        let saved = writeln!(file, "{}", issued.token)
            .and_then(|_| file.as_file().sync_all())
            .and_then(|_| file.persist_noclobber(output).map_err(|e| e.error));
        if let Err(err) = saved {
            if self.token_revoke(&issued.metadata.id).await.is_err() {
                return Err(invalid(
                    "Could not save or revoke the new token. List tokens and revoke it by ID.",
                ));
            }
            return Err(err.into());
        }
        let mut value = serde_json::to_value(issued.metadata)?;
        value["schema_version"] = json!(SCHEMA_VERSION);
        value["output"] = json!(output.display().to_string());
        Ok(value)
    }

    pub async fn token_revoke(&self, id: &str) -> Result<Value> {
        store::validate_session_id(id)?;
        let url = format!("{}/api/tokens/{id}/revoke", self.base);
        self.send(
            self.client.post(url).json(&json!({})),
            "Duplicate token name or unknown token ID",
            "Unknown token ID",
        )
        .await?;
        Ok(json!({
            "schema_version": SCHEMA_VERSION,
            "revoked": id,
        }))
    }

    pub async fn fleet_codex_start(&self, target_machines: &[String]) -> Result<Value> {
        if target_machines.is_empty() {
            return Err(invalid("Select at least one machine for fleet Codex login"));
        }
        for name in target_machines {
            machines::validate_name(name).map_err(AuthError::InvalidInput)?;
        }
        let url = format!("{}/api/fleet/codex", self.base);
        self.send(
            self.client
                .post(url)
                .json(&json!({ "machines": target_machines })),
            "The selection is empty, busy or no longer signed out",
            "Fleet Codex endpoint not available on this server",
        )
        .await?
        .json::<Value>()
        .await
        .map_err(invalid_fleet_response)
    }

    pub async fn fleet_codex_status(&self, id: &str) -> Result<Value> {
        store::validate_session_id(id)?;
        let url = format!("{}/api/fleet/{id}", self.base);
        self.send(
            self.client.get(url),
            "Fleet job conflict",
            "Fleet approval job not found",
        )
        .await?
        .json::<Value>()
        .await
        .map_err(invalid_fleet_response)
    }

    pub async fn fleet_codex_cancel(&self, id: &str) -> Result<Value> {
        store::validate_session_id(id)?;
        let url = format!("{}/api/fleet/{id}/cancel", self.base);
        self.send(
            self.client.post(url).json(&json!({})),
            "Fleet job conflict",
            "Fleet approval job not found",
        )
        .await?;
        Ok(json!({
            "schema_version": SCHEMA_VERSION,
            "id": id,
            "status": "cancelled",
        }))
    }

    pub async fn fleet_sync(
        &self,
        provider: &str,
        source: &str,
        targets: &[String],
    ) -> Result<Value> {
        store::validate_session_id(provider)?;
        machines::validate_name(source).map_err(AuthError::InvalidInput)?;
        if targets.is_empty() {
            return Err(invalid("Select at least one target machine for fleet sync"));
        }
        for target in targets {
            machines::validate_name(target).map_err(AuthError::InvalidInput)?;
        }
        let url = format!("{}/api/fleet/sync", self.base);
        self.send(
            self.client.post(url).json(&json!({
                "provider": provider,
                "source": source,
                "targets": targets,
            })),
            "Fleet sync conflict",
            "Fleet sync endpoint not available on this server",
        )
        .await?
        .json::<Value>()
        .await
        .map_err(invalid_fleet_response)
    }
}

enum CliAuth {
    Bearer(String),
    TrustedUser(header::HeaderName, header::HeaderValue),
}

/// Client authenticated with a scoped dashboard-issued CLI bearer token file or trusted proxy header.
pub struct CliTokenClient {
    client: Client,
    base: String,
    auth: CliAuth,
}

impl CliTokenClient {
    pub fn open(url: &str, token_file: &Path, allow_insecure_http: bool) -> Result<Self> {
        let (client, base) = build_endpoint_with_opts(url, allow_insecure_http)?;
        let key = fs::read_to_string(token_file)?.trim().to_owned();
        if !key.starts_with("aa_") || key.len() != 67 {
            return Err(invalid("Use a CLI token created in the dashboard"));
        }
        Ok(Self {
            client,
            base: format!("{base}/api/cli"),
            auth: CliAuth::Bearer(key),
        })
    }

    pub fn open_trusted_user(
        url: &str,
        header_name: &str,
        header_value: &str,
        allow_insecure_http: bool,
    ) -> Result<Self> {
        let (client, base) = build_endpoint_with_opts(url, allow_insecure_http)?;
        let name = header::HeaderName::from_bytes(header_name.trim().as_bytes())
            .map_err(|_| invalid("Invalid trusted user header name"))?;
        let val = header::HeaderValue::from_str(header_value.trim())
            .map_err(|_| invalid("Invalid trusted user header value"))?;
        Ok(Self {
            client,
            base: format!("{base}/api"),
            auth: CliAuth::TrustedUser(name, val),
        })
    }

    async fn request_value(&self, path: &str, body: Option<Value>) -> Result<Value> {
        let url = format!("{}{path}", self.base);
        let req = match body {
            Some(data) => self.client.post(url).json(&data),
            None => self.client.get(url),
        };
        let req = match &self.auth {
            CliAuth::Bearer(key) => req.bearer_auth(key),
            CliAuth::TrustedUser(name, val) => req.header(name, val),
        };
        let response = req.send().await.map_err(cannot_reach)?;
        if response.status().is_server_error() {
            return Err(AuthError::Timeout(
                "Dashboard or fleet login unavailable".into(),
            ));
        }
        if !response.status().is_success() {
            return Err(invalid(match response.status().as_u16() {
                401 | 403 => "CLI token expired, revoked or lacks permission",
                409 => "A session is already active. Use remote_status to continue it.",
                _ => "Dashboard rejected the request",
            }));
        }
        response.json().await.map_err(invalid_dashboard_response)
    }

    async fn request<T: DeserializeOwned>(&self, path: &str, body: Option<Value>) -> Result<T> {
        let value = self.request_value(path, body).await?;
        serde_json::from_value(value).map_err(invalid_dashboard_response)
    }

    pub async fn ssh(&self, machine: Option<&str>, body: Value) -> Result<Value> {
        if machine.is_none()
            && body["action"] == "list"
            && let Ok(report) = self.request::<HubReport>("/hub", None).await
        {
            use futures_util::{StreamExt, stream};
            let mut agents = serde_json::Map::new();
            let mut disabled = Vec::new();
            let mut errors = serde_json::Map::new();
            let mut groups = crate::ssh::Groups::new();
            let mut replies = stream::iter(report.machines)
                .map(|m| async move {
                    let prefix = machine_prefix(Some(&m.name))?;
                    let inventory = if m.state != MachineState::Online {
                        Err("Offline")
                    } else if !m.ssh_enabled {
                        Err("Disabled")
                    } else {
                        self.request::<crate::ssh::Inventory>(
                            &format!("{prefix}/ssh"),
                            Some(json!({"action":"list"})),
                        )
                        .await
                        .map_err(|_| "SSH unavailable")
                    };
                    Ok::<_, AuthError>((m.name, inventory))
                })
                .buffered(8);
            while let Some(reply) = replies.next().await {
                let (machine, inventory) = reply?;
                match inventory {
                    Ok(inv) => {
                        inv.group(&machine, &mut groups);
                        agents.insert(
                            machine,
                            json!({"available":inv.available,"socket":inv.socket}),
                        );
                    }
                    Err("Disabled") => disabled.push(machine),
                    Err(msg) => {
                        errors.insert(machine, json!(msg));
                    }
                }
            }
            return Ok(
                json!({"schema_version":SCHEMA_VERSION,"agents":agents,"disabled":disabled,"groups":groups,"errors":errors}),
            );
        }
        self.request_value(&format!("{}/ssh", machine_prefix(machine)?), Some(body))
            .await
    }

    pub async fn status(&self, provider: Option<&str>, machine: Option<&str>) -> Result<Value> {
        if let Some(name) = machine {
            machines::validate_name(name).map_err(AuthError::InvalidInput)?;
        }
        let Some(provider_id) = provider else {
            // Return full hub or dashboard report when no specific provider is requested.
            return if let Some(name) = machine {
                let hub: HubReport = self.request("/hub", None).await?;
                let view = hub
                    .machines
                    .into_iter()
                    .find(|m| m.name == name)
                    .ok_or_else(|| invalid("Unknown machine"))?;
                Ok(serde_json::to_value(view)?)
            } else {
                match self.request::<HubReport>("/hub", None).await {
                    Ok(hub) => Ok(serde_json::to_value(hub)?),
                    Err(_) => {
                        let dash: DashboardReport = self.request("/dashboard", None).await?;
                        Ok(serde_json::to_value(dash)?)
                    }
                }
            };
        };

        store::validate_session_id(provider_id)?;
        let cards = if let Some(name) = machine {
            let hub: HubReport = self.request("/hub", None).await?;
            hub.machines
                .into_iter()
                .find(|m| m.name == name && m.state == MachineState::Online)
                .ok_or_else(|| invalid("Unknown or offline machine"))?
                .providers
        } else {
            self.request::<DashboardReport>("/dashboard", None)
                .await?
                .providers
        };
        let card = cards
            .into_iter()
            .find(|c| c.descriptor.id == provider_id)
            .ok_or_else(|| invalid("Provider is not enabled on the dashboard"))?;
        if let Some(mut snap) = card
            .session
            .filter(|s| !s.status.is_terminal() || card.check.report.is_none())
        {
            rewrite_remote_prompt(&mut snap);
            Ok(serde_json::to_value(snap)?)
        } else {
            let report = card
                .check
                .report
                .ok_or_else(|| invalid("Provider has no completed status check"))?;
            Ok(serde_json::to_value(report)?)
        }
    }

    pub async fn login(
        &self,
        provider: &str,
        method: &str,
        machine: Option<&str>,
        account: Option<&str>,
    ) -> Result<SessionSnapshot> {
        store::validate_session_id(provider)?;
        let prefix = machine_prefix(machine)?;
        let mut body = json!({ "method": method });
        if let Some(account) = account {
            body["account"] = json!(account);
        }
        let mut snap: SessionSnapshot = self
            .request(&format!("{prefix}/providers/{provider}/login"), Some(body))
            .await?;
        rewrite_remote_prompt(&mut snap);
        Ok(snap)
    }

    pub async fn switch_account(
        &self,
        provider: &str,
        account: &str,
        machine: Option<&str>,
    ) -> Result<Value> {
        store::validate_session_id(provider)?;
        let prefix = machine_prefix(machine)?;
        self.request(
            &format!("{prefix}/providers/{provider}/switch"),
            Some(json!({ "account": account })),
        )
        .await
    }

    pub async fn submit(
        &self,
        session_id: &str,
        input: &str,
        machine: Option<&str>,
    ) -> Result<SessionSnapshot> {
        store::validate_session_id(session_id)?;
        let prefix = machine_prefix(machine)?;
        let mut snap: SessionSnapshot = self
            .request(
                &format!("{prefix}/sessions/{session_id}/submit"),
                Some(json!({ "input": input })),
            )
            .await?;
        rewrite_remote_prompt(&mut snap);
        Ok(snap)
    }

    pub async fn cancel(&self, session_id: &str, machine: Option<&str>) -> Result<SessionSnapshot> {
        store::validate_session_id(session_id)?;
        let prefix = machine_prefix(machine)?;
        let mut snap: SessionSnapshot = self
            .request(
                &format!("{prefix}/sessions/{session_id}/cancel"),
                Some(json!({})),
            )
            .await?;
        rewrite_remote_prompt(&mut snap);
        Ok(snap)
    }

    pub async fn receive(
        &self,
        runtime_dir: &Path,
        provider_bin: Option<&Path>,
        home_override: Option<PathBuf>,
    ) -> Result<ProviderStatusReport> {
        store::ensure_runtime_dir(runtime_dir)?;
        let ctx = ProviderRegistry::new().build_context(
            &CodexProvider,
            provider_bin,
            home_override,
            Arc::new(Sandbox::new_in(runtime_dir, "mcp-receive")?),
        )?;
        let codex_home = lease::home(&ctx).ok_or_else(|| invalid("Codex must use file storage"))?;
        let grant: Grant = self.request("/codex", Some(json!({}))).await?;
        let renew = lease::managed(&codex_home).as_ref() == Some(&grant.group);
        if !renew
            && CodexProvider
                .status(&ctx, Duration::from_secs(15))
                .await?
                .status
                != ProviderAuthState::Unauthenticated
        {
            return Err(invalid("Local login changed. Leaving it alone."));
        }
        if !lease::install(&codex_home, &grant, renew)? {
            return Err(invalid("Existing Codex login preserved"));
        }
        let result = CodexProvider.status(&ctx, Duration::from_secs(15)).await;
        if !result.as_ref().is_ok_and(lease::verified) {
            if !renew {
                lease::rollback(&codex_home, &grant.group)?;
            }
            return Err(invalid("Could not verify the local Codex login"));
        }
        result
    }

    pub async fn upgrade_status(&self) -> Result<Value> {
        self.request("/upgrades", None).await
    }

    pub async fn upgrade_apply(&self, machine: Option<&str>) -> Result<Value> {
        if let Some(name) = machine {
            machines::validate_name(name).map_err(AuthError::InvalidInput)?;
        }
        self.request(
            "/upgrades",
            Some(json!({ "action": "apply", "machine": machine })),
        )
        .await
    }

    pub async fn upgrade_policy(&self, machine: &str, policy: &str) -> Result<Value> {
        machines::validate_name(machine).map_err(AuthError::InvalidInput)?;
        self.request(
            "/upgrades",
            Some(json!({ "action": "policy", "machine": machine, "policy": policy })),
        )
        .await
    }
}

fn machine_prefix(machine: Option<&str>) -> Result<String> {
    match machine {
        Some(name) => {
            machines::validate_name(name).map_err(AuthError::InvalidInput)?;
            Ok(format!("/machines/{name}"))
        }
        None => Ok(String::new()),
    }
}

fn rewrite_remote_prompt(snap: &mut SessionSnapshot) {
    if let Some(input) = &mut snap.expected_input {
        input.prompt = if input.required {
            format!(
                "Submit the requested input with remote_submit for session {}",
                snap.session_id
            )
        } else {
            format!(
                "Complete approval and poll remote_status for provider {}",
                snap.provider
            )
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_validation_rejects_unsafe_urls() {
        for bad in [
            "http://example.com",
            "https://user:pass@example.com",
            "https://example.com/?a=1",
            "https://example.com/#token=abc",
            "file:///tmp/x",
            "not-a-url",
        ] {
            assert!(
                build_endpoint(bad).is_err(),
                "expected {bad} to be rejected"
            );
        }
        assert!(build_endpoint("http://127.0.0.1:7878/").is_ok());
        assert!(build_endpoint("http://localhost:7878").is_ok());
        assert!(build_endpoint("https://hub.example.com/").is_ok());
    }
}

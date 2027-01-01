//! MCP tool definitions and handlers for `agent-auth`.

use super::{
    McpConfig,
    protocol::{CallToolResult, ToolAnnotations, ToolDefinition},
    remote_client::{AdminClient, CliTokenClient},
};
use crate::{
    dashboard::{api::DashboardStatusReport, runtime},
    error::{AuthError, FailureReason, Result},
    protocol::{
        AuthMethodChoice, ProviderAuthState, ProviderListReport, ProviderLogoutReport,
        ProviderStatusListReport, ProviderStatusReport, ProviderUsageListReport,
        ProviderUsageReport, ProviderUsageState, SCHEMA_VERSION, SessionListReport,
        SessionSnapshot, SessionState,
    },
    providers::ProviderRegistry,
    sandbox::Sandbox,
    session::{
        client, store,
        worker::{self, StartSessionOptions},
    },
};
use serde_json::{Map, Value, json};
use std::{
    path::{Path, PathBuf},
    str::FromStr,
    sync::Arc,
    time::Duration,
};

pub fn definitions() -> Vec<ToolDefinition> {
    let ro = ToolAnnotations::read_only();
    let act = ToolAnnotations::write(false, false);
    let act_idem = ToolAnnotations::write(false, true);
    let dest = ToolAnnotations::write(true, false);

    vec![
        ToolDefinition {
            name: "remote_ssh_name",
            description: "Save a friendly label on the machine and on its hub for every matching fingerprint.",
            input_schema: schema(
                json!({"fingerprint":{"type":"string"},"name":{"type":"string"},"machine":{"type":"string"}}),
                &["fingerprint", "name"],
            ),
            annotations: act_idem.clone(),
        },
        ToolDefinition {
            name: "remote_ssh_remove",
            description: "Unload one fingerprint from the selected agent without deleting the key file.",
            input_schema: schema(
                json!({"fingerprint":{"type":"string"},"machine":{"type":"string"}}),
                &["fingerprint"],
            ),
            annotations: dest.clone(),
        },
        ToolDefinition {
            name: "remote_ssh_request",
            description: "Before requesting a ten-minute unlock in SSH keys, confirm browser trust or share the target's verified public pin from a trusted terminal. Never supply passphrases.",
            input_schema: schema(
                json!({"fingerprint":{"type":"string"},"machine":{"type":"string"}}),
                &["fingerprint"],
            ),
            annotations: act.clone(),
        },
        ToolDefinition {
            name: "remote_ssh_list",
            description: "List public SSH identities on one machine or group the whole fleet by fingerprint when machine is omitted.",
            input_schema: schema(json!({"machine":{"type":"string"}}), &[]),
            annotations: ro.clone(),
        },
        ToolDefinition {
            name: "ssh_list",
            description: "Inspect the explicitly configured local SSH agent.",
            input_schema: schema(json!({}), &[]),
            annotations: ro.clone(),
        },
        ToolDefinition {
            name: "provider_list",
            description: "List all supported authentication providers, aliases, binaries, PATH availability, default/supported methods, and usage/logout capabilities.",
            input_schema: schema(json!({}), &[]),
            annotations: ro.clone(),
        },
        ToolDefinition {
            name: "provider_status",
            description: "Check authentication status for one provider (by ID or alias) or all installed providers on PATH when omitted.",
            input_schema: schema(
                json!({
                    "provider": { "type": "string", "description": "Optional provider ID or alias (omit to check all installed providers)" },
                    "timeout_secs": { "type": "integer", "minimum": 1, "default": 15, "description": "Status check timeout in seconds" },
                    "account": { "type": "string", "description": "Optional account selector for providers that support accounts" },
                    "home": { "type": "string", "description": "Optional provider home directory override" },
                    "provider_bin": { "type": "string", "description": "Optional provider CLI executable path (requires naming provider)" }
                }),
                &[],
            ),
            annotations: ro.clone(),
        },
        ToolDefinition {
            name: "provider_usage",
            description: "Fetch normalized usage and rate-limit quotas (plan, buckets with used_fraction/remaining_fraction/reset_time, extra_usage) for one provider or all installed providers.",
            input_schema: schema(
                json!({
                    "provider": { "type": "string", "description": "Optional provider ID or alias (omit to check all installed providers)" },
                    "timeout_secs": { "type": "integer", "minimum": 1, "default": 15, "description": "Usage fetch timeout in seconds" },
                    "account": { "type": "string", "description": "Optional account selector for providers that support accounts" },
                    "home": { "type": "string", "description": "Optional provider home directory override" },
                    "provider_bin": { "type": "string", "description": "Optional provider CLI executable path (requires naming provider)" }
                }),
                &[],
            ),
            annotations: ro.clone(),
        },
        ToolDefinition {
            name: "provider_login",
            description: "Start a non-blocking sign-in or re-authentication session in a detached worker without opening any browser. Returns session_id, auth_url, optional user_code, and expected_input.",
            input_schema: schema(
                json!({
                    "provider": { "type": "string", "description": "Provider ID or alias to sign in (see provider_list)" },
                    "method": { "type": "string", "enum": ["auto", "device", "oauth", "pairing", "api_key"], "default": "auto", "description": "Auth method; auto prefers device-code when supported" },
                    "ttl_secs": { "type": "integer", "minimum": 1, "default": 900, "description": "Maximum session lifetime in seconds" },
                    "start_timeout_secs": { "type": "integer", "minimum": 1, "default": 20, "description": "Startup timeout while waiting for auth URL" },
                    "home": { "type": "string", "description": "Optional provider home directory override" },
                    "provider_bin": { "type": "string", "description": "Optional provider CLI executable path" },
                    "account": { "type": "string", "description": "Optional native account or profile selector; omit to add a new account where the CLI supports it" },
                    "console": { "type": "boolean", "default": false, "description": "Use Anthropic Console API billing (claude only)" },
                    "sso": { "type": "boolean", "default": false, "description": "Use SSO sign-in (claude only)" },
                    "email": { "type": "string", "description": "Prefill email address on login page (claude only)" }
                }),
                &["provider"],
            ),
            annotations: act.clone(),
        },
        ToolDefinition {
            name: "provider_logout",
            description: "Sign out of a provider using its native logout command.",
            input_schema: schema(
                json!({
                    "provider": { "type": "string", "description": "Provider ID or alias to sign out" },
                    "timeout_secs": { "type": "integer", "minimum": 1, "default": 15, "description": "Logout timeout in seconds" },
                    "account": { "type": "string", "description": "Optional native account or profile selector" },
                    "home": { "type": "string", "description": "Optional provider home directory override" },
                    "provider_bin": { "type": "string", "description": "Optional provider CLI executable path" }
                }),
                &["provider"],
            ),
            annotations: dest.clone(),
        },
        ToolDefinition {
            name: "provider_switch",
            description: "Select the active native account for a provider whose CLI stores an active account selection.",
            input_schema: schema(
                json!({
                    "provider": { "type": "string", "description": "Provider ID or alias" },
                    "account": { "type": "string", "description": "Account selector from provider_status" },
                    "timeout_secs": { "type": "integer", "minimum": 1, "default": 15, "description": "Switch timeout in seconds" },
                    "home": { "type": "string", "description": "Optional provider home directory override" },
                    "provider_bin": { "type": "string", "description": "Optional provider CLI executable path" }
                }),
                &["provider", "account"],
            ),
            annotations: act_idem.clone(),
        },
        ToolDefinition {
            name: "session_list",
            description: "List active local sign-in sessions and reap stale sockets from exited workers.",
            input_schema: schema(json!({}), &[]),
            annotations: ro.clone(),
        },
        ToolDefinition {
            name: "session_status",
            description: "Inspect the current snapshot of an active local sign-in session without blocking.",
            input_schema: schema(
                json!({
                    "session_id": { "type": "string", "description": "Active session identifier" }
                }),
                &["session_id"],
            ),
            annotations: ro.clone(),
        },
        ToolDefinition {
            name: "session_wait",
            description: "Wait up to timeout_secs for an active local sign-in session to complete. Returns the current snapshot if still pending when the timeout elapses.",
            input_schema: schema(
                json!({
                    "session_id": { "type": "string", "description": "Active session identifier" },
                    "timeout_secs": { "type": "integer", "minimum": 1, "maximum": 300, "default": 30, "description": "Bounded wait timeout in seconds" }
                }),
                &["session_id"],
            ),
            annotations: ro.clone(),
        },
        ToolDefinition {
            name: "session_submit",
            description: "Submit a user-supplied authorization code, callback URL, or API-key secret to an active local sign-in session and wait for completion. Secret input is sent verbatim and is never logged or persisted.",
            input_schema: schema(
                json!({
                    "session_id": { "type": "string", "description": "Active session identifier" },
                    "input": { "type": "string", "description": "Authorization code, callback URL, or API key from the user (omit to fall through to wait when not required)" },
                    "timeout_secs": { "type": "integer", "minimum": 1, "maximum": 300, "default": 30, "description": "Completion wait timeout in seconds" }
                }),
                &["session_id"],
            ),
            annotations: act.clone(),
        },
        ToolDefinition {
            name: "session_cancel",
            description: "Cancel an active local sign-in session, terminate its worker process group, and remove its socket and metadata.",
            input_schema: schema(
                json!({
                    "session_id": { "type": "string", "description": "Active session identifier" }
                }),
                &["session_id"],
            ),
            annotations: dest.clone(),
        },
        ToolDefinition {
            name: "dashboard_status",
            description: "Report whether a local dashboard is running for the runtime directory (never returns access tokens).",
            input_schema: schema(json!({}), &[]),
            annotations: ro.clone(),
        },
        ToolDefinition {
            name: "token_list",
            description: "List active CLI tokens (metadata only) and available Codex fleet groups using dashboard administrator access.",
            input_schema: schema(
                json!({
                    "url": { "type": "string", "description": "Dashboard or hub base URL (defaults to server --url / AGENT_AUTH_URL)" },
                    "dashboard_token_file": { "type": "string", "description": "Dashboard admin access token file (defaults to server --dashboard-token-file)" }
                }),
                &[],
            ),
            annotations: ro.clone(),
        },
        ToolDefinition {
            name: "token_create",
            description: "Create a scoped CLI token (remote sign-in control, fleet upgrades, or Codex receive handoff) and write its secret atomically to a new 0600 file. Never returns the secret.",
            input_schema: schema(
                json!({
                    "name": { "type": "string", "description": "Unique label for the token" },
                    "output": { "type": "string", "description": "Path for the new 0600 secret file (never overwritten)" },
                    "days": { "type": "integer", "minimum": 1, "maximum": 365, "default": 30, "description": "Token lifetime in days" },
                    "group": { "type": "string", "description": "Optional Codex group ID for receive-only access (conflicts with upgrades)" },
                    "upgrades": { "type": "boolean", "default": false, "description": "Grant fleet upgrade management permission only (hub only; conflicts with group)" },
                    "url": { "type": "string", "description": "Dashboard or hub base URL" },
                    "dashboard_token_file": { "type": "string", "description": "Dashboard admin access token file" }
                }),
                &["name", "output"],
            ),
            annotations: act.clone(),
        },
        ToolDefinition {
            name: "token_revoke",
            description: "Revoke a CLI token by ID using dashboard administrator access.",
            input_schema: schema(
                json!({
                    "id": { "type": "string", "description": "Token ID to revoke" },
                    "url": { "type": "string", "description": "Dashboard or hub base URL" },
                    "dashboard_token_file": { "type": "string", "description": "Dashboard admin access token file" }
                }),
                &["id"],
            ),
            annotations: dest.clone(),
        },
        ToolDefinition {
            name: "remote_status",
            description: "Inspect remote provider status, an active remote sign-in session, or the full dashboard/hub overview using a scoped CLI token.",
            input_schema: schema(
                json!({
                    "provider": { "type": "string", "description": "Optional provider ID (omit to return full hub/machine/dashboard overview)" },
                    "machine": { "type": "string", "description": "Enrolled machine name for hub actions" },
                    "url": { "type": "string", "description": "Dashboard or hub base URL" },
                    "token_file": { "type": "string", "description": "Path to scoped CLI token file" }
                }),
                &[],
            ),
            annotations: ro.clone(),
        },
        ToolDefinition {
            name: "remote_login",
            description: "Start a non-blocking sign-in session on a remote dashboard or enrolled hub machine using a scoped CLI token.",
            input_schema: schema(
                json!({
                    "provider": { "type": "string", "description": "Provider ID on the target machine" },
                    "method": { "type": "string", "enum": ["auto", "device", "oauth", "pairing", "api_key"], "default": "auto", "description": "Auth method on the target machine" },
                    "account": { "type": "string", "description": "Optional native account or profile selector" },
                    "machine": { "type": "string", "description": "Enrolled machine name for hub actions" },
                    "url": { "type": "string", "description": "Dashboard or hub base URL" },
                    "token_file": { "type": "string", "description": "Path to scoped CLI token file" }
                }),
                &["provider"],
            ),
            annotations: act.clone(),
        },
        ToolDefinition {
            name: "remote_switch",
            description: "Switch the active native account on a remote dashboard or enrolled hub machine.",
            input_schema: schema(
                json!({
                    "provider": { "type": "string", "description": "Provider ID on the target machine" },
                    "account": { "type": "string", "description": "Account selector from remote status" },
                    "machine": { "type": "string", "description": "Enrolled machine name for hub actions" },
                    "url": { "type": "string", "description": "Dashboard or hub base URL" },
                    "token_file": { "type": "string", "description": "Path to scoped CLI token file" }
                }),
                &["provider", "account"],
            ),
            annotations: act_idem.clone(),
        },
        ToolDefinition {
            name: "remote_submit",
            description: "Submit a user-supplied code, callback URL, or API-key secret to a remote sign-in session. Never logs or persists the input.",
            input_schema: schema(
                json!({
                    "session_id": { "type": "string", "description": "Remote session ID" },
                    "input": { "type": "string", "description": "Authorization code, callback URL, or API key" },
                    "machine": { "type": "string", "description": "Enrolled machine name for hub actions" },
                    "url": { "type": "string", "description": "Dashboard or hub base URL" },
                    "token_file": { "type": "string", "description": "Path to scoped CLI token file" }
                }),
                &["session_id", "input"],
            ),
            annotations: act.clone(),
        },
        ToolDefinition {
            name: "remote_cancel",
            description: "Cancel an active sign-in session on a remote dashboard or enrolled hub machine.",
            input_schema: schema(
                json!({
                    "session_id": { "type": "string", "description": "Remote session ID" },
                    "machine": { "type": "string", "description": "Enrolled machine name for hub actions" },
                    "url": { "type": "string", "description": "Dashboard or hub base URL" },
                    "token_file": { "type": "string", "description": "Path to scoped CLI token file" }
                }),
                &["session_id"],
            ),
            annotations: dest.clone(),
        },
        ToolDefinition {
            name: "remote_receive",
            description: "Install and verify a hub-managed Codex access grant on this machine using a group-scoped Receive Codex CLI token. Preserves independent local credentials and never returns the raw grant.",
            input_schema: schema(
                json!({
                    "url": { "type": "string", "description": "Hub base URL" },
                    "token_file": { "type": "string", "description": "Path to group-scoped Receive Codex CLI token file" },
                    "home": { "type": "string", "description": "Optional local provider home directory override" },
                    "provider_bin": { "type": "string", "description": "Optional local Codex executable path" }
                }),
                &[],
            ),
            annotations: act_idem.clone(),
        },
        ToolDefinition {
            name: "remote_upgrade_status",
            description: "Show fleet versions, policies, and rollout progress using an upgrade-only hub CLI token.",
            input_schema: schema(
                json!({
                    "url": { "type": "string", "description": "Hub base URL" },
                    "token_file": { "type": "string", "description": "Path to upgrade-only CLI token file" }
                }),
                &[],
            ),
            annotations: ro.clone(),
        },
        ToolDefinition {
            name: "remote_upgrade_apply",
            description: "Queue upgrading the hub and automatic machines, or include a manual machine, using an upgrade-only hub CLI token.",
            input_schema: schema(
                json!({
                    "machine": { "type": "string", "description": "Optional manual machine name to include" },
                    "url": { "type": "string", "description": "Hub base URL" },
                    "token_file": { "type": "string", "description": "Path to upgrade-only CLI token file" }
                }),
                &[],
            ),
            annotations: act.clone(),
        },
        ToolDefinition {
            name: "remote_upgrade_policy",
            description: "Set a machine's fleet upgrade policy (auto, manual, or MAJOR.MINOR.PATCH) using an upgrade-only hub CLI token.",
            input_schema: schema(
                json!({
                    "machine": { "type": "string", "description": "Enrolled machine name" },
                    "policy": { "type": "string", "description": "auto, manual, or MAJOR.MINOR.PATCH" },
                    "url": { "type": "string", "description": "Hub base URL" },
                    "token_file": { "type": "string", "description": "Path to upgrade-only CLI token file" }
                }),
                &["machine", "policy"],
            ),
            annotations: act_idem.clone(),
        },
        ToolDefinition {
            name: "fleet_codex_start",
            description: "Start a Codex fleet device-code approval on the hub for selected eligible signed-out machines using hub administrator access.",
            input_schema: schema(
                json!({
                    "machines": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "Enrolled machine names to sign into the shared Codex account" },
                    "url": { "type": "string", "description": "Hub base URL" },
                    "dashboard_token_file": { "type": "string", "description": "Hub admin access token file" }
                }),
                &["machines"],
            ),
            annotations: act.clone(),
        },
        ToolDefinition {
            name: "fleet_codex_status",
            description: "Poll the status, device-code challenge, and per-machine delivery results of a Codex fleet approval job.",
            input_schema: schema(
                json!({
                    "id": { "type": "string", "description": "Fleet approval job ID" },
                    "url": { "type": "string", "description": "Hub base URL" },
                    "dashboard_token_file": { "type": "string", "description": "Hub admin access token file" }
                }),
                &["id"],
            ),
            annotations: ro.clone(),
        },
        ToolDefinition {
            name: "fleet_codex_cancel",
            description: "Cancel a pending Codex fleet approval job on the hub.",
            input_schema: schema(
                json!({
                    "id": { "type": "string", "description": "Fleet approval job ID" },
                    "url": { "type": "string", "description": "Hub base URL" },
                    "dashboard_token_file": { "type": "string", "description": "Hub admin access token file" }
                }),
                &["id"],
            ),
            annotations: dest.clone(),
        },
        ToolDefinition {
            name: "fleet_sync",
            description: "Sync portable credentials (airlift, amp, android-fleet, docker, fly, npm) or lease short-lived credentials (aws, claude, gh, vercel) from a signed-in source machine to target machines on the hub.",
            input_schema: schema(
                json!({
                    "provider": { "type": "string", "description": "Provider ID to sync or lease" },
                    "source": { "type": "string", "description": "Signed-in source machine name" },
                    "targets": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "Target machine names" },
                    "url": { "type": "string", "description": "Hub base URL" },
                    "dashboard_token_file": { "type": "string", "description": "Hub admin access token file" }
                }),
                &["provider", "source", "targets"],
            ),
            annotations: act,
        },
        ToolDefinition {
            name: "read_skill_doc",
            description: "Read the embedded agent-auth skill documentation (SKILL.md or one of its references) matching this binary's exact command and MCP surface.",
            input_schema: schema(
                json!({
                    "path": { "type": "string", "enum": ["SKILL.md", "references/commands.md", "references/providers.md", "references/help.md"], "description": "Skill document path to read" }
                }),
                &["path"],
            ),
            annotations: ro,
        },
    ]
}

fn schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

pub enum DispatchOutcome {
    Result(CallToolResult),
    UnknownTool(String),
}

pub async fn dispatch(config: &McpConfig, name: &str, args: Map<String, Value>) -> DispatchOutcome {
    let outcome = match name {
        "ssh_list" => handle_ssh(config, &args, "ssh_list").await,
        "remote_ssh_list" => handle_ssh(config, &args, "remote_ssh_list").await,
        "remote_ssh_request" => handle_ssh(config, &args, "remote_ssh_request").await,
        "remote_ssh_remove" => handle_ssh(config, &args, "remote_ssh_remove").await,
        "remote_ssh_name" => handle_ssh(config, &args, "remote_ssh_name").await,
        "provider_list" => handle_provider_list(config).await,
        "provider_status" => handle_provider_status(config, &args).await,
        "provider_usage" => handle_provider_usage(config, &args).await,
        "provider_login" => handle_provider_login(config, &args).await,
        "provider_logout" => handle_provider_logout(config, &args).await,
        "provider_switch" => handle_provider_switch(config, &args).await,
        "session_list" => handle_session_list(config).await,
        "session_status" => handle_session_status(config, &args).await,
        "session_wait" => handle_session_wait(config, &args).await,
        "session_submit" => handle_session_submit(config, &args).await,
        "session_cancel" => handle_session_cancel(config, &args).await,
        "dashboard_status" => handle_dashboard_status(config).await,
        "token_list" => handle_token_list(config, &args).await,
        "token_create" => handle_token_create(config, &args).await,
        "token_revoke" => handle_token_revoke(config, &args).await,
        "remote_status" => handle_remote_status(config, &args).await,
        "remote_login" => handle_remote_login(config, &args).await,
        "remote_switch" => handle_remote_switch(config, &args).await,
        "remote_submit" => handle_remote_submit(config, &args).await,
        "remote_cancel" => handle_remote_cancel(config, &args).await,
        "remote_receive" => handle_remote_receive(config, &args).await,
        "remote_upgrade_status" => handle_remote_upgrade_status(config, &args).await,
        "remote_upgrade_apply" => handle_remote_upgrade_apply(config, &args).await,
        "remote_upgrade_policy" => handle_remote_upgrade_policy(config, &args).await,
        "fleet_codex_start" => handle_fleet_codex_start(config, &args).await,
        "fleet_codex_status" => handle_fleet_codex_status(config, &args).await,
        "fleet_codex_cancel" => handle_fleet_codex_cancel(config, &args).await,
        "fleet_sync" => handle_fleet_sync(config, &args).await,
        "read_skill_doc" => handle_read_skill_doc(&args),
        _ => return DispatchOutcome::UnknownTool(name.to_owned()),
    };

    let home = config.fold_home.as_deref();
    DispatchOutcome::Result(match outcome {
        Ok(value) => CallToolResult::success(value, home),
        Err(err) => CallToolResult::error(err.to_detail(home), home),
    })
}

fn req_str<'a>(args: &'a Map<String, Value>, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AuthError::InvalidInput(format!("missing or invalid string parameter: {key}"))
        })
}

fn opt_str<'a>(args: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(AuthError::InvalidInput(format!(
            "parameter {key} must be a string"
        ))),
    }
}

fn opt_u64(args: &Map<String, Value>, key: &str, default: u64) -> Result<u64> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v.as_u64().filter(|n| *n >= 1).ok_or_else(|| {
            AuthError::InvalidInput(format!("parameter {key} must be a positive integer"))
        }),
    }
}

fn opt_bool(args: &Map<String, Value>, key: &str, default: bool) -> Result<bool> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(AuthError::InvalidInput(format!(
            "parameter {key} must be a boolean"
        ))),
    }
}

fn req_string_list(args: &Map<String, Value>, key: &str) -> Result<Vec<String>> {
    let arr = args
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| AuthError::InvalidInput(format!("missing array parameter: {key}")))?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str().ok_or_else(|| {
            AuthError::InvalidInput(format!("every element of {key} must be a string"))
        })?;
        out.push(s.to_owned());
    }
    if out.is_empty() {
        return Err(AuthError::InvalidInput(format!(
            "parameter {key} must not be empty"
        )));
    }
    Ok(out)
}

fn resolve_home(config: &McpConfig, args: &Map<String, Value>) -> Result<Option<PathBuf>> {
    Ok(opt_str(args, "home")?
        .map(PathBuf::from)
        .or_else(|| config.provider_home.clone()))
}

fn resolve_provider_bin(
    config: &McpConfig,
    args: &Map<String, Value>,
    canonical_id: &str,
) -> Result<Option<PathBuf>> {
    Ok(opt_str(args, "provider_bin")?
        .map(PathBuf::from)
        .or_else(|| config.provider_bins.get(canonical_id).cloned()))
}

fn resolve_url<'a>(config: &'a McpConfig, args: &'a Map<String, Value>) -> Result<&'a str> {
    if let Some(u) = opt_str(args, "url")? {
        return Ok(u);
    }
    config.url.as_deref().ok_or_else(|| {
        AuthError::InvalidInput(
            "url is required (pass url or start `agent-auth mcp serve` with --url / AGENT_AUTH_URL)"
                .into(),
        )
    })
}

fn resolve_admin_client(config: &McpConfig, args: &Map<String, Value>) -> Result<AdminClient> {
    let url = resolve_url(config, args)?;
    if let Some(token_file) = opt_str(args, "dashboard_token_file")?
        .map(PathBuf::from)
        .or_else(|| config.dashboard_token_file.clone())
    {
        return AdminClient::open(url, &token_file, config.allow_insecure_http);
    }
    if let Some((header_name, header_val)) = &config.trusted_user {
        return AdminClient::open_trusted_user(
            url,
            header_name,
            header_val,
            config.allow_insecure_http,
        );
    }
    Err(AuthError::InvalidInput(
        "dashboard_token_file is required (pass dashboard_token_file or start with --dashboard-token-file / AGENT_AUTH_DASHBOARD_TOKEN_FILE or --trusted-user)".into(),
    ))
}

fn resolve_cli_client(config: &McpConfig, args: &Map<String, Value>) -> Result<CliTokenClient> {
    let url = resolve_url(config, args)?;
    if let Some(token_file) = opt_str(args, "token_file")?
        .map(PathBuf::from)
        .or_else(|| config.token_file.clone())
    {
        return CliTokenClient::open(url, &token_file, config.allow_insecure_http);
    }
    if let Some((header_name, header_val)) = &config.trusted_user {
        return CliTokenClient::open_trusted_user(
            url,
            header_name,
            header_val,
            config.allow_insecure_http,
        );
    }
    Err(AuthError::InvalidInput(
        "token_file is required (pass token_file or start with --token-file / AGENT_AUTH_TOKEN_FILE or --trusted-user)".into(),
    ))
}

fn finalize_session_snapshot(snapshot: SessionSnapshot) -> Result<Value> {
    match snapshot.status {
        SessionState::Failed => {
            Err(snapshot
                .error
                .map(AuthError::from_detail)
                .unwrap_or_else(|| AuthError::ProviderFailed {
                    provider: snapshot.provider,
                    reason: FailureReason::AuthorizationFailed,
                    message: "Authentication failed.".into(),
                }))
        }
        SessionState::Expired => Err(AuthError::SessionExpired(snapshot.session_id)),
        SessionState::Authenticated
        | SessionState::Cancelled
        | SessionState::Starting
        | SessionState::AwaitingInput
        | SessionState::Exchanging => Ok(serde_json::to_value(snapshot)?),
    }
}

async fn handle_provider_list(config: &McpConfig) -> Result<Value> {
    let registry = ProviderRegistry::new();
    let report = ProviderListReport {
        schema_version: SCHEMA_VERSION,
        providers: registry.descriptors(&config.provider_bins),
    };
    Ok(serde_json::to_value(report)?)
}

async fn handle_provider_status(config: &McpConfig, args: &Map<String, Value>) -> Result<Value> {
    let registry = ProviderRegistry::new();
    let timeout = Duration::from_secs(opt_u64(args, "timeout_secs", 15)?);
    let home_override = resolve_home(config, args)?;
    let explicit_bin_arg = opt_str(args, "provider_bin")?.map(PathBuf::from);
    store::ensure_runtime_dir(&config.runtime_dir)?;
    let sandbox = Arc::new(Sandbox::new_for_exe(
        &config.runtime_dir,
        "mcp-status",
        &config.worker_exe,
    )?);

    if let Some(provider_id) = opt_str(args, "provider")? {
        let adapter = registry.get(provider_id)?;
        let account = opt_str(args, "account")?.map(ToOwned::to_owned);
        crate::providers::require_account_support(adapter.as_ref(), account.as_deref())?;
        let bin = explicit_bin_arg.or_else(|| config.provider_bins.get(adapter.id()).cloned());
        let mut ctx =
            registry.build_context(adapter.as_ref(), bin.as_deref(), home_override, sandbox)?;
        ctx.account = account;
        let report = adapter.status(&ctx, timeout).await?;
        Ok(serde_json::to_value(report)?)
    } else {
        if explicit_bin_arg.is_some() {
            return Err(AuthError::InvalidInput(
                "provider_bin requires naming a single provider".into(),
            ));
        }
        let fold_home = config.fold_home.as_deref();
        let mut reports = Vec::new();
        for adapter in registry.all() {
            let bin = config.provider_bins.get(adapter.id()).map(PathBuf::as_path);
            let report = match registry.build_context(
                adapter.as_ref(),
                bin,
                home_override.clone(),
                Arc::clone(&sandbox),
            ) {
                Ok(ctx) => match adapter.status(&ctx, timeout).await {
                    Ok(r) => r,
                    Err(err) => ProviderStatusReport {
                        schema_version: SCHEMA_VERSION,
                        provider: adapter.id().to_owned(),
                        status: ProviderAuthState::Error,
                        account: None,
                        accounts: Vec::new(),
                        error: Some(err.to_detail(fold_home)),
                    },
                },
                Err(AuthError::ProviderNotFound { .. }) => continue,
                Err(err) => ProviderStatusReport {
                    schema_version: SCHEMA_VERSION,
                    provider: adapter.id().to_owned(),
                    status: ProviderAuthState::Error,
                    account: None,
                    accounts: Vec::new(),
                    error: Some(err.to_detail(fold_home)),
                },
            };
            reports.push(report);
        }
        let list = ProviderStatusListReport {
            schema_version: SCHEMA_VERSION,
            providers: reports,
        };
        Ok(serde_json::to_value(list)?)
    }
}

async fn handle_provider_usage(config: &McpConfig, args: &Map<String, Value>) -> Result<Value> {
    let registry = ProviderRegistry::new();
    let timeout = Duration::from_secs(opt_u64(args, "timeout_secs", 15)?);
    let home_override = resolve_home(config, args)?;
    let explicit_bin_arg = opt_str(args, "provider_bin")?.map(PathBuf::from);
    store::ensure_runtime_dir(&config.runtime_dir)?;
    let sandbox = Arc::new(Sandbox::new_for_exe(
        &config.runtime_dir,
        "mcp-usage",
        &config.worker_exe,
    )?);

    if let Some(provider_id) = opt_str(args, "provider")? {
        let adapter = registry.get(provider_id)?;
        if !adapter.supports_usage() {
            return Err(adapter.unsupported("usage"));
        }
        let account = opt_str(args, "account")?.map(ToOwned::to_owned);
        crate::providers::require_account_support(adapter.as_ref(), account.as_deref())?;
        let bin = explicit_bin_arg.or_else(|| config.provider_bins.get(adapter.id()).cloned());
        let mut ctx =
            registry.build_context(adapter.as_ref(), bin.as_deref(), home_override, sandbox)?;
        ctx.account = account;
        let report = adapter.usage(&ctx, timeout).await?;
        Ok(serde_json::to_value(report)?)
    } else {
        if explicit_bin_arg.is_some() {
            return Err(AuthError::InvalidInput(
                "provider_bin requires naming a single provider".into(),
            ));
        }
        let mut set = tokio::task::JoinSet::new();
        let fold_home = config.fold_home.clone();
        for (idx, adapter) in registry.all().iter().cloned().enumerate() {
            let bin = config.provider_bins.get(adapter.id()).map(PathBuf::as_path);
            let ctx_res = registry.build_context(
                adapter.as_ref(),
                bin,
                home_override.clone(),
                Arc::clone(&sandbox),
            );
            if matches!(ctx_res, Err(AuthError::ProviderNotFound { .. })) {
                continue;
            }
            let fold_home = fold_home.clone();
            set.spawn(async move {
                let report = match ctx_res {
                    Ok(ctx) => adapter.usage(&ctx, timeout).await,
                    Err(err) => Err(err),
                }
                .unwrap_or_else(|err| ProviderUsageReport {
                    schema_version: SCHEMA_VERSION,
                    provider: adapter.id().to_owned(),
                    status: if matches!(err, AuthError::UnsupportedOperation { .. }) {
                        ProviderUsageState::Unavailable
                    } else {
                        ProviderUsageState::Error
                    },
                    plan: None,
                    buckets: Vec::new(),
                    extra_usage: None,
                    error: Some(err.to_detail(fold_home.as_deref())),
                });
                (idx, report)
            });
        }
        let mut indexed = Vec::new();
        while let Some(res) = set.join_next().await {
            if let Ok(pair) = res {
                indexed.push(pair);
            }
        }
        indexed.sort_by_key(|(idx, _)| *idx);
        let list = ProviderUsageListReport {
            schema_version: SCHEMA_VERSION,
            providers: indexed.into_iter().map(|(_, r)| r).collect(),
        };
        Ok(serde_json::to_value(list)?)
    }
}

async fn handle_provider_login(config: &McpConfig, args: &Map<String, Value>) -> Result<Value> {
    let registry = ProviderRegistry::new();
    let provider_id = req_str(args, "provider")?;
    let adapter = registry.get(provider_id)?;
    let method_str = opt_str(args, "method")?.unwrap_or("auto");
    let choice = AuthMethodChoice::from_str(method_str).map_err(AuthError::InvalidInput)?;
    let method = adapter.resolve_method(choice)?;
    let account = opt_str(args, "account")?.map(ToOwned::to_owned);
    crate::providers::require_account_support(adapter.as_ref(), account.as_deref())?;
    let opts = StartSessionOptions {
        worker_exe: config.worker_exe.clone(),
        runtime_dir: config.runtime_dir.clone(),
        provider: adapter.id().to_owned(),
        method,
        ttl_secs: opt_u64(args, "ttl_secs", 900)?,
        start_timeout_secs: opt_u64(args, "start_timeout_secs", 20)?,
        provider_bin: resolve_provider_bin(config, args, adapter.id())?,
        home: resolve_home(config, args)?,
        claude_console: opt_bool(args, "console", false)?,
        claude_sso: opt_bool(args, "sso", false)?,
        claude_email: opt_str(args, "email")?.map(ToOwned::to_owned),
        account,
    };
    let snapshot = worker::start_detached_session(&opts).await?;
    Ok(serde_json::to_value(snapshot)?)
}

async fn handle_provider_logout(config: &McpConfig, args: &Map<String, Value>) -> Result<Value> {
    let registry = ProviderRegistry::new();
    let provider_id = req_str(args, "provider")?;
    let adapter = registry.get(provider_id)?;
    if !adapter.supports_logout() {
        return Err(adapter.unsupported("logout"));
    }
    let account = opt_str(args, "account")?.map(ToOwned::to_owned);
    crate::providers::require_account_support(adapter.as_ref(), account.as_deref())?;
    let timeout = Duration::from_secs(opt_u64(args, "timeout_secs", 15)?);
    let home_override = resolve_home(config, args)?;
    let bin = resolve_provider_bin(config, args, adapter.id())?;
    store::ensure_runtime_dir(&config.runtime_dir)?;
    let sandbox = Arc::new(Sandbox::new_for_exe(
        &config.runtime_dir,
        "mcp-logout",
        &config.worker_exe,
    )?);
    let mut ctx =
        registry.build_context(adapter.as_ref(), bin.as_deref(), home_override, sandbox)?;
    ctx.account = account;
    adapter.logout(&ctx, timeout).await?;
    let report = ProviderLogoutReport {
        schema_version: SCHEMA_VERSION,
        provider: adapter.id().to_owned(),
        status: "logged_out".into(),
    };
    Ok(serde_json::to_value(report)?)
}

async fn handle_provider_switch(config: &McpConfig, args: &Map<String, Value>) -> Result<Value> {
    let registry = ProviderRegistry::new();
    let provider_id = req_str(args, "provider")?;
    let adapter = registry.get(provider_id)?;
    if !adapter.supports_account_switch() {
        return Err(adapter.unsupported("switch"));
    }
    let account = req_str(args, "account")?;
    let timeout = Duration::from_secs(opt_u64(args, "timeout_secs", 15)?);
    let home_override = resolve_home(config, args)?;
    let bin = resolve_provider_bin(config, args, adapter.id())?;
    store::ensure_runtime_dir(&config.runtime_dir)?;
    let sandbox = Arc::new(Sandbox::new_for_exe(
        &config.runtime_dir,
        "mcp-switch",
        &config.worker_exe,
    )?);
    let ctx = registry.build_context(adapter.as_ref(), bin.as_deref(), home_override, sandbox)?;
    let _github = if adapter.id() == "gh" {
        Some(store::lock_github_operation(&config.runtime_dir, timeout).await?)
    } else {
        None
    };
    adapter.switch_account(&ctx, account, timeout).await?;
    let report = adapter.status(&ctx, timeout).await?;
    Ok(serde_json::to_value(report)?)
}

async fn handle_session_list(config: &McpConfig) -> Result<Value> {
    let sessions = store::list_active_sessions(&config.runtime_dir).await?;
    let report = SessionListReport {
        schema_version: SCHEMA_VERSION,
        sessions,
    };
    Ok(serde_json::to_value(report)?)
}

async fn handle_session_status(config: &McpConfig, args: &Map<String, Value>) -> Result<Value> {
    let session_id = req_str(args, "session_id")?;
    let snapshot = client::query_status(&config.runtime_dir, session_id).await?;
    Ok(serde_json::to_value(snapshot)?)
}

async fn handle_session_wait(config: &McpConfig, args: &Map<String, Value>) -> Result<Value> {
    let session_id = req_str(args, "session_id")?;
    let timeout_secs = opt_u64(args, "timeout_secs", 30)?.min(300);
    let snapshot = client::wait_session(&config.runtime_dir, session_id, timeout_secs).await?;
    finalize_session_snapshot(snapshot)
}

async fn handle_session_submit(config: &McpConfig, args: &Map<String, Value>) -> Result<Value> {
    let session_id = req_str(args, "session_id")?;
    let input = opt_str(args, "input")?.map(ToOwned::to_owned);
    let timeout_secs = opt_u64(args, "timeout_secs", 30)?.min(300);
    let snapshot =
        client::submit_input(&config.runtime_dir, session_id, input, timeout_secs).await?;
    finalize_session_snapshot(snapshot)
}

async fn handle_session_cancel(config: &McpConfig, args: &Map<String, Value>) -> Result<Value> {
    let session_id = req_str(args, "session_id")?;
    let snapshot = client::cancel_session(&config.runtime_dir, session_id).await?;
    finalize_session_snapshot(snapshot)
}

async fn handle_dashboard_status(config: &McpConfig) -> Result<Value> {
    let report = match runtime::read_live_state(&config.runtime_dir) {
        Some(state) => DashboardStatusReport::running(&state),
        None => DashboardStatusReport::stopped(),
    };
    Ok(serde_json::to_value(report)?)
}

async fn handle_token_list(config: &McpConfig, args: &Map<String, Value>) -> Result<Value> {
    let admin = resolve_admin_client(config, args)?;
    admin.token_list().await
}

async fn handle_token_create(config: &McpConfig, args: &Map<String, Value>) -> Result<Value> {
    let admin = resolve_admin_client(config, args)?;
    let name = req_str(args, "name")?;
    let output = Path::new(req_str(args, "output")?);
    let days_u64 = opt_u64(args, "days", 30)?;
    let days = u16::try_from(days_u64)
        .map_err(|_| AuthError::InvalidInput("days must be between 1 and 365".into()))?;
    let group = opt_str(args, "group")?;
    let upgrades = opt_bool(args, "upgrades", false)?;
    admin
        .token_create(name, output, days, group, upgrades)
        .await
}

async fn handle_token_revoke(config: &McpConfig, args: &Map<String, Value>) -> Result<Value> {
    let admin = resolve_admin_client(config, args)?;
    let id = req_str(args, "id")?;
    admin.token_revoke(id).await
}

async fn handle_remote_status(config: &McpConfig, args: &Map<String, Value>) -> Result<Value> {
    let cli = resolve_cli_client(config, args)?;
    let provider = opt_str(args, "provider")?;
    let machine = opt_str(args, "machine")?;
    cli.status(provider, machine).await
}

async fn handle_remote_login(config: &McpConfig, args: &Map<String, Value>) -> Result<Value> {
    let cli = resolve_cli_client(config, args)?;
    let provider = req_str(args, "provider")?;
    let method = opt_str(args, "method")?.unwrap_or("auto");
    let account = opt_str(args, "account")?;
    let machine = opt_str(args, "machine")?;
    let snap = cli.login(provider, method, machine, account).await?;
    Ok(serde_json::to_value(snap)?)
}

async fn handle_remote_switch(config: &McpConfig, args: &Map<String, Value>) -> Result<Value> {
    let cli = resolve_cli_client(config, args)?;
    let provider = req_str(args, "provider")?;
    let account = req_str(args, "account")?;
    let machine = opt_str(args, "machine")?;
    cli.switch_account(provider, account, machine).await
}

async fn handle_remote_submit(config: &McpConfig, args: &Map<String, Value>) -> Result<Value> {
    let cli = resolve_cli_client(config, args)?;
    let session_id = req_str(args, "session_id")?;
    let input = req_str(args, "input")?;
    let machine = opt_str(args, "machine")?;
    let snap = cli.submit(session_id, input, machine).await?;
    Ok(serde_json::to_value(snap)?)
}

async fn handle_remote_cancel(config: &McpConfig, args: &Map<String, Value>) -> Result<Value> {
    let cli = resolve_cli_client(config, args)?;
    let session_id = req_str(args, "session_id")?;
    let machine = opt_str(args, "machine")?;
    let snap = cli.cancel(session_id, machine).await?;
    finalize_session_snapshot(snap)
}

async fn handle_remote_receive(config: &McpConfig, args: &Map<String, Value>) -> Result<Value> {
    let cli = resolve_cli_client(config, args)?;
    let home = resolve_home(config, args)?;
    let bin = resolve_provider_bin(config, args, "codex")?;
    let report = cli
        .receive(&config.runtime_dir, bin.as_deref(), home)
        .await?;
    Ok(serde_json::to_value(report)?)
}

async fn handle_remote_upgrade_status(
    config: &McpConfig,
    args: &Map<String, Value>,
) -> Result<Value> {
    let cli = resolve_cli_client(config, args)?;
    cli.upgrade_status().await
}

async fn handle_remote_upgrade_apply(
    config: &McpConfig,
    args: &Map<String, Value>,
) -> Result<Value> {
    let cli = resolve_cli_client(config, args)?;
    let machine = opt_str(args, "machine")?;
    cli.upgrade_apply(machine).await
}

async fn handle_remote_upgrade_policy(
    config: &McpConfig,
    args: &Map<String, Value>,
) -> Result<Value> {
    let cli = resolve_cli_client(config, args)?;
    let machine = req_str(args, "machine")?;
    let policy = req_str(args, "policy")?;
    cli.upgrade_policy(machine, policy).await
}

async fn handle_fleet_codex_start(config: &McpConfig, args: &Map<String, Value>) -> Result<Value> {
    let admin = resolve_admin_client(config, args)?;
    let machines = req_string_list(args, "machines")?;
    admin.fleet_codex_start(&machines).await
}

async fn handle_fleet_codex_status(config: &McpConfig, args: &Map<String, Value>) -> Result<Value> {
    let admin = resolve_admin_client(config, args)?;
    let id = req_str(args, "id")?;
    admin.fleet_codex_status(id).await
}

async fn handle_fleet_codex_cancel(config: &McpConfig, args: &Map<String, Value>) -> Result<Value> {
    let admin = resolve_admin_client(config, args)?;
    let id = req_str(args, "id")?;
    admin.fleet_codex_cancel(id).await
}

async fn handle_fleet_sync(config: &McpConfig, args: &Map<String, Value>) -> Result<Value> {
    let admin = resolve_admin_client(config, args)?;
    let provider = req_str(args, "provider")?;
    let source = req_str(args, "source")?;
    let targets = req_string_list(args, "targets")?;
    admin.fleet_sync(provider, source, &targets).await
}

fn handle_read_skill_doc(args: &Map<String, Value>) -> Result<Value> {
    let path = req_str(args, "path")?;
    let content = match path {
        "SKILL.md" => include_str!("../../skills/agent-auth/SKILL.md"),
        "references/commands.md" => include_str!("../../skills/agent-auth/references/commands.md"),
        "references/providers.md" => {
            include_str!("../../skills/agent-auth/references/providers.md")
        }
        "references/help.md" => include_str!("../../skills/agent-auth/references/help.md"),
        _ => {
            return Err(AuthError::InvalidInput(format!(
                "unknown skill doc: {path}"
            )));
        }
    };
    Ok(json!({
        "schema_version": SCHEMA_VERSION,
        "path": path,
        "content": content,
    }))
}

async fn handle_ssh(config: &McpConfig, args: &Map<String, Value>, tool: &str) -> Result<Value> {
    let allowed = definitions()
        .into_iter()
        .find(|d| d.name == tool)
        .unwrap()
        .input_schema;
    if args.keys().any(|k| allowed["properties"].get(k).is_none()) {
        return Err(crate::ssh::invalid("Unexpected SSH argument"));
    }
    if tool == "ssh_list" {
        return crate::ssh::dispatch(crate::ssh::Action::List {}, None).await;
    }
    let machine = opt_str(args, "machine")?;
    let mut body = json!({"action":tool.trim_start_matches("remote_ssh_")});
    if tool != "remote_ssh_list" {
        body["fingerprint"] = json!(req_str(args, "fingerprint")?);
    }
    if tool == "remote_ssh_name" {
        body["name"] = json!(req_str(args, "name")?);
    }
    resolve_cli_client(config, &Map::new())?
        .ssh(machine, body)
        .await
}

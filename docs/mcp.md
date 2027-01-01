---
created_on: 2026-12-20 18:50
last_modified: 2026-12-31 17:04
status: current
---

# MCP Server

`agent-auth mcp serve` exposes `agent-auth` over the Model Context Protocol (MCP, JSON-RPC 2.0) so AI agents, local MCP clients, and remote MCP gateways such as Executor can inspect SSH identities, request human unlocks, check provider sign-in status and normalized usage quotas, drive non-blocking sign-in and re-authentication flows, manage CLI tokens and active sessions, and coordinate fleet approvals and remote Codex handoffs without shelling out to ad-hoc CLI commands.

## Transports

### 1. Stdio (default)

Run `agent-auth mcp serve` without `--listen` for local MCP clients (Claude Code, Codex, Cursor, Antigravity, T3 Code):

```sh
agent-auth mcp serve
```

- Speaks newline-delimited JSON-RPC 2.0 on `stdin`/`stdout`.
- Diagnostics go to `stderr` only; `stdout` carries JSON-RPC frames exclusively.
- Negotiates MCP protocol versions `2025-06-18`, `2025-03-26`, and `2024-11-05`.
- Supports `initialize`, `notifications/initialized`, `ping`, `tools/list`, and `tools/call`.

### 2. Streamable HTTP (`--listen`)

Pass `--listen <addr:port>` for remote MCP clients, Docker sidecars, and Executor (`apps/mcp` `mcpRouter`):

```sh
agent-auth mcp serve \
  --listen 127.0.0.1:7882 \
  --mcp-token-file ~/.config/agent-auth/mcp-token \
  --url https://hub.example.com \
  --token-file ~/.config/agent-auth/cli-token \
  --dashboard-token-file ~/.config/agent-auth/dashboard-token
```

- Serves `POST /mcp` (single JSON-RPC request or batch; notifications return `202 Accepted`), `DELETE /mcp` (`204 No Content`), and `GET /health` (`200 ok\n`).
- Enforces `Authorization: Bearer <token>` with constant-time comparison when `--auth token` (default).
- Refuses `--auth none` on any non-loopback `--listen` address (exits `2`).
- Rejects request bodies larger than 1 MiB and never logs request payloads.
- Stops cleanly on `SIGINT` or `SIGTERM`.

## CLI Flags and Environment Variables

Global flag `--runtime-dir <dir>` (`AGENT_AUTH_RUNTIME_DIR`) applies to all local session and dashboard status tools.

| Flag | Environment Variable | Default | Description |
| :--- | :--- | :--- | :--- |
| `--listen <addr:port>` | | unset (stdio) | Serve Streamable HTTP MCP on `POST /mcp` and `GET /health` instead of stdio |
| `--auth <mode>` | | `token` | Access control for `--listen` (`token` or `none`; `none` requires loopback) |
| `--mcp-token-file <path>` | `AGENT_AUTH_MCP_TOKEN_FILE` (or `AGENT_AUTH_MCP_TOKEN`) | fresh random token per start | Bearer token file for `--listen`, created (`0600`) when missing; falls back to `AGENT_AUTH_MCP_TOKEN` when unset |
| `--url <url>` | `AGENT_AUTH_URL` | unset | Default dashboard or hub base URL for `token_*`, `remote_*`, and `fleet_*` tools |
| `--token-file <path>` | `AGENT_AUTH_TOKEN_FILE` | unset | Default scoped CLI bearer token file for `remote_*` tools |
| `--dashboard-token-file <path>` | `AGENT_AUTH_DASHBOARD_TOKEN_FILE` | unset | Default dashboard/hub administrator token file for `token_*` and `fleet_*` tools |
| `--trusted-user <header=value>` | `AGENT_AUTH_TRUSTED_USER` | unset | Trusted proxy user header (`HEADER=VALUE`) for `--auth none --trusted-user-header` hubs on a private network |
| `--allow-insecure-http` | | `false` | Allow plain `http://` `--url` for private internal networks (such as Docker Compose sidecars) |
| `--home <dir>` | | native home | Default provider home directory override for local provider tools |
| `--provider-bin <name=path>` | | lookup on `PATH` | Default provider CLI executable override (repeatable) |

Tools that declare `url`, `token_file`, `dashboard_token_file`, `home` or `provider_bin` accept per-call overrides of the server defaults. SSH tools always use the server configuration.

## Response and Error Contract

Every `tools/call` response populates both:

- `content`: a single `text` block containing formatted JSON.
- `structuredContent`: the parsed JSON object (`schema_version: 1`).

All paths and diagnostic strings in tool responses and errors have the user's home directory folded to `~`.

Operational, provider, authentication, and validation failures return a normal JSON-RPC result with `isError: true` and a structured `ErrorEnvelope`:

```json
{
  "schema_version": 1,
  "error": {
    "code": "provider_failed",
    "reason": "unreachable",
    "message": "codex failed: ...",
    "retryable": true,
    "hint": "..."
  }
}
```

Unknown JSON-RPC methods (`-32601`), malformed JSON (`-32700`), invalid request envelopes (`-32600`), and unknown tool names (`-32602`) return standard JSON-RPC error objects.

## Tool Catalog

### Local Providers

| Tool | Kind | Required Params | Optional Params | Behavior |
| :--- | :--- | :--- | :--- | :--- |
| `provider_list` | read-only | — | — | Lists all supported providers, aliases, binaries, PATH availability, methods, `supports_usage`, `supports_logout`, `supports_accounts`, and `supports_account_switch`. |
| `provider_status` | read-only | — | `provider`, `timeout_secs` (15), `account`, `home`, `provider_bin` | Checks sign-in status for one provider or all installed providers when `provider` is omitted. Multi-account providers include `accounts[]` (`id`, `account`, `active`); `account` selects the top-level account. |
| `provider_usage` | read-only | — | `provider`, `timeout_secs` (15), `account`, `home`, `provider_bin` | Fetches normalized quota buckets (`used_fraction`, `remaining_fraction`, `reset_time`, `plan`, `extra_usage`) for one or all installed providers. |
| `provider_login` | write | `provider` | `method` (`auto`\|`device`\|`oauth`\|`pairing`\|`api_key`), `ttl_secs` (900), `start_timeout_secs` (20), `account`, `home`, `provider_bin`, `console`, `sso`, `email` | Starts a detached non-blocking sign-in worker without opening a browser; returns `SessionSnapshot` (`session_id`, `auth_url`, optional `user_code`, `expected_input`, `target_account`, `expires_at`). |
| `provider_logout` | destructive | `provider` | `timeout_secs` (15), `account`, `home`, `provider_bin` | Signs out using the provider's native logout command, optionally targeting one profile. |
| `provider_switch` | write (idempotent) | `provider`, `account` | `timeout_secs` (15), `home`, `provider_bin` | Changes the stored active account on a provider that supports native switching and returns its refreshed status. |

`account` is an opaque selector from a listed account in `provider_status`. Invalid selectors return `invalid_input`. `provider_login` with an `account` re-authenticates that stored account where the CLI supports targeting (for `twg`, a new safe profile name creates a profile). Omitting `account` adds or refreshes through the native flow.

For `issue-tracker` (alias `issue-tracker-cli`), discovery requires both Issue Tracker and GitHub CLI. A `provider_bin` override selects the `gh` executable. `provider_status` checks the selected GitHub.com login for the `project` scope without reading issues. A stored login missing that scope reports `unauthenticated` with reason `access_denied`. An environment token missing that scope reports `credential_conflict`.

`provider_login` requests the scope through GitHub device approval. It can update the active stored credential and refuses to switch a different active login or replace a controlling environment token. Relay the URL and code and call `session_wait` to verify the grant. The [account selection rules](../README.md#issue-tracker-cli) apply on the target machine. Usage, logout and fleet sync are unsupported for this provider.

For providers with `supports_accounts` (`gh`, `gcloud`, `amp`, `twg`, `aws`, `airlift`), `provider_status` returns every stored native account and marks the active or selected one. With only `TWG_SITE` set, TWG marks a stored profile active if exactly one matches the site and verified identity. With neither selector set, it marks the saved default. `provider_switch` is available only where `supports_account_switch` is true (`gh`, `gcloud`, `amp`). `twg`, `aws`, and `airlift` profiles are selected by their native environment variables for the duration of one operation. When AWS or Airlift uses environment credentials, its saved profiles are listed without an active profile. A provider with more than one account is refused by fleet credential sync. GitHub dashboard reports retain the stored account list when verification of the active account fails. Switching away from a leased GitHub account preserves its lease, and renewal verifies the incoming token belongs to the original host and account before installing it. Renewal rechecks ownership before installing the verified token and retries a failed restoration of the selected account unless an explicit switch supersedes it. In the dashboard, changing the active GitHub account rechecks Issue Tracker when it follows that selection. GitHub switches share the runtime lock with GitHub and Issue Tracker sign-ins.

### Local Sessions and Dashboard

| Tool | Kind | Required Params | Optional Params | Behavior |
| :--- | :--- | :--- | :--- | :--- |
| `session_list` | read-only | — | — | Lists active local sign-in sessions and reaps stale sockets. |
| `session_status` | read-only | `session_id` | — | Non-blocking poll of an active session's current `SessionSnapshot`. |
| `session_wait` | read-only | `session_id` | `timeout_secs` (30, max 300) | Bounded wait for completion; returns the current `SessionSnapshot` cleanly if still pending when the timeout elapses, or `isError: true` on `failed`/`expired`. |
| `session_submit` | write | `session_id` | `input`, `timeout_secs` (30, max 300) | Submits an authorization code, callback URL or API-key secret to the session worker and waits for completion. Secret input is forwarded verbatim and never logged or persisted. |
| `session_cancel` | destructive | `session_id` | — | Cancels an active session and waits for provider cleanup before removing its socket and metadata. Reports cleanup failure as `isError: true`. |
| `dashboard_status` | read-only | — | — | Reports whether a local dashboard is running for the runtime directory (never returns access tokens). |

### CLI Token Administration

Requires dashboard or hub administrator access (`url` + `dashboard_token_file`). Delegated CLI tokens cannot administer other tokens.

| Tool | Kind | Required Params | Optional Params | Behavior |
| :--- | :--- | :--- | :--- | :--- |
| `token_list` | read-only | — | `url`, `dashboard_token_file` | Lists active CLI token metadata (never secrets) and available Codex fleet groups. |
| `token_create` | write | `name`, `output` | `days` (30, 1–365), `group`, `upgrades` (`false`), `url`, `dashboard_token_file` | Issues a scoped CLI token and writes it atomically to a new `0600` file (`output`, never overwritten); returns metadata only, never the secret. |
| `token_revoke` | destructive | `id` | `url`, `dashboard_token_file` | Revokes a CLI token by ID. |

### Remote Control, Codex Handoff, and Fleet Upgrades

Requires a scoped CLI bearer token (`url` + `token_file`).

| Tool | Kind | Required Params | Optional Params | Behavior |
| :--- | :--- | :--- | :--- | :--- |
| `remote_status` | read-only | — | `provider`, `machine`, `url`, `token_file` | Returns the active remote session or latest status report for `provider`, a single hub `machine` view, or the full hub/dashboard overview when `provider` is omitted. |
| `remote_login` | write | `provider` | `method` (`auto`\|`device`\|`oauth`\|`pairing`\|`api_key`), `account`, `machine`, `url`, `token_file` | Starts a non-blocking sign-in on a remote dashboard or enrolled hub machine using the requested method, optionally targeting a native account selector. |
| `remote_switch` | write (idempotent) | `provider`, `account` | `machine`, `url`, `token_file` | Changes the stored active account on a remote machine and returns the refreshed status report. |
| `remote_submit` | write | `session_id`, `input` | `machine`, `url`, `token_file` | Submits a code, callback URL or API-key secret to a remote sign-in session. Secret input is forwarded verbatim and never logged or persisted. |
| `remote_cancel` | destructive | `session_id` | `machine`, `url`, `token_file` | Cancels a remote sign-in session. Reports cleanup failure as `isError: true`. |
| `remote_receive` | write (idempotent) | — | `url`, `token_file`, `home`, `provider_bin` | Installs and verifies a hub-managed Codex grant locally using a group-scoped Receive Codex token; preserves independent local logins and never returns the raw grant. |
| `remote_upgrade_status` | read-only | — | `url`, `token_file` | Shows fleet versions, policies, and rollout progress (requires an upgrade-only hub token). |
| `remote_upgrade_apply` | write | — | `machine`, `url`, `token_file` | Queues upgrading the hub and automatic machines, or includes a manual `machine`. |
| `remote_upgrade_policy` | write (idempotent) | `machine`, `policy` | `url`, `token_file` | Sets a machine's upgrade policy (`auto`, `manual`, or `MAJOR.MINOR.PATCH`). |

### SSH identities

| Tool | Access | Required | Optional | Result |
| --- | --- | --- | --- | --- |
| `ssh_list` | read-only | — | — | Public inventory of the MCP process's configured agent |
| `remote_ssh_list` | read-only | — | `machine` | Public inventory for one machine or grouped inventory for the hub |
| `remote_ssh_request` | mutation | `fingerprint` | `machine` | Marks the key **Unlock requested** for ten minutes |
| `remote_ssh_name` | mutation | `fingerprint`, `name` | `machine` | Saves a name on that machine and for the fingerprint on its hub |
| `remote_ssh_remove` | destructive | `fingerprint` | `machine` | Unloads that identity and verifies removal |

Call `remote_ssh_list` with no arguments on a hub to get `schema_version`, `agents` (socket and availability by machine), `disabled`, `groups` and `errors`. Each group is keyed by the full SHA256 fingerprint and contains rows with `machine`, `status` and `key`. Offline machines appear under `errors`. Pass `machine` to inspect a single agent.

All arguments are strings. For changes, supply the complete fingerprint and an enrolled machine name on the hub. Omit `machine` for a standalone dashboard. SSH tools use the server's configured URL and authentication. They reject extra fields, including passphrases, alternate endpoints, paths and sockets. Both transports expose the same tools. Executor exposes the four remote tools and omits the container-local query.

Set `AGENT_AUTH_SSH_SOCKET` to a trusted absolute local socket on each participating dashboard or local MCP process. Single-agent inventory returns `available`, `socket` and `keys` with fingerprint, algorithm, filename, name, loaded and requested flags. If unavailable, loaded state is unknown. An unlock request returns `status: awaiting_user`, `expires_in: 600` and the fingerprint. Before requesting an unlock, confirm browser trust or give the user the verified public pin from `agent-auth ssh identity` on the target. Ask the user to open or refresh **SSH keys** and unlock there. Check `remote_ssh_list` with the same machine for `loaded: true`. The equivalent CLI action is `agent-auth remote ssh request <key> --machine <machine>`. The request is in memory and expires on restart. Name and remove return `status: ok` and the fingerprint. Invalid inputs, missing configuration and rejected operations use the normal tool error contract. No SSH tool accepts an unlock secret or returns private key data.

### Fleet Approvals and Credential Sync / Leasing

Requires hub administrator access (`url` + `dashboard_token_file`).

| Tool | Kind | Required Params | Optional Params | Behavior |
| :--- | :--- | :--- | :--- | :--- |
| `fleet_codex_start` | write | `machines` | `url`, `dashboard_token_file` | Starts a Codex fleet device-code approval on the hub for eligible signed-out machines. |
| `fleet_codex_status` | read-only | `id` | `url`, `dashboard_token_file` | Polls a Codex fleet approval job's status, challenge, and per-machine delivery results. |
| `fleet_codex_cancel` | destructive | `id` | `url`, `dashboard_token_file` | Cancels a pending Codex fleet approval job. |
| `fleet_sync` | write | `provider`, `source`, `targets` | `url`, `dashboard_token_file` | Syncs portable credentials (`airlift`, `amp`, `android-fleet`, `docker`, `fly`, `npm`) or leases credentials that their source renews (`aws`, `claude`, `gh`, `vercel`) from `source` to `targets` in memory over the hub WebSocket. Providers with account lists require a single verified active source account. GitHub delivery verifies that the exported login and host match the source report. The hub and target must both support GitHub lease confirmation to start a new lease. Each target can hold one GitHub fleet lease and may return `recovery_command` for the verified leased host and login. Unconfirmed GitHub delivery sets `confirmation_pending: true` in the target result. The hub verifies the lease when both machines are online. AWS renewal requires the same verified principal. Recreate AWS groups that predate principal verification. New AWS leases require a target using the default AWS profile and standard credentials file, without environment credentials. AWS and Airlift targets verify the delivered credential or profile before committing the native change. Amp sync requires a file-backed API key whose fingerprint matches the native account ID and the same server on both machines. OAuth sign-ins stay local. |

### Embedded Skill Documentation

| Tool | Kind | Required Params | Optional Params | Behavior |
| :--- | :--- | :--- | :--- | :--- |
| `read_skill_doc` | read-only | `path` | — | Reads `SKILL.md` or one of `references/commands.md`, `references/providers.md`, or `references/help.md` embedded in the running `agent-auth` binary (used by Executor `dynamicSkills`). |

## Security and Redaction Guarantees

- **No automatic browser opening**: All local provider invocations run inside the browser-blocked `Sandbox` using headless native protocols.
- **Zero secret echo**: `session_submit` and `remote_submit` never log or persist submitted codes, callback URLs or API keys; secret input (`expected_input.kind = "secret"`) is required, never trimmed or included in error text, and rejected when empty or containing control characters. `token_create` writes secrets directly to a new `0600` file and returns metadata only; `remote_receive` installs grants via `lease::install` and returns only the verified status report; `dashboard_status` never returns the dashboard token.
- **Strict remote URL validation**: `url` must be `https://` off loopback (`http://` is permitted only on `127.0.0.1`, `::1`, or `localhost`), with no embedded credentials, query string, or fragment, and HTTP redirects disabled.
- **Home folding**: All JSON outputs and error details fold home directory paths to `~`.

## Client Registration

### Standard Stdio MCP Clients (`mcpServers`)

```json
{
  "mcpServers": {
    "agent-auth": {
      "command": "agent-auth",
      "args": ["mcp", "serve"],
      "env": {
        "AGENT_AUTH_URL": "https://hub.example.com",
        "AGENT_AUTH_TOKEN_FILE": "/path/to/cli-token",
        "AGENT_AUTH_DASHBOARD_TOKEN_FILE": "/path/to/dashboard-token"
      }
    }
  }
}
```

Omit `env` when using local provider and session tools only.

### Claude Code

```sh
claude mcp add --transport stdio agent-auth -- agent-auth mcp serve
```

### Executor (`mcpRouter` over Streamable HTTP)

Run `agent-auth mcp serve --listen 0.0.0.0:7882 --mcp-token-file /data/private/mcp-token` on the private container network shared with Executor, and mount `http://agent-auth-mcp:7882/mcp` with `mcpRouter` and `Authorization: Bearer <token>` (using `mcpHealth` against the same URL). Classify read-only tools (`ssh_list`, `remote_ssh_list`, `provider_list`, `provider_status`, `provider_usage`, `session_list`, `session_status`, `session_wait`, `dashboard_status`, `token_list`, `remote_status`, `remote_upgrade_status`, `fleet_codex_status`) as `"query"` and state-changing tools (including `provider_switch` and `remote_switch`) as `"mutation"`.

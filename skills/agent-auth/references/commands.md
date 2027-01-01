---
created_on: 2026-11-21 07:00
last_modified: 2026-12-31 18:14
status: current
---

## Commands

Check `provider list` for installation (`available`) and independent `supports_usage`, `supports_logout`, `supports_accounts` and `supports_account_switch` flags. Providers with `supports_accounts` report their stored accounts in `status` (`accounts[]` with `id`, `account` and `active`); the top-level `account` remains the active or selected account. Pass a listed selector with `--account` to target status, login, logout or usage where supported. Unsupported individual requests return `unsupported_operation`. Local commands need no configuration. Without a name, `provider status` and `provider usage` discover supported tools on `PATH` and skip missing binaries. Installed tools without quotas report `unavailable` with empty buckets. Hosted dashboards require an explicit provider selection on each machine.

- `agent-auth`: root command; prints help when no subcommand is given.
- `agent-auth provider`: provider command group.
- `agent-auth provider list`: list supported providers (`codex`, `claude`, `agy` with alias `antigravity`, `remarkable`, `gh`, `issue-tracker`, `twg`, `opencode`, `gws`, `gcloud`, `docker`, `npm`, `vercel`, `amp`, `fly`, `aws`, `airlift`, `android-fleet`), their default and supported methods, usage, logout, account-listing and account-switch support, and whether their required binaries are on `PATH`.
- `agent-auth provider status [name] [--account <selector>]`: inspect authentication status for one provider or all installed providers when `[name]` is omitted. Providers with multiple native accounts return `accounts[]`; `--account` selects which listed account is reported at the top level.
  The all-provider human table fits the terminal width, lists saved selectors in the Account column and marks the active selector with `*`. Compact output appends `accounts:` and a JSON array of `id` and `active` objects to each provider line that has saved accounts.
- `agent-auth provider usage [name] [--account <selector>]`: fetch normalized usage and rate-limit quota buckets (`used_fraction`, `remaining_fraction`, `reset_time`) for one provider or all installed providers when `[name]` is omitted.
- `agent-auth provider login <name> [--account <selector>]`: launch a detached per-session worker, wait for the provider auth URL (and optional user code), print the session snapshot (including `target_account` when selected), and exit immediately. Omitting `--account` adds or refreshes the account through the native flow. For `gh` and `gcloud`, a listed account re-authenticates that account. For `twg`, a new safe profile name creates a profile with `--new-profile`; an existing profile is refreshed with `--profile` and `--force`.
- `agent-auth provider logout <name> [--account <selector>]`: sign out of `<name>` using its native logout command, targeting the listed profile for `twg`, `aws` or `airlift`.
- `agent-auth provider switch <name> <account>`: change the stored active account for a provider with `supports_account_switch` (`gh`, `gcloud`, `amp`) and print the refreshed status.
- `agent-auth session`: session command group for managing active sign-in sessions.
- `agent-auth session submit <id>`: submit user input (authorization code, callback URL or API-key secret) to the active session worker and wait for authentication to finish. For `expected_input.kind = "secret"`, use `--input-stdin` or the dashboard masked field: `--input` is refused so the secret stays out of process arguments, empty or control-character values are rejected without echo, and one valid key is accepted per session. When `expected_input.required` is `false` and no input is supplied, falls through to waiting.
- `agent-auth session wait <id>`: wait up to `--timeout` seconds for an active session to complete without pasting input. Returns exit `3` with the current snapshot if still pending. If the sign-in session itself expires during the wait, returns `session_expired` after provider cleanup.
- `agent-auth session status <id>`: inspect the current snapshot of an active session without blocking.
- `agent-auth session list`: list active sessions and reap stale sockets from exited workers.
- `agent-auth session cancel <id>`: cancel an active session, wait for provider cleanup, and remove its socket and metadata. A cleanup failure returns an error.
- `agent-auth dashboard`: web dashboard command group.
- `agent-auth dashboard serve`: run the web dashboard in the foreground until `SIGINT` or `SIGTERM` (for launchd, systemd, or containers). Writes a `0600` state file (`dashboard.json`: pid, listen address, public URL, auth mode, start time, token) in the runtime directory and removes it on exit, prints the access URL once at startup, checks only enabled, installed providers once, and watches their sessions in the runtime directory. A second instance on the same runtime directory exits `1` with `dashboard_already_running`. `--auth none` off a loopback `--listen` address exits `2` with `invalid_arguments`.
  With `--hub <url> --hub-token-file <path>` it also keeps one outbound WebSocket to that hub's connector (`<url>/connect`, bearer token), reports only enabled provider cards, and runs the actions the hub forwards. It reconnects with backoff (1 s doubling to 60 s), pings every 30 seconds, and logs connection changes to stderr. `--hub` must be `https://` (or `http://` on a loopback host); a missing or empty token file exits `1` with `invalid_input`.
- `agent-auth dashboard hub`: serve one page for every machine listed in `--machines`, in the foreground until `SIGINT` or `SIGTERM`. Keeps CLI token hashes, membership and isolated native Codex logins under the runtime directory’s hub subdirectory. Listens on two addresses: `--listen` for the page and its API, `--connect-listen` for machine connections (`GET /connect` and `GET /health` only). Prints the access URL once at startup. Logs connections, refused tokens, and each forwarded action (`[hub] <user>: <machine> POST <path>`, user from `--trusted-user-header` or `-`) to stderr; request bodies are never logged. An empty machines file exits `1` with `invalid_input`; `--auth none` on a non-loopback `--listen` without `--trusted-user-header` exits `2` with `invalid_arguments`.
- `agent-auth dashboard enroll <name>`: create the machine's hub token in `--token-file` (`0600`, kept when it already exists) and print the line for the hub's machines file: `<name> sha256:<hex>`. Names are 1 to 63 lowercase letters, digits, `.`, `_` or `-`, starting with a letter or digit.
- `agent-auth dashboard probe <url>`: `GET` an `http://` address and exit `0` on a 2xx answer, for container health checks (`agent-auth dashboard probe http://127.0.0.1:7881/health`). Any other answer exits `1` (`protocol_error`, `timeout`, or `io_error`); an `https://` address exits `2`.
- `agent-auth dashboard status`: report `running` or `stopped` with listen address, public URL, auth mode, pid, start time, and the hub URL when started with `--hub`. Never prints the token. Removes a stale state file whose pid is gone.
- `agent-auth dashboard url`: print `<public-url or http://listen>/#token=<token>` (`<base>/` with `--auth none`). Exits `1` with `dashboard_not_running` when no dashboard is running.
- `agent-auth mcp`: MCP server command group.
- `agent-auth mcp serve`: run the Model Context Protocol (MCP) JSON-RPC 2.0 server over stdio (default) or Streamable HTTP (`--listen <addr:port>` serving `POST /mcp`, `DELETE /mcp`, and `GET /health` with bearer token auth). Exposes 34 structured tools (`provider_*`, `session_*`, `dashboard_status`, `token_*`, `remote_*`, `fleet_*`, `read_skill_doc`) with home-folded JSON outputs, strict URL validation, and zero secret echo.
- `agent-auth completion`: shell completion command group.
- `agent-auth completion script <shell>`: print a completion script for `<shell>` (`bash`, `zsh`, `fish`, or `powershell`).
- `agent-auth skill`: print the offline Skills CLI install command and canonical skill URL identically in human and agent modes. Accepts no positional arguments or command-specific flags.
- `agent-auth help [COMMAND...]`: print help for any command path. `--help` and `-h` print help on every command; agent help starts with the skill alert.

## Token commands

Use `agent-auth token --url <url>` with exactly one of `--dashboard-token-file <path>` (path to the server's access file) or `--cookie-stdin` (bool, defaults to `false`, read the authenticated Cookie header value to EOF). The URL is a string required unless `AGENT_AUTH_URL` is set. Use a trusted dashboard or hub page URL with the same restrictions as remote commands. A delegated CLI token has no administration rights.

- `agent-auth token list` returns active tokens and available Codex groups with IDs and machine names.
- `agent-auth token create <name>` takes a unique string name and required `--output <path>` (new file, mode 0600). Optional `--days <days>` (uint16 1–365, default `30`) limits lifetime. Optional `--group <id>` (string) selects a listed Codex group for receive-only access. Use `--upgrades` (bool, default false, hub only) instead for upgrade administration. Omit both for remote control. Returns id, name, expires_at (Unix seconds), upgrades and group, never the secret.
- `agent-auth token revoke <id>` takes a listed token ID string and returns the revoked ID under `revoked`. It leaves local copies untouched.

Use `--json` for schema_version 1 output. Agent text uses one key per line. Human output uses indented JSON.

## Fleet upgrades

Use an upgrade-only bearer and the remote URL and token options below. All return a schema_version 1 plan with latest, checked_at, ready, hub and machines. Machine entries include name, installed, target, status, policy and container.

- `agent-auth remote upgrade status` shows fleet progress. Omit `--machine`.
- `agent-auth remote upgrade apply` requests the latest verified release for the hub and automatic machines. Optional `--machine <name>` includes a manual machine. Pinned machines stay pinned.
- `agent-auth remote upgrade policy <policy>` requires `--machine <name>`. Choose `auto` (default, follows hub), `manual` or a stable version string like `2.1.0`. No downgrades.

Only the deployment manager reports signed releases via the page session. The managed-dashboard supervisor sets `AGENT_AUTH_UPGRADE_DIR` to a private absolute coordination directory. Leave it unset on standalone and container dashboards. The supervisor replaces only the executable after a second idle check and restores it if the dashboard cannot reconnect.

## Remote commands

Use `agent-auth remote --url <url> --token-file <path> [--machine <name>]` before the action. The URL and machine name are string values. The page base URL defaults to `AGENT_AUTH_URL` and the private CLI token file to `AGENT_AUTH_TOKEN_FILE`. Both are required. HTTPS is required except on loopback. Credentials, fragments, queries and redirects are rejected. Specify an enrolled machine only for hub control.

- `agent-auth remote status <provider>` returns the active SessionSnapshot or latest ProviderStatusReport.
- `agent-auth remote login <provider> [--account <selector>]` starts the requested native method with `--method <name>` (`auto`, `device`, `oauth`, `pairing` or `api_key`; default `auto`) and returns a SessionSnapshot.
- `agent-auth remote switch <provider> <account>` changes the active stored account and returns a ProviderStatusReport.
- `agent-auth remote submit <id>` reads the requested input, including an API-key secret, to EOF from stdin without trimming and returns a SessionSnapshot.
- `agent-auth remote cancel <id>` cancels that session and returns its terminal SessionSnapshot or an error if cleanup fails.
- `agent-auth remote receive` uses a group-specific token from the hub to install and verify local Codex access. It preserves existing independent credentials and prints a ProviderStatusReport. Optional `--home <dir>` and `--provider-bin <path>` select the local home and Codex binary. The defaults use normal Codex resolution. `--follow` (bool) defaults to `false`. When set it keeps polling once a minute, reporting each renewal until interrupted, revoked, expired or replaced locally.

## Global flags

| Flag | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `--json` | bool | false | Print machine-readable JSON envelopes (`schema_version: 1`) |
| `--runtime-dir <dir>` | path | unset; uses `AGENT_AUTH_RUNTIME_DIR`, `$XDG_RUNTIME_DIR/agent-auth` on Linux, or `/tmp/agent-auth-<uid>` | Override the private `0700` per-user runtime socket directory |
| `--version` | bool | false | Print the raw version string and newline |
| `--help`, `-h` | bool | false | Print help without side effects |

## Provider flags

| Flag | Type | Default | Commands | Description |
| :--- | :--- | :--- | :--- | :--- |
| `--provider-bin <path>` | path | unset; resolved from `PATH` | `provider status`, `provider usage`, `provider login`, `provider logout`, `provider switch` | Explicit provider executable path (requires naming `[name]` for `provider status` and `provider usage`). For `issue-tracker`, supply the path to `gh`. |
| `--home <dir>` | path | unset; inherits native home | `provider status`, `provider usage`, `provider login`, `provider logout`, `provider switch` | Override provider home directory (`HOME`, XDG vars, and `CODEX_HOME`) |
| `--timeout <sec>` | uint64 | 15 | `provider status`, `provider usage`, `provider logout`, `provider switch` | Timeout in seconds for status, usage, logout, or switch |
| `--account <selector>` | string | unset | `provider status`, `provider usage`, `provider login`, `provider logout` | Listed native account or profile selector from `provider status`; login may also name a new safe `twg` profile |
| `--method <name>` | string | auto | `provider login`, `remote login` | Auth method (`auto`, `device`, `oauth`, `pairing` or `api_key`); `auto` selects `device` when supported |
| `--ttl <sec>` | uint64 | 900 | `provider login` | Maximum background session lifetime in seconds |
| `--start-timeout <sec>` | uint64 | 20 | `provider login` | Startup timeout in seconds while waiting for the auth URL |
| `--console` | bool | false | `provider login` | Use Anthropic Console API billing (`claude` only) |
| `--sso` | bool | false | `provider login` | Use SSO sign-in (`claude` only) |
| `--email <addr>` | string | unset | `provider login` | Prefill email address on the login page (`claude` only) |

## Session flags

| Flag | Type | Default | Commands | Description |
| :--- | :--- | :--- | :--- | :--- |
| `--input <text>` | string | unset | `session submit` | Authorization code or callback URL (conflicts with `--input-stdin`; refused for secret input) |
| `--input-stdin` | bool | false | `session submit` | Read authorization code, callback URL or API-key secret from stdin (conflicts with `--input`; one trailing line ending is removed for secret input) |
| `--timeout <sec>` | uint64 | 120 | `session submit` | Completion wait timeout in seconds |
| `--timeout <sec>` | uint64 | 300 | `session wait` | Wait timeout in seconds |

## Dashboard flags

| Flag | Type | Default | Commands | Description |
| :--- | :--- | :--- | :--- | :--- |
| `--config <path>` | path | `$XDG_CONFIG_HOME/agent-auth/config.toml` or `~/.config/agent-auth/config.toml` | `dashboard serve` | TOML file with `[dashboard]` and a `providers` array. Restart to apply changes. |
| `--listen <addr:port>` | value (socket address) | `127.0.0.1:7878` | `dashboard serve` | Address to listen on; port `0` picks a free port |
| `--public-url <url>` | value (http or https URL) | unset | `dashboard serve` | External base URL for printed links and the allowed `Origin`; `https` also marks the cookie `Secure` |
| `--auth <mode>` | string | `token` | `dashboard serve` | `token` requires the access token; `none` allows every request and is refused unless `--listen` is loopback |
| `--token-file <path>` | path | unset; fresh token per start | `dashboard serve` | Read the token from this file, creating it (`0600`) with a fresh random token when missing, so the token survives restarts |
| `--home <dir>` | path | unset; inherits native home | `dashboard serve` | Provider home directory for every status check, sign-in, and sign-out the dashboard runs |
| `--provider-bin <name=path>` | value (`name=path`), repeatable | unset; resolved from `PATH` | `dashboard serve` | Provider executable override for one provider (`codex`, `claude`, `agy`, `remarkable`, `gh`, `issue-tracker`, `twg`, `opencode`, `gws`, `gcloud`, `docker`, `npm`, `vercel`, `amp`, `fly`, `aws`, `airlift`, `android-fleet`, or aliases `antigravity` and `issue-tracker-cli`). Repeat for each provider. Use `issue-tracker=/path/to/gh` for Issue Tracker. |
| `--hub <url>` | value (https URL; http on loopback) | unset | `dashboard serve` | Hub connector address to connect to; requires `--hub-token-file` |
| `--display-name <name>` | string, 1–80 characters, trimmed, no control characters | enrolled name | `dashboard serve` | Human-readable hub label; requires `--hub`; does not change routing or credentials |
| `--hub-token-file <path>` | path | unset | `dashboard serve` | This machine's hub token from `dashboard enroll`; requires `--hub` |
| `--provider-bin <path>` | path | `codex` on PATH | `dashboard hub` | Native Codex for fleet approval and renewal |
| `--machines <path>` | path | unset; required without `--machine` | `dashboard hub` | Machines file: one `<name> sha256:<hex>` line per machine, `#` comments; read at start |
| `--machine <name=sha256:hex>` | value, repeatable | unset | `dashboard hub` | Enroll one machine without a file, as printed in `machine_flag` by `dashboard enroll`; combines with `--machines`. A name or token listed twice across both exits `2` |
| `--listen <addr:port>` | value (socket address) | `127.0.0.1:7880` | `dashboard hub` | Address of the page and its API |
| `--connect-listen <addr:port>` | value (socket address) | `127.0.0.1:7881` | `dashboard hub` | Address machines connect to; serves only `/connect` and `/health` |
| `--public-url <url>` | value (http or https URL) | unset | `dashboard hub` | External base URL of the page for printed links and the allowed `Origin`; `https` marks the cookie `Secure` |
| `--auth <mode>` | string | `token` | `dashboard hub` | `token` requires the page's access token; `none` off loopback also needs `--trusted-user-header` |
| `--token-file <path>` | path | unset; fresh token per start | `dashboard hub` | Read the page's token from this file, creating it (`0600`) when missing |
| `--trusted-user-header <name>` | value (header name) | unset | `dashboard hub` | Refuse every page request (`403 dashboard_untrusted_request`) that lacks this non-empty header, which the authenticating proxy in front of the page sets; its value names the user in logs |
| `--token-file <path>` | path | required | `dashboard enroll` | Where the machine keeps its hub token, created (`0600`) when missing |
| `--timeout <sec>` | uint64 | `5` | `dashboard probe` | Request timeout in seconds |

`dashboard serve` prints one record at startup: `--json` gives `{"schema_version":1,"status":"running","listen","public_url","auth","pid","started_at","hub"?,"url"}`, and `dashboard status --json` gives the same fields without `url` (all `null` with `"status":"stopped"`; `hub` only when set). `dashboard url --json` gives `{"schema_version":1,"url"}`. `dashboard hub --json` prints `{"schema_version":1,"status":"running","pid","listen","connect_listen","public_url","auth","machines":[name...],"url"}`. `dashboard enroll --json` prints `{"schema_version":1,"name","token_file","machines_line","machine_flag"}`. `dashboard probe --json` prints `{"schema_version":1,"url","http_status"}`.

## Dashboard API

A standalone loopback dashboard discovers installed tools automatically. With `--hub`, `--public-url` or a non-loopback listener, set `dashboard.providers` on each machine before starting the dashboard. An explicit list restricts any dashboard to those tools; `["*"]` enables all registered providers (uninstalled CLIs stay hidden). An empty list disables all providers. Names accept aliases and duplicates resolve to one card in registry order. A missing explicit file, unknown provider or invalid configuration stops startup. Neither `--provider-bin` nor `--home` changes the selection. Disabled providers are never checked, watched or advertised. Machine and hub requests for them return `404 unsupported_provider`, and their sessions return `404 session_not_found`. Local CLI commands ignore this policy.

All JSON bodies carry `schema_version: 1` and reuse `ProviderDescriptor`, `ProviderStatusReport`, `SessionSnapshot`, and `ErrorDetail`. Errors return a non-2xx status with `{"schema_version":1,"error":{code,message,retryable,hint,reason?}}`. See the [shared account and error fields](providers.md#output-and-error-contracts) for status and session responses.

- `GET /`: the embedded single-file UI. Its Content-Security-Policy allows only inline script and style, same-origin requests, same-origin fonts, and same-origin or data images.
- `GET /favicon.svg` and `GET /favicon.ico`: embedded dashboard favicons, served without the access cookie and cached (`max-age=86400`).
- `GET /fonts/<name>.woff2`: the embedded Maple Mono 7.9 weights the UI uses (`maple-mono-7.9-400` to `-700`), served without the access cookie and cached as immutable; `GET /fonts/LICENSE.txt` serves the font license. Unknown names return 404.
- `POST /api/access` `{"token":"..."}`: exchanges the token for an `HttpOnly`, `SameSite=Strict` cookie (`204`); wrong token `401 dashboard_unauthorized`. With `--auth none` always `204`.
- Every other `/api/*` request without a valid cookie: `401 dashboard_unauthorized`.
- Every `POST` needs `Content-Type: application/json` and, when an `Origin` header is present, an origin equal to `http://<listen>` or the `--public-url` origin; otherwise `403 dashboard_forbidden_origin`.
- `GET /api/dashboard`: `{"schema_version":1,"dashboard":{"version","auth","started_at"},"providers":[ProviderCard...]}` for enabled providers in registry order (`codex`, `claude`, `agy`, `remarkable`, `gh`, `issue-tracker`, `twg`, `gws`, `gcloud`, `docker`, `npm`, `vercel`, `amp`, `fly`, `aws`, `airlift`, `android-fleet`).
- `ProviderCard`: `{"schema_version":1,"descriptor":ProviderDescriptor,"check":{"state":"idle"|"checking","checked_at":RFC3339|null,"report":ProviderStatusReport|null},"session":SessionSnapshot|null,"logout":{"state":"idle"|"running","error":ErrorDetail|null}}`. `session` is the newest non-terminal sign-in for the provider from any client, else the last terminal one until dismissed.
- `POST /api/providers/{id}/check` `{}`: `202 ProviderCard`; coalesces onto an in-flight check. When `descriptor.available` is `false`, no probe runs and any stale check state is cleared.
- `POST /api/check` `{}`: `202 {"schema_version":1,"providers":[ProviderCard...]}`; checks every enabled, available provider concurrently and skips uninstalled binaries.
- `POST /api/providers/{id}/login` `{"method":"auto"|"device"|"oauth"|"pairing","account":selector?}`: `200 SessionSnapshot` from an ordinary detached session worker (visible to `session list`). `409 session_active` with `{"schema_version":1,"error":ErrorDetail,"session":SessionSnapshot}` when the provider already has a non-terminal session.
- `POST /api/sessions/{id}/submit` `{"input":"..."}`: `200 SessionSnapshot` once the worker accepts the input (`exchanging` or `authenticated`) or rejects it (still `awaiting_input` with `error`). Input is never logged or persisted.
- `POST /api/sessions/{id}/cancel` `{}`: `200 SessionSnapshot`.
- `POST /api/sessions/{id}/dismiss` `{}`: `204`; clears a terminal snapshot from its card (`409 session_active` while the session is still active, `404 session_not_found` otherwise).
- `POST /api/providers/{id}/logout` `{}` or `{"account":selector}`: `202 ProviderCard`; `400 invalid_input` for duplicate fields; `409 unsupported_operation` when `supports_logout` is `false`.
- `POST /api/providers/{id}/switch` `{"account":selector}`: `200 ProviderStatusReport`; `409 unsupported_operation` when `supports_account_switch` is `false`, `400 invalid_input` for an unknown selector, or `423 provider_busy` while another GitHub operation holds the runtime lock.
- `GET /api/events`: Server-Sent Events. Each connection opens with a `: connected` comment, then emits `event: provider` with `data: ProviderCard` for each current provider and each subsequent change (check start or finish, session transitions from any client, logout start or finish). A `: keepalive` comment arrives every 15 seconds. Reconnecting gets a fresh set of cards. Use `GET /api/dashboard` for dashboard metadata.
- Provider ids accept aliases (`antigravity` → `agy`, `issue-tracker-cli` → `issue-tracker`). Responses use the canonical id. Automatic checks run at start, after a sign-in succeeds, after a targeted GitHub sign-in finishes, and after a logout finishes.

## Hub API

The hub page uses the same `GET /`, fonts, `POST /api/access`, cookie, and `POST` rules as a machine's dashboard; with `--trusted-user-header` every browser request on `--listen` also needs that header.

- `GET /api/hub`: `{"schema_version":1,"hub":{"version","auth","started_at"},"machines":[MachineView...]}` in machines-file order.
- `MachineView`: `{"name","display_name":string|null,"state":"waiting"|"online"|"offline","since":RFC3339|null,"version":string|null,"providers":[ProviderCard...]}`. `waiting` means not connected since the hub started; `offline` keeps the last cards the machine reported. `since` is when it connected (online) or disconnected (offline).
- `GET /api/events`: Server-Sent Events. Each connection opens with a `: connected` comment, then emits `event: machine` with `data: MachineView` for each enrolled machine and each subsequent change. A `: keepalive` comment arrives every 15 seconds. Reconnecting gets a fresh set of machine views. Use `GET /api/hub` for hub metadata.
- `POST /api/check` `{}`: `202 {"schema_version":1,"machines":[name...]}`; forwards a check of enabled providers to each connected machine. Cards arrive as events.
- `POST /api/machines/{name}/<path>`: forwards `POST /api/<path>` (any machine action route above: `check`, `providers/{id}/check|login|logout|switch`, `sessions/{id}/submit|cancel|dismiss`) to that machine and returns its status and body unchanged. Errors: `404 machine_not_found` (not in the machines file), `503 machine_offline` (not connected), `504 machine_timeout` (no answer within 45 seconds), `404 not_found` for paths that are not action routes.
- Machine connection (`GET /connect` on `--connect-listen`): a WebSocket upgrade with `Authorization: Bearer <machine token>`; an unknown token gets `401`. Frames are JSON text, at most 1 MiB. The machine sends `{"type":"hello","protocol":1,"version","display_name":string|null,"providers":[ProviderCard...]}` first, then `{"type":"card","card"}` on every change and `{"type":"reply","id","status","body"}` for each request. The hub sends `{"type":"welcome","name"}` and `{"type":"request","id","method":"POST","path","body"}`. A different `protocol` is closed with a reason; a newer connection for the same machine replaces the older one; either side drops a connection silent for 75 seconds. Cards with provider ids outside `[a-z0-9_-]` are ignored.

Dashboard error codes and HTTP statuses: `dashboard_unauthorized` (401), `dashboard_forbidden_origin` and `dashboard_untrusted_request` (403), `machine_not_found` (404), `machine_offline` (503), `machine_timeout` (504), `not_found` (404, unknown API path), `unsupported_provider` and `session_not_found` (404), `invalid_input` and `unsupported_method` (400), `session_active`, `unsupported_operation`, and `callback_port_in_use` (409), `session_expired` (410), `provider_not_found` (422), `timeout` (504), `io_error` (500), other provider failures (502). CLI-only codes: `dashboard_already_running` and `dashboard_not_running` (exit `1`), `invalid_arguments` (exit `2`).

## Fleet and CLI API

Browser authorization controls token administration on both page listeners. `GET /api/tokens` lists active token metadata and available Codex groups. `POST /api/tokens` takes `{"name":"terminal","days":30,"group":null}` and returns the secret once with token metadata (201). The lifetime is 1–365 days. Omit the group for remote control, or supply one listed group ID for receive-only access. `POST /api/tokens/{id}/revoke` returns 204. Store the secret privately. The service persists only a digest and metadata.

Only `/api/cli/` bypasses the proxy identity header. It requires `Authorization: Bearer <CLI token>` even with a cookie or `--auth none`. Forward that prefix to the page listener. Control tokens allow GET of `dashboard` or `hub` under this prefix and POST of `providers/{id}/login`, `providers/{id}/switch`, `sessions/{id}/submit` or `sessions/{id}/cancel` with the normal JSON bodies. Prefix hub actions with `machines/{name}/`. A handoff token allows only `POST /api/cli/codex` with `{}`, returning the selected group and its current access credential. Never record that response. Revoking the token prevents new grants. Current access lasts until expiry.

The hub advertises `codex_fleet`. Provider cards indicate `fleet_capable`, `fleet_managed`, and `sync_mode` (`none`, `portable`, `lease`). From the browser, `POST /api/fleet/codex` with `{"machines":["workstation"]}` starts device approval for eligible signed-out machines. Poll `GET /api/fleet/{id}` for status, challenge and per-machine results. `POST /api/fleet/{id}/cancel` cancels pending approval. `POST /api/fleet/sync` with `{"provider":"gh","source":"host-a","source_account":{"login":"dana","host":"github.com"},"targets":["host-b"]}` exports credentials from `source` over the private WebSocket (`export_credential`) and imports and verifies them on each online target (`import_credential`). Providers with account lists require one verified active source account. For GitHub, `source_account` pins the displayed login and host. Without it, the hub uses its latest source report. Delivery returns `source_account_changed` if the exported identity differs and `source_account_unverified` if the source omits the login or host. Update an older source machine before retrying. Amp sync verifies a file-backed API key against the native account ID and requires both machines to use the same server.

For `lease` providers (`aws`, `claude`, `gh`, `vercel`), the hub saves group metadata (`leases/<id>.json`) before delivery and renews short-lived access credentials from `source` before expiry. Renewal requires a matching lease provider and mode. AWS also requires the verified original principal recorded in the group. An AWS source without a principal returns `409 source_account_unverified`. Update agent-auth on the source and recreate AWS groups that predate principal verification.

The machine's `hello` and hub's `welcome` can each include `github_lease_confirmation: true`. Both must advertise it before an initial GitHub lease. An unsupported peer prevents delivery and the target result identifies which peer to update. A machine can hold one GitHub fleet lease alongside its native accounts. A target with an existing lease reports its host and login privately, and the hub validates them and assembles the `recovery_command` returned in the target result. If a GitHub target cannot acknowledge or verify its native install, its entry in `results` reports `status: failed` and `confirmation_pending: true`. The group verifies ownership when both machines are online.

The private link delivers a `codex_grant` with a request ID, group and temporary access in `grant`, and a `renew` flag. Never log frames. Enrollment changes invalidate membership. Keep the hub runtime directory private and persistent across restarts. Groups end when no enrolled machine remains managed.

## MCP server flags

| Flag | Type | Default | Commands | Description |
| :--- | :--- | :--- | :--- | :--- |
| `--listen <addr:port>` | value (socket address) | unset (stdio) | `mcp serve` | Serve Streamable HTTP MCP on `POST /mcp` and `GET /health` instead of stdio |
| `--auth <mode>` | string | `token` | `mcp serve` | Access control for `--listen` (`token` or `none`; `none` requires loopback) |
| `--mcp-token-file <path>` | path | unset (`AGENT_AUTH_MCP_TOKEN_FILE`, or fresh random token) | `mcp serve` | Bearer token file for `--listen`, created (`0600`) when missing |
| `--url <url>` | value (http or https URL) | unset (`AGENT_AUTH_URL`) | `mcp serve` | Default dashboard or hub base URL for remote, token, and fleet tools |
| `--token-file <path>` | path | unset (`AGENT_AUTH_TOKEN_FILE`) | `mcp serve` | Default scoped CLI token file for remote tools |
| `--dashboard-token-file <path>` | path | unset (`AGENT_AUTH_DASHBOARD_TOKEN_FILE`) | `mcp serve` | Default dashboard or hub administrator token file for token and fleet tools |
| `--trusted-user <header=value>` | value (`header=value`) | unset (`AGENT_AUTH_TRUSTED_USER`) | `mcp serve` | Trusted proxy user header for `--auth none` hubs on a private network |
| `--allow-insecure-http` | bool | `false` | `mcp serve` | Allow plain `http://` `--url` for private internal networks |
| `--home <dir>` | path | unset; inherits native home | `mcp serve` | Default provider home directory override for local provider tools |
| `--provider-bin <name=path>` | value (`name=path`), repeatable | unset; resolved from `PATH` | `mcp serve` | Default provider executable override for local provider tools |

MCP tools exposed by `agent-auth mcp serve`:
- SSH inventory uses `ssh_list` for the configured local agent and `remote_ssh_list` for a machine or hub. Use `remote_ssh_request` to ask the user to unlock, `remote_ssh_name` to label an identity and `remote_ssh_remove` to unload it. Only the remote tools are available through Executor.
- Local providers: `provider_list`, `provider_status`, `provider_usage`, `provider_login`, `provider_logout`, `provider_switch`.
- Local sessions & dashboard: `session_list`, `session_status`, `session_wait`, `session_submit`, `session_cancel`, `dashboard_status`.
- CLI token administration: `token_list`, `token_create` (writes secret atomically to a new `0600` file, returns metadata only), `token_revoke`.
- Remote control, handoff, and fleet upgrades: `remote_status`, `remote_login`, `remote_switch`, `remote_submit`, `remote_cancel`, `remote_receive`, `remote_upgrade_status`, `remote_upgrade_apply`, `remote_upgrade_policy`.
- Fleet approvals and sync/leasing: `fleet_codex_start`, `fleet_codex_status`, `fleet_codex_cancel`, `fleet_sync`.
- Embedded skill docs: `read_skill_doc`.

## Completion flags

- `--no-descriptions` (`bool`, default `false`): omit descriptions from generated completion scripts on `agent-auth completion script <shell>`.

## Environment variables

- `AGENT_AUTH_GWS_SCOPES` replaces the default read-only Gmail, Calendar and Drive request. Use comma-separated scope URLs starting with `https://www.googleapis.com/auth/` and no spaces.
- Interactive login refuses conflicting credentials for the selected CLI. Check `GOOGLE_WORKSPACE_CLI_TOKEN` and `GOOGLE_WORKSPACE_CLI_CREDENTIALS_FILE` for Workspace, `CLOUDSDK_AUTH_ACCESS_TOKEN`, `CLOUDSDK_AUTH_ACCESS_TOKEN_FILE` and `CLOUDSDK_AUTH_CREDENTIAL_FILE_OVERRIDE` for Cloud, `DOCKER_AUTH_CONFIG`, `NPM_TOKEN`, `NODE_AUTH_TOKEN`, `VERCEL_TOKEN`, `AMP_API_KEY`, `FLY_API_TOKEN`, `FLY_ACCESS_TOKEN`, `AIRLIFT_TOKEN` and `ANDROID_FLEET_TOKEN` for their respective tools. Never print their values. Docker honors `DOCKER_CONFIG` for helper selection, and Airlift honors `AIRLIFT_API_URL`, `AIRLIFT_PROFILE` and `AIRLIFT_CONFIG`. android-fleet honors `ANDROID_FLEET_URL` and `ANDROID_FLEET_CONFIG_DIR`.
- `XDG_CONFIG_HOME` selects the dashboard configuration directory when absolute. Otherwise the default is `~/.config`.
- `REMARKABLE_CONFIG` selects the native credentials file on the machine running `remarkable`. It takes precedence over home-based discovery.
- `TWG_SITE` selects a site hostname and `TWG_PROFILE` selects an existing Atlassian login. Set them on the target host. A site alone is insufficient for logout. `TWG_CONFIG_DIR` remains native. `TWG_TOKEN` and `TWG_OAUTH_ACCESS_TOKEN` block login and logout. The worker unsets `TWG_AGENT_DEFAULTS` and uses `TWG_PLAIN_TUI=1` for device login to decline the browser prompt.
- `ISSUE_TRACKER_ACCOUNT` and `ISSUE_TRACKER_AGENT_ACCOUNT` override the corresponding [Issue Tracker account settings](providers.md#issue-tracker).
- `GH_HOST` and `GH_CONFIG_DIR` select the GitHub host and native configuration. GitHub CLI honors `GH_TOKEN`, `GITHUB_TOKEN`, `GH_ENTERPRISE_TOKEN` and `GITHUB_ENTERPRISE_TOKEN`. Do not supply these through session input. The worker overrides `GH_BROWSER` with the no-op opener, disables terminal prompts and update checks, and removes `GH_DEBUG`.

- `AGENT`: `1`, `true`, or `yes` (case-insensitive) enables compact `key:value` agent output and the agent help skill alert.
- `AGENT_AUTH_RUNTIME_DIR`: overrides the default per-user runtime directory for Unix domain sockets (`0700`).
- `AGENT_AUTH_DASHBOARD_TOKEN_FILE`: default dashboard or hub administrator access token file for `agent-auth mcp serve`.
- `AGENT_AUTH_MCP_TOKEN_FILE`: bearer token file for `agent-auth mcp serve --listen` (falls back to `AGENT_AUTH_MCP_TOKEN` when unset).
- `AGENT_AUTH_TRUSTED_USER`: trusted proxy user header (`HEADER=VALUE`) for `agent-auth mcp serve` against `--auth none --trusted-user-header` hubs.

Display names are optional in hello messages; invalid remote labels are ignored.

## SSH identities

- `agent-auth ssh` manages local identities. `agent-auth ssh list` groups by SHA256. `agent-auth ssh identity` prints the public machine pin and creates the private signing identity on first use.
- `agent-auth ssh add <key>` loads a name or unique fingerprint prefix. `--lifetime` (string) takes seconds or a duration such as 30m, 8h or 1d (default 0, agent policy). `--passphrase-stdin` (bool) reads one line up to 1023 bytes (default false, hidden terminal prompt).
- `agent-auth ssh name <key> <name>` persists a label. `agent-auth ssh remove <key>` unloads only that identity.
- `agent-auth remote ssh` uses the configured remote URL and control token. `agent-auth remote ssh trust <target> <pin>` saves a verified public pin for the hub URL and enrolled machine. Use target local for a standalone dashboard. A changed pin requires independent verification and `--replace` (bool, default false).
- `agent-auth remote ssh list` queries the fleet. `agent-auth remote ssh name <key> <name>` saves a hub label and names the selected reachable copies. The hub applies the label to matching keys after reconnect. `agent-auth remote ssh add <key>` accepts the local lifetime and input options. `agent-auth remote ssh remove <key>` unloads the selected identity. Repeat `--machine <name>`, select `--all-machines` (bool, default false) or use `--standalone` (bool, default false). `agent-auth remote ssh request <key>` marks it awaiting_user for 10 minutes on selected dashboards. Add, request and remove require explicit targets.
- The local CLI defaults to SSH_AUTH_SOCK outside SSH sessions. Set AGENT_AUTH_SSH_SOCKET to an absolute local socket for service access. Agent output uses ssh:JSON. JSON reports include schema_version, agents, disabled, groups, results and errors. Partial failure exits 1.
- POST /api/ssh or /api/machines/{name}/ssh with action list, request, name, remove, challenge or add. CLI tokens use /api/cli/ssh or /api/cli/machines/{name}/ssh. Actions other than list require an exact fingerprint. Use the browser or CLI for signed, one-use encrypted unlocks.

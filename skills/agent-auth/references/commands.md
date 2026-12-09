---
created_on: 2026-11-21 07:00
last_modified: 2026-12-09 09:30
status: current
---

## Commands

- `agent-auth`: root command; prints help when no subcommand is given.
- `agent-auth provider`: provider command group.
- `agent-auth provider list`: list supported providers (`codex`, `claude`, `agy` with alias `antigravity`), their default and supported methods, logout support, and whether each binary is on `PATH`.
- `agent-auth provider status [name]`: inspect authentication status for one provider or all providers when `[name]` is omitted.
- `agent-auth provider usage [name]`: fetch normalized usage and rate-limit quota buckets (`used_fraction`, `remaining_fraction`, `reset_time`) for one provider or all providers when `[name]` is omitted.
- `agent-auth provider login <name>`: launch a detached per-session worker, wait for the provider auth URL (and optional user code), print the session snapshot, and exit immediately.
- `agent-auth provider logout <name>`: sign out of `<name>` using its native logout command.
- `agent-auth session`: session command group for managing active sign-in sessions.
- `agent-auth session submit <id>`: submit user input (authorization code or callback URL) to the active session worker and wait for authentication to finish. When `expected_input.required` is `false` and no input is supplied, falls through to waiting.
- `agent-auth session wait <id>`: wait up to `--timeout` seconds for an active session to complete without pasting input. Returns exit `3` with the current snapshot if still pending.
- `agent-auth session status <id>`: inspect the current snapshot of an active session without blocking.
- `agent-auth session list`: list active sessions and reap stale sockets from exited workers.
- `agent-auth session cancel <id>`: cancel an active session, terminate its child process group, and remove its socket and metadata.
- `agent-auth dashboard`: web dashboard command group.
- `agent-auth dashboard serve`: run the web dashboard in the foreground until `SIGINT` or `SIGTERM` (for launchd, systemd, or containers). Writes a `0600` state file (`dashboard.json`: pid, listen address, public URL, auth mode, start time, token) in the runtime directory and removes it on exit, prints the access URL once at startup, checks every provider once, and watches sessions in the runtime directory. A second instance on the same runtime directory exits `1` with `dashboard_already_running`. `--auth none` off a loopback `--listen` address exits `2` with `invalid_arguments`.
- `agent-auth dashboard status`: report `running` or `stopped` with listen address, public URL, auth mode, pid, and start time. Never prints the token. Removes a stale state file whose pid is gone.
- `agent-auth dashboard url`: print `<public-url or http://listen>/#token=<token>` (`<base>/` with `--auth none`). Exits `1` with `dashboard_not_running` when no dashboard is running.
- `agent-auth completion`: shell completion command group.
- `agent-auth completion script <shell>`: print a completion script for `<shell>` (`bash`, `zsh`, `fish`, or `powershell`).
- `agent-auth skill`: print the offline Skills CLI install command and canonical skill URL identically in human and agent modes. Accepts no positional arguments or command-specific flags.
- `agent-auth help [COMMAND...]`: print help for any command path. `--help` and `-h` print help on every command; agent help starts with the skill alert.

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
| `--provider-bin <path>` | path | unset; resolved from `PATH` | `provider status`, `provider usage`, `provider login`, `provider logout` | Explicit provider executable path (requires naming `[name]` for `provider status` and `provider usage`) |
| `--home <dir>` | path | unset; inherits native home | `provider status`, `provider usage`, `provider login`, `provider logout` | Override provider home directory (`HOME`, XDG vars, and `CODEX_HOME`) |
| `--timeout <sec>` | uint64 | 15 | `provider status`, `provider usage`, `provider logout` | Timeout in seconds for status, usage, or logout |
| `--method <name>` | string | auto | `provider login` | Auth method (`auto`, `device`, or `oauth`); `auto` selects `device` when supported |
| `--ttl <sec>` | uint64 | 900 | `provider login` | Maximum background session lifetime in seconds |
| `--start-timeout <sec>` | uint64 | 20 | `provider login` | Startup timeout in seconds while waiting for the auth URL |
| `--console` | bool | false | `provider login` | Use Anthropic Console API billing (`claude` only) |
| `--sso` | bool | false | `provider login` | Use SSO sign-in (`claude` only) |
| `--email <addr>` | string | unset | `provider login` | Prefill email address on the login page (`claude` only) |

## Session flags

| Flag | Type | Default | Commands | Description |
| :--- | :--- | :--- | :--- | :--- |
| `--input <text>` | string | unset | `session submit` | Authorization code or callback URL (conflicts with `--input-stdin`) |
| `--input-stdin` | bool | false | `session submit` | Read authorization code or callback URL from stdin (conflicts with `--input`) |
| `--timeout <sec>` | uint64 | 120 | `session submit` | Completion wait timeout in seconds |
| `--timeout <sec>` | uint64 | 300 | `session wait` | Wait timeout in seconds |

## Dashboard flags

| Flag | Type | Default | Commands | Description |
| :--- | :--- | :--- | :--- | :--- |
| `--listen <addr:port>` | value (socket address) | `127.0.0.1:7878` | `dashboard serve` | Address to listen on; port `0` picks a free port |
| `--public-url <url>` | value (http or https URL) | unset | `dashboard serve` | External base URL for printed links and the allowed `Origin`; `https` also marks the cookie `Secure` |
| `--auth <mode>` | string | `token` | `dashboard serve` | `token` requires the access token; `none` allows every request and is refused unless `--listen` is loopback |
| `--token-file <path>` | path | unset; fresh token per start | `dashboard serve` | Read the token from this file, creating it (`0600`) with a fresh random token when missing, so the token survives restarts |
| `--home <dir>` | path | unset; inherits native home | `dashboard serve` | Provider home directory for every status check, sign-in, and sign-out the dashboard runs |
| `--provider-bin <name=path>` | value (`name=path`), repeatable | unset; resolved from `PATH` | `dashboard serve` | Provider executable override for one provider (`codex`, `claude`, `agy`, or alias `antigravity`); repeat for each provider |

`dashboard serve` prints one record at startup: `--json` gives `{"schema_version":1,"status":"running","listen","public_url","auth","pid","started_at","url"}`, and `dashboard status --json` gives the same fields without `url` (all `null` with `"status":"stopped"`). `dashboard url --json` gives `{"schema_version":1,"url"}`.

## Dashboard API

All JSON bodies carry `schema_version: 1` and reuse `ProviderDescriptor`, `ProviderStatusReport`, `SessionSnapshot`, and `ErrorDetail`. Errors return a non-2xx status with `{"schema_version":1,"error":{code,message,retryable,hint}}`.

- `GET /`: the embedded single-file UI. Its Content-Security-Policy allows only inline script and style, same-origin requests, and same-origin fonts.
- `GET /fonts/<name>.woff2`: the embedded Maple Mono 7.9 weights the UI uses (`maple-mono-7.9-400` to `-700`), served without the access cookie and cached as immutable; `GET /fonts/LICENSE.txt` serves the font license. Unknown names return 404.
- `POST /api/access` `{"token":"..."}`: exchanges the token for an `HttpOnly`, `SameSite=Strict` cookie (`204`); wrong token `401 dashboard_unauthorized`. With `--auth none` always `204`.
- Every other `/api/*` request without a valid cookie: `401 dashboard_unauthorized`.
- Every `POST` needs `Content-Type: application/json` and, when an `Origin` header is present, an origin equal to `http://<listen>` or the `--public-url` origin; otherwise `403 dashboard_forbidden_origin`.
- `GET /api/dashboard`: `{"schema_version":1,"dashboard":{"version","auth","started_at"},"providers":[ProviderCard...]}` in registry order (`codex`, `claude`, `agy`).
- `ProviderCard`: `{"schema_version":1,"descriptor":ProviderDescriptor,"check":{"state":"idle"|"checking","checked_at":RFC3339|null,"report":ProviderStatusReport|null},"session":SessionSnapshot|null,"logout":{"state":"idle"|"running","error":ErrorDetail|null}}`. `session` is the newest non-terminal sign-in for the provider from any client, else the last terminal one until dismissed.
- `POST /api/providers/{id}/check` `{}`: `202 ProviderCard`; coalesces onto an in-flight check.
- `POST /api/check` `{}`: `202 {"schema_version":1,"providers":[ProviderCard...]}`; checks every provider concurrently.
- `POST /api/providers/{id}/login` `{"method":"auto"|"device"|"oauth"}`: `200 SessionSnapshot` from an ordinary detached session worker (visible to `session list`). `409 session_active` with `{"schema_version":1,"error":ErrorDetail,"session":SessionSnapshot}` when the provider already has a non-terminal session.
- `POST /api/sessions/{id}/submit` `{"input":"..."}`: `200 SessionSnapshot` once the worker accepts the input (`exchanging` or `authenticated`) or rejects it (still `awaiting_input` with `error`). Input is never logged or persisted.
- `POST /api/sessions/{id}/cancel` `{}`: `200 SessionSnapshot`.
- `POST /api/sessions/{id}/dismiss` `{}`: `204`; clears a terminal snapshot from its card (`409 session_active` while the session is still active, `404 session_not_found` otherwise).
- `POST /api/providers/{id}/logout` `{}`: `202 ProviderCard`; `409 unsupported_operation` when `supports_logout` is `false` (no current provider).
- `GET /api/events`: Server-Sent Events; each change emits `event: provider` with `data: ProviderCard` (check start/finish, session transitions from any client, logout start/finish) and a `: keepalive` comment every 15 seconds. Clients refetch `GET /api/dashboard` on (re)connect.
- Provider ids accept aliases (`antigravity` → `agy`); responses use the canonical id. Automatic checks run only once at start, after a sign-in reaches `authenticated`, and after a logout finishes.

Dashboard error codes and HTTP statuses: `dashboard_unauthorized` (401), `dashboard_forbidden_origin` (403), `not_found` (404, unknown API path), `unsupported_provider` and `session_not_found` (404), `invalid_input` and `unsupported_method` (400), `session_active`, `unsupported_operation`, and `callback_port_in_use` (409), `session_expired` (410), `provider_not_found` (422), `timeout` (504), `io_error` (500), other provider failures (502). CLI-only codes: `dashboard_already_running` and `dashboard_not_running` (exit `1`), `invalid_arguments` (exit `2`).

## Completion flags

- `--no-descriptions` (`bool`, default `false`): omit descriptions from generated completion scripts on `agent-auth completion script <shell>`.

## Environment variables

- `AGENT`: `1`, `true`, or `yes` (case-insensitive) enables compact `key:value` agent output and the agent help skill alert.
- `AGENT_AUTH_RUNTIME_DIR`: overrides the default per-user runtime directory for Unix domain sockets (`0700`).

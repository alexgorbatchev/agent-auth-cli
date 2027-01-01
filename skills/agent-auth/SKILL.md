---
name: agent-auth
description: Use when operating agent-auth for native CLI sign-in to check provider authentication status, inspect normalized usage quotas, or run non-blocking OAuth and device-code sign-in flows for codex, claude, agy (antigravity), reMarkable, GitHub CLI (gh), Issue Tracker CLI, Atlassian TWG, OpenCode, Google Workspace (gws), Google Cloud (gcloud), Docker Hub, npm, Vercel, Amp, Fly.io, AWS, Airlift and android-fleet. Includes SSH agent identity management, CLI token management, fleet approvals, remote CLI handoff and fleet upgrades.
author: alexgorbatchev
metadata:
  created_on: 2026-11-21 07:00
  last_modified: 2026-12-31 18:14
  status: current
---

Read [commands](references/commands.md) for every command, flag, default, environment variable and
the dashboard, hub and fleet HTTP APIs; [providers](references/providers.md) for provider-specific
flows and JSON schemas; [help queries](references/help.md) for accepted help paths.

Set `AGENT=1` for compact `key:value` lines, or add `--json` for versioned envelopes
(`schema_version: 1`).

## Status

Check `provider status` for sign-in. A null `account.identity` can still mean authenticated; decide
on `account.credential_type` and use `auth_method` only for display. The TWG profile is in
`account.profile`; `workspace` is reserved for an actual workspace. On failure read `error.code`,
optional `error.reason`, `retryable` and `hint`, and recheck status before retrying a credential
change. `provider list` shows installation (`available`), `supports_usage`, `supports_logout`,
`supports_accounts` and `supports_account_switch`. Providers with accounts return `accounts[]`
(`id`, `account`, `active`) in status; the top-level `account` is the active or selected account.
Without a provider name, human status lists saved selectors with `*` on the active one and wraps the
table to fit the terminal. Compact status appends `accounts:` followed by a JSON array of `id` and
`active` objects to each applicable provider line.
Use a listed `id` with `--account` on status, login, logout or usage. Only providers with
`supports_account_switch` (`gh`, `gcloud`, `amp`) accept `provider switch <name> <account>`.
`twg`, `aws` and `airlift` store profiles selected by their own environment variables, so their
selector applies to one operation and does not change another tool's environment. TWG status
marks the selected stored profile active, falling back to the saved default.

## Non-blocking sign-in

1. `AGENT=1 agent-auth provider status codex --json`
2. `AGENT=1 agent-auth provider login codex --json` returns at once with `session_id`, `auth_url`,
   optional `user_code` and `expected_input`.
3. Relay `auth_url`, any `user_code` and `expected_input.prompt` to the user.
4. When `expected_input.required` is `false` and the user pasted nothing (device flows, local
   callback), run `AGENT=1 agent-auth session wait <id> --json`. When the user returned a code or
   callback URL (`claude`, `agy`, `gcloud`, `fly`, `aws`, remote `gws` or `codex --method oauth`), run
   `printf '%s' "$USER_INPUT" | AGENT=1 agent-auth session submit <id> --input-stdin --json`.
   For an expected secret (`expected_input.kind = "secret"`, such as OpenCode API-key sign-in), send the
   secret only through stdin or the masked dashboard field, never through `--input`, chat or logs.
5. Abandon with `AGENT=1 agent-auth session cancel <id> --json`. Cancellation waits for provider cleanup and returns an error if cleanup fails.

Provider rules:

- `gws`: check the required scopes before login. The default requests read-only Gmail, Calendar and Drive access. See [scope selection](references/providers.md#cloud-and-developer-tools) for custom grants.
- `gcloud`, `fly`, and `aws`: submit the browser code through stdin. Warn the user that Fly.io resets saved WireGuard peers and per-login settings before approval.
- `docker`, `vercel`, `amp`, `airlift` and `android-fleet`: relay the device link and code, then wait. For `npm`, relay only the web link and wait. Docker Hub and npm use the public registries. Airlift and android-fleet logout clear only the local sign-in without revoking fleet-shared tokens on the server.
- `twg`: check the target machine's `TWG_SITE` and `TWG_PROFILE`, relay the activation URL and code,
  then wait. `--account <existing>` refreshes that profile; a new safe name creates a profile with
  `--new-profile`. Never request tokens or accept terms for the user. Get explicit approval before
  sign-out: `provider logout twg --account <profile>` removes that profile and all its local tokens.
- `gh`: relay the URL and device code, then wait. Respect the machine's GitHub host and token
  environment. `provider status gh` lists all stored logins on the host; `provider switch gh <login>`
  switches the active one, and `provider login gh --account <login>` switches to and re-authenticates
  it. Never request a user token.
- `issue-tracker`: check the [selected GitHub account](references/providers.md#issue-tracker) and
  `project` scope separately from `gh`. Relay the device link and code, then wait.
- `remarkable`: get explicit consent before replacing credentials. Use a fresh code per machine,
  submit it through stdin, and never copy device tokens.
- `opencode`: check status before choosing device or API-key sign-in. Relay the OpenCode console link
  for an API key, accept one secret per session through stdin, and never put the key in arguments or
  environment. Logout removes only the active stored credential; environment-only sign-out conflicts.

## SSH keys

Use `ssh list` or `remote ssh list` to compare fingerprints. With MCP or Executor, call `remote_ssh_list` without arguments to group the fleet. Before requesting an unlock, confirm that the user's browser already trusts each selected machine or give the user its verified public pin. Run `agent-auth ssh identity` in a trusted terminal on the target, as the dashboard service user and with the dashboard's home. If you cannot obtain the pin through trusted access, have the user get it from the target before starting the timer. For each selected machine call `remote_ssh_request` with its name and the full fingerprint, or use `remote ssh request <key> --machine <machine>`. Have the user unlock in **SSH keys** and recheck loaded state on that machine within ten minutes. Never ask for or relay a passphrase through chat or MCP. Unloading affects other applications sharing that agent.

## Dashboard and hub

A standalone loopback dashboard discovers installed tools automatically. With `--hub`, `--public-url` or a non-loopback listener, set `dashboard.providers` on each machine before starting the dashboard. An explicit list restricts any dashboard to those tools; `["*"]` enables all registered providers (uninstalled CLIs stay hidden). An empty list disables all providers.

```toml
# ~/.config/agent-auth/config.toml, or --config <path>
[dashboard]
providers = ["codex", "claude", "gh"]
```

Run `agent-auth dashboard serve` in the foreground and restart it after config edits. Share the
access link it prints (or `AGENT=1 agent-auth dashboard url`); the token is in the URL fragment.
`dashboard status --json` never prints the token. Keep `--auth token`: `--auth none` is refused
unless `--listen` is loopback. `--token-file <path>` keeps the token across restarts;
`--public-url <url>` is for a reverse proxy.

For several machines, upgrade the hub before the machines. On each machine run
`AGENT=1 agent-auth dashboard enroll <name> --token-file <path>`, add its `machines_line` to the
hub's machines file (or pass `machine_flag` as `--machine`), restart
`agent-auth dashboard hub --machines <file>`, then run
`agent-auth dashboard serve --hub https://<connector-host> --hub-token-file <path>` on the machine
(machines connect out; no inbound port). Route only the hub's `--connect-listen` address to
machines, never through the page's sign-in proxy. Behind an authenticating proxy run the page with
`--auth none --trusted-user-header <header>` so requests bypassing the proxy are refused. Health
check: `agent-auth dashboard probe http://127.0.0.1:<connect port>/health`.

## Fleet sign-in and CLI handoff

For a shared Codex account, use **Sign in** on a signed-out machine in the hub and review the checked
targets before approving the device code (uncheck **Sign in across fleet** for one machine). For
portable static-token CLIs (`airlift`, `amp`, `android-fleet`, `docker`, `fly`, `npm`), sign in on one host and
use **Sync to fleet…** to copy credentials in memory to selected targets and verify each host. For
rotating-token CLIs (`aws`, `claude`, `gh`, `vercel`), use **Lease to fleet…** to push short-lived access
credentials from a signed-in source host with automatic background renewal (targets never receive
refresh tokens, and a local login or sign-out removes the lease, even an expired one). A target that is offline during a renewal gets it when it
reconnects. For per-device CLIs (`agy`,
`gcloud`, `gws`, `remarkable`, `twg`), click the provider column header and use **Sign in remaining**
to step through signed-out hosts sequentially. An
independent sign-in on a machine replaces its managed access.

If the selected source becomes unavailable, choose an available source before sharing. Update the
hub, source and target for new GitHub leases. Recreate AWS leases that predate source principal
verification so they can renew.

Manage CLI tokens with `agent-auth --json token --dashboard-token-file FILE list` (the dashboard
administrator file) or by piping an authenticated session cookie into
`agent-auth --json token --cookie-stdin list`, after setting `AGENT_AUTH_URL` to the trusted page
origin. Replace `list` with `create NAME --days 7 --output FILE` (add `--group ID` for receive
only) or `revoke ID`. Never display the cookie or read the output file into chat.

**CLI tokens** issue short-lived permissions. Keep the secret out of chat and arguments: put it in a
private file named by `AGENT_AUTH_TOKEN_FILE` and the page URL in `AGENT_AUTH_URL`. With control
permission, `agent-auth remote --machine NAME status PROVIDER` continues a browser session (omit the
machine on a standalone dashboard). With a Receive Codex permission,
`agent-auth remote receive --follow` installs fleet Codex access on a signed-out terminal.
Use a separate hub token created with `--upgrades` for `agent-auth remote upgrade status`, `apply` and per-machine `policy`. Check the plan before and after requesting a rollout.

## MCP server

Run `agent-auth mcp serve` to expose all local provider, session, dashboard status, CLI token, remote control, Codex receive handoff, fleet upgrade, and fleet approval/sync capabilities over MCP stdio (default) or Streamable HTTP (`--listen <addr:port>` on `POST /mcp` and `GET /health` with `--auth token` / `--mcp-token-file` / `AGENT_AUTH_MCP_TOKEN_FILE`) without shelling out to CLI commands. Pass optional `--url` (`AGENT_AUTH_URL`), `--token-file` (`AGENT_AUTH_TOKEN_FILE`), `--dashboard-token-file` (`AGENT_AUTH_DASHBOARD_TOKEN_FILE`), `--home`, and repeatable `--provider-bin <name=path>` flags to set defaults for tool calls. Submitted codes, callback URLs, API keys, cookies, and token secrets are never logged or returned in MCP responses.

## Exit codes

- `0`: success, including `awaiting_input` from `provider login`.
- `1`: operational, provider, session, invalid-input, `dashboard_already_running` or
  `dashboard_not_running` failure, or a failed `dashboard probe`.
- `2`: argument error, including `--auth none` off loopback (on `dashboard hub`, without
  `--trusted-user-header`) and a plain `http://` `--hub` off loopback.
- `3`: `session wait` timed out while still pending; the current `SessionSnapshot` is on stdout.
- `130`: cancelled by signal.

`agent-auth skill` prints the Skills CLI install command and skill URL;
`agent-auth skill install <dir>` fetches this skill with Git into `<dir>/agent-auth`, refusing an
existing one.

## Contributing fixes

When you verify a bug in this tool or a mismatch between this skill and the tool, fix it in
<https://github.com/alexgorbatchev/agent-auth-cli> with a regression test that fails without the fix, and open a
pull request. Use a minimal sanitized reproduction; keep raw logs, transcripts, credentials, private
endpoints and caller data out of the pull request.

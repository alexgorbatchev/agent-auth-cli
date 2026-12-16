---
name: agent-auth
description: Use when operating agent-auth for native CLI sign-in to check provider authentication status, inspect normalized usage quotas, or run non-blocking OAuth and device-code sign-in flows for codex, claude, agy (antigravity), reMarkable, GitHub CLI (gh) and Atlassian Teamwork Graph CLI (twg), including CLI token management, fleet approvals and remote CLI handoff.
author: alexgorbatchev
metadata:
  created_on: 2026-11-21 07:00
  last_modified: 2026-12-16 06:01
  status: current
---

Read [commands](references/commands.md) for every command, flag, type, default, and environment variable, [providers](references/providers.md) for provider-specific auth flows and JSON schemas, and [generated help queries](references/help.md) when querying help paths.

Set `AGENT=1` for compact `key:value` lines, or add `--json` for versioned JSON envelopes (`schema_version: 1`) across every command and provider.

Check `status` for sign-in. Read `account.identity.kind` and `account.identity.value` when available. A null identity can still mean authenticated. Use `account.credential_type` for decisions and `auth_method` for display. Read the TWG profile from `account.profile` and reserve `workspace` for an actual workspace. On failure, check `error.code`, optional `error.reason`, `retryable` and `hint`. Recheck status before retrying a credential change.

## Install the skill

Run `agent-auth skill install <dir>` to fetch the configured skill and its companion files using Git. It creates missing parent directories, rejects an existing `<dir>/agent-auth`, and prints `installed: <path>` on success. Run `agent-auth help skill install` for argument help.

Check `provider list` for installation (`available`) and independent `supports_usage` and `supports_logout` flags. Unsupported individual requests return `unsupported_operation`. Local commands need no configuration. Without a name, `provider status` and `provider usage` discover supported tools on `PATH` and skip missing binaries. Installed tools without quotas report `unavailable` with empty buckets. Each machine explicitly enables tools for its dashboard and the hub.

For `twg`, check the target machine’s `TWG_SITE` and `TWG_PROFILE`, relay the activation URL and code, then wait. Never request tokens or accept terms for the user. Get explicit approval before sign-out because it removes the profile and all its local tokens.

For `gh`, relay the URL and device code, then wait. Respect the selected machine’s GitHub host and environment token settings. Never request a user token.

For `remarkable`, get explicit consent before replacing credentials. Use a fresh code for each machine, submit through stdin, and never copy device tokens.

## Standard non-blocking sign-in loop

1. Check current status:
   ```sh
   AGENT=1 agent-auth provider status codex --json
   ```
2. Start a session (exits immediately with `session_id`, `auth_url`, optional `user_code`, and `expected_input`):
   ```sh
   AGENT=1 agent-auth provider login codex --json
   ```
3. Relay `auth_url` (and `user_code` when present) plus `expected_input.prompt` to the user.
4. Complete the session:
   - When `expected_input.required` is `false` and the user did not paste a callback URL (e.g., `twg`, `gh` or `codex` device flow or local callback):
     ```sh
     AGENT=1 agent-auth session wait <id> --json
     ```
   - When the user returned an authorization code or callback URL (e.g., `claude`, `agy`, or remote `codex --method oauth`):
     ```sh
     printf '%s' "$USER_INPUT" | AGENT=1 agent-auth session submit <id> --input-stdin --json
     ```
5. Cancel an abandoned session cleanly with `AGENT=1 agent-auth session cancel <id> --json`.

## Web dashboard

Upgrade the hub before upgrading machines so it recognizes the `pairing` method.

Configure only the tools the user wants to share on each machine. Save the selection in `~/.config/agent-auth/config.toml` (under `$XDG_CONFIG_HOME` when absolute) or pass `--config <path>` to `agent-auth dashboard serve`. For example,

```toml
[dashboard]
providers = ["codex", "claude", "gh"]
```

Run `agent-auth dashboard serve` in the foreground. Restart it after edits. Existing dashboards also require opt-in. A missing default file or empty list enables nothing. The machine enforces this selection for checks, actions, session discovery and the hub. Local commands ignore it. Enabled providers share session workers with the CLI.

- Share the access link printed at startup or by `AGENT=1 agent-auth dashboard url`; it carries the token in the URL fragment.
- Check it with `AGENT=1 agent-auth dashboard status --json` (never prints the token).
- Keep the default `--auth token`; `--auth none` is refused unless `--listen` is loopback. Pass `--token-file <path>` to keep the token across restarts and `--public-url <url>` behind a reverse proxy.

See [commands](references/commands.md#dashboard-api) for flags, error codes, and the HTTP API.

## Hub for several machines

`agent-auth dashboard hub --machines <file>` serves one page showing every enrolled machine. Machines connect out to the hub, so they need no inbound port.

1. On each machine, create its token and get its line for the hub's machines file:
   ```sh
   AGENT=1 agent-auth dashboard enroll <name> --token-file <path>
   ```
2. Add each printed `machines_line` to the hub's machines file, or pass each `machine_flag` as `--machine <value>`, and restart the hub.
3. Run the machine's dashboard connected to the hub's connector address:
   ```sh
   agent-auth dashboard serve --hub https://<connector-host> --hub-token-file <path>
   ```

Pass `--display-name "Build worker"` on the machine to provide a human-readable label. It defaults to the enrolled name; labels do not change enrollment or API routing. The hub groups compact host cards into Needs attention and Healthy, sorted by label, with full provider controls available by expanding a host. Healthy host summaries show one check beside the name. Online hosts show badges only for providers needing attention. Expand a host for its enabled, installed tools and select a provider name to see account details.

The hub listens on two addresses: `--listen` for the page and `--connect-listen` for machines. Route only the connector address to machines, without the page's sign-in proxy. Behind an authenticating proxy, run the page with `--auth none --trusted-user-header <header the proxy sets>` so requests that bypass the proxy are refused. Use `agent-auth dashboard probe http://127.0.0.1:<connect port>/health` as a container health check. See [commands](references/commands.md#hub-api) for the hub API and the machine link protocol.

## Fleet sign-in and CLI handoff

For a shared Codex account, use **Sign in** on a signed-out machine in the hub. Review the checked targets before approving the device code. Uncheck **Sign in across fleet** for native sign-in on one machine. Each machine still enables Codex explicitly. The hub keeps the refresh login. An independent sign-in on a machine replaces its managed access.

To manage tokens, use `agent-auth --json token --dashboard-token-file FILE list` with the dashboard administrator file, or pipe an authenticated session cookie directly into `agent-auth --json token --cookie-stdin list`. Set `AGENT_AUTH_URL` to the trusted page origin first. Replace `list` with `create NAME --days 7 --output FILE` (optionally `--group ID` for receive only) or `revoke ID`. Never display the cookie or read the output file into chat. See [token commands](references/commands.md#token-commands).

Use **CLI tokens** to issue a short-lived permission. Keep the secret out of chat and arguments. Use a private file via `AGENT_AUTH_TOKEN_FILE` and the page base URL via `AGENT_AUTH_URL`. With remote control permission, run `agent-auth remote --machine NAME status PROVIDER` to continue a browser session. Omit the machine on a standalone dashboard. With a separate Receive Codex permission for one fleet group, run `agent-auth remote receive --follow` on a signed-out terminal. Revocation stops future renewals. See [remote commands](references/commands.md#remote-commands).

## Exit codes

- `0`: success (`awaiting_input` on `provider login`, `authenticated`, `cancelled`, status/list/logout ok)
- `1`: operational, provider, session-missing/expired, invalid-input, `dashboard_already_running`, or `dashboard_not_running` failure, or a failed `dashboard probe`
- `2`: CLI argument parsing error, including `--auth none` on a non-loopback listener (on `dashboard hub`, without `--trusted-user-header`) and a plain `http://` `--hub` off loopback
- `3`: `session wait` timed out while the session is still active and pending (the current `SessionSnapshot` is printed to stdout)
- `130`: cancelled by signal

Run `agent-auth skill` for the offline canonical skill install command and URL.

---
name: agent-auth
description: Use when operating agent-auth to check provider authentication status, inspect normalized usage quotas, or run non-blocking OAuth and device-code sign-in flows for codex, claude, and agy (antigravity).
author: alexgorbatchev
metadata:
  created_on: 2026-11-21 07:00
  last_modified: 2026-12-08 15:20
  status: current
---

Read [commands](references/commands.md) for every command, flag, type, default, and environment variable, [providers](references/providers.md) for provider-specific auth flows and JSON schemas, and [generated help queries](references/help.md) when querying help paths.

Set `AGENT=1` for compact `key:value` lines, or add `--json` for versioned JSON envelopes (`schema_version: 1`) across every command and provider.

## Install the skill

Run `agent-auth skill install <dir>` to fetch the configured skill and its companion files using Git. It creates missing parent directories, rejects an existing `<dir>/agent-auth`, and prints `installed: <path>` on success. Run `agent-auth help skill install` for argument help.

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
   - When `expected_input.required` is `false` and the user did not paste a callback URL (e.g., `codex` device flow or local callback):
     ```sh
     AGENT=1 agent-auth session wait <id> --json
     ```
   - When the user returned an authorization code or callback URL (e.g., `claude`, `agy`, or remote `codex --method oauth`):
     ```sh
     printf '%s' "$USER_INPUT" | AGENT=1 agent-auth session submit <id> --input-stdin --json
     ```
5. Cancel an abandoned session cleanly with `AGENT=1 agent-auth session cancel <id> --json`.

## Web dashboard

Run `agent-auth dashboard serve` in the foreground (under launchd, systemd, or a container) to give people without terminal access a web page that shows sign-in status for every provider and runs sign-ins and sign-outs. Sign-ins started there are ordinary session workers, so `session list`, `session submit`, and `session cancel` see them, and CLI-started sessions appear on the page.

- Share the access link printed at startup or by `AGENT=1 agent-auth dashboard url`; it carries the token in the URL fragment.
- Check it with `AGENT=1 agent-auth dashboard status --json` (never prints the token).
- Keep the default `--auth token`; `--auth none` is refused unless `--listen` is loopback. Pass `--token-file <path>` to keep the token across restarts and `--public-url <url>` behind a reverse proxy.

See [commands](references/commands.md#dashboard-api) for flags, error codes, and the HTTP API.

## Exit codes

- `0`: success (`awaiting_input` on `provider login`, `authenticated`, `cancelled`, status/list/logout ok)
- `1`: operational, provider, session-missing/expired, invalid-input, `dashboard_already_running`, or `dashboard_not_running` failure
- `2`: CLI argument parsing error, including `--auth none` on a non-loopback listener
- `3`: `session wait` timed out while the session is still active and pending (the current `SessionSnapshot` is printed to stdout)
- `130`: cancelled by signal

Run `agent-auth skill` for the offline canonical skill install command and URL.

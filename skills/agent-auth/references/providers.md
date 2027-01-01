---
created_on: 2026-11-21 07:00
last_modified: 2026-12-31 17:34
status: current
---

## Supported providers

### Cloud and developer tools

AWS lease renewal verifies the original principal, even when an assumed role's session name
changes. Recreate leases that predate principal verification. AWS and Airlift verify the native
credential or profile before committing the import. A failed check restores the previous file if
the import still owns the write.

Run `agent-auth provider status <name>` first. If signed out, use `agent-auth provider login <name>` on that machine. Each tool stores its own credentials. Providers with native multi-account support include an `accounts[]` list (`id`, `account`, `active`) alongside the active or selected top-level `account`. Pass a listed `id` with `--account` to target one operation. `gh`, `gcloud` and `amp` also expose `provider switch <name> <account>` to change the stored active account. `twg`, `aws` and `airlift` store profiles selected by the calling environment (`TWG_PROFILE`, `AWS_PROFILE`, `AIRLIFT_PROFILE`); agent-auth does not change that environment, so their selector targets login, status, logout or usage for one call. AWS and Airlift list saved profiles without marking any active when environment credentials are in use. Single-account providers keep returning only the top-level account. Fleet sync refuses a source with more than one native account because it cannot tell which credential to export.

Except for AWS (`aws logout` plus leased credential cleanup) Airlift (`airlift logout` clearing the saved profile token locally without revoking fleet-shared tokens) and android-fleet (`android-fleet logout --local`, which leaves the shared sign-in valid), these providers support status and sign-in only; use the native CLI for sign-out.

| Provider | How to finish | What status checks |
| --- | --- | --- |
| Google Workspace (`gws`) | Approve access. If the local page fails to load, submit its full callback URL. | `gws auth status` validates the grant. |
| Google Cloud (`gcloud`) | Submit Google's verification code. | Every credentialed CLI account from `gcloud auth list --format=json`, with the active one marked; `--account` targets one and `provider switch gcloud <email>` runs `gcloud config set account`. `provider login gcloud --account <email>` re-authenticates that account with `gcloud auth login --force`. Application Default Credentials are separate. |
| Docker Hub (`docker`) | Enter the device code on Docker Hub and wait. | The username from `docker info` or the configured credential helper's registry list. The Docker engine must be reachable. |
| npm (`npm`) | Open the web login link and wait. | `npm whoami` against the public npm registry. Private registries are outside this flow. |
| Vercel (`vercel`) | Check the device code in the browser and wait. | `vercel whoami`. A fleet lease can lapse for about a minute at each token expiry, because the Vercel CLI renews a token only after it expires. |
| Amp (`amp`) | Check the device code in the browser and wait. | Every saved account in `amp account list --json` with the active one marked; `provider switch amp <account>` passes the native user ID to `amp account switch` when available. A unique email address remains a valid selector. Account-scoped login is refused because Amp adds the account chosen in the browser. Fleet sync requires a single active native account and a file-backed API key whose fingerprint matches its native ID. Both machines must use the same Amp server. OAuth sign-ins stay in the local native store. |
| Fly.io (`fly`) | Submit the one-time code from Fly.io. | `fly auth whoami`. **Signing in clears saved WireGuard peers and other per-login settings.** Fly.io ends a sign-in after 30 days; copies made by fleet sync end on the same day. |
| AWS (`aws`) | Submit the authorization code from `aws login --remote` (defaults to `us-east-1` when no region is configured). | `aws sts get-caller-identity --output json`, plus the `aws login` cache's `idToken` `iat` (or fleet lease expiry) against AWS's 12-hour sign-in session ceiling. Sessions older than 12 hours report `unauthenticated` with `session_expired` and are refused for fleet leasing. Profiles in both the AWS config and shared credentials files are listed. `--account <profile>` sets `AWS_PROFILE` and `AWS_DEFAULT_PROFILE` for that call. Respects `AWS_DEFAULT_PROFILE`, `AWS_PROFILE`, `AWS_CONFIG_FILE`, `AWS_SHARED_CREDENTIALS_FILE`, and `AWS_LOGIN_CACHE_DIRECTORY`. Environment credential overrides such as `AWS_ACCESS_KEY_ID` block targeted status, login, and logout. Named profiles leave the fleet-managed default login in place. Fleet export leases only unexpired cached credentials that match the native CLI’s selected credentials. A new lease requires the target to select the default profile in its standard credentials file, without environment credentials. |
| Airlift (`airlift`) | Check the device code in the browser (`airlift login --no-browser`) and wait. | `AGENT=1 airlift whoami` reports the authenticated email, host, profile, and organization. Profiles in Airlift's config are listed; `--account <profile>` runs status, login, logout or usage with `AIRLIFT_PROFILE` set for that call. Respects `AIRLIFT_API_URL`, `AIRLIFT_PROFILE`, and `AIRLIFT_CONFIG`; refuses login and logout while `AIRLIFT_TOKEN` is set. Supports `provider logout airlift` (local token removal without server revocation) and portable **Sync to fleet…** (copies the active profile's `api_url`, `token`, and `org` while preserving target TLS settings and other profiles). Sync refuses target overrides that choose a different profile, API URL or organization, or force an environment token. |
| android-fleet (`android-fleet`) | Check the device code in the browser (`android-fleet login --no-browser`) and wait. | `AGENT=1 android-fleet whoami` (0.1.1 or newer) reports the name the owner approved, shown as the profile, and the server's host. A machine that never signed in needs `ANDROID_FLEET_URL`; refuses login and logout while `ANDROID_FLEET_TOKEN` is set. Portable **Sync to fleet…** copies the sign-in for borrowing phones, never the one with which a machine offers phones. |

For Google Workspace, configure the OAuth client with `gws auth setup` first. The default request is read-only access to Gmail, Calendar and Drive. Set `AGENT_AUTH_GWS_SCOPES` on the target machine to replace that request with a comma-separated list of Google scope URLs. The native CLI adds its identity scopes. To request the Drive file scope instead of the default service scopes, run

```sh
AGENT_AUTH_GWS_SCOPES=https://www.googleapis.com/auth/drive.file agent-auth provider login gws
```

Google Cloud, Docker Hub and Amp report the saved account selection. That does not establish that a remote API still accepts the credential. Check the target account before signing in again. Environment credentials can override saved accounts and block interactive sign-in.

### `twg`

Use the official [Atlassian Teamwork Graph CLI](https://developer.atlassian.com/cloud/twg-cli/getting-started/installation/) (`twg`, tested against 1.6.0). Complete any first-run terms prompt directly with Atlassian. For a first login, set `TWG_SITE` to the site hostname on the target machine. To select an existing profile, set `TWG_PROFILE` to its name or `default`. Leave it unset when no profile exists.

```sh
export TWG_SITE=example.atlassian.net
agent-auth provider status twg
agent-auth provider login twg
# After approval, replace SESSION_ID with the ID printed by login.
agent-auth session wait SESSION_ID
```

Share the activation URL and code with the user. Confirm the code only on `auth.atlassian.com`. The worker declines browser launch in a private terminal and checks `twg whoami` after approval. It reports email or account ID, the requested site as `host` and the requested profile as `profile`. If TWG asks for a site, set `TWG_SITE` and retry. Quotas are unavailable. Each machine keeps its own credentials. To use hosted access, ensure `twg` is installed and listed in `dashboard.providers` and set the selectors in that machine’s service environment before restarting.

`agent-auth provider status twg` lists stored profiles from `twg auth profile list` (`work`, `personal`, and so on) and marks the selected profile active. With only `TWG_SITE` set, a profile is marked active and reported as `account.profile` if exactly one stored profile matches both the site and the verified identity. With neither selector set, it marks the saved default. Use `--account <profile>` on status, logout or usage to target that profile for one call. `provider login twg --account <existing>` refreshes it with `--profile` and `--force`; a new safe name creates a profile with `--new-profile`. **Signing out removes the selected TWG profile and all its local tokens.** Confirm the target with the user first. With `TWG_SITE` set, choose the profile explicitly from `twg auth profile list` using `TWG_PROFILE` or `--account` before running `agent-auth provider logout twg`. Without either selector, TWG uses its default profile. Login and logout refuse to change saved credentials while `TWG_TOKEN` or `TWG_OAUTH_ACCESS_TOKEN` is set.

### `gh`

Run `agent-auth provider status gh` for the host's stored accounts. The result includes the active `account` and `accounts[]` for every stored login, each with `id` (the login), `account.host`, `account.login` and `account.auth_method` (GitHub CLI or environment token). Status uses `gh auth status --json hosts --no-refresh`. No account means signed out. Invalid credentials, connectivity problems and unsupported CLI versions return errors. Set `GH_HOST` on the target machine to select a host explicitly. Otherwise the sole reported host or `github.com` is used for status. Native configuration, including `GH_CONFIG_DIR`, and token environment variables remain in effect.

Run `agent-auth provider login gh` to start device authorization. Give the user the verification URL and one-time code, then call `agent-auth session wait <id>`. Enter the code on GitHub only. The worker runs `gh auth login --web --skip-ssh-key` without a terminal or Git protocol override and verifies the active account on the challenge host. Add another account by running the same login again and approving a different GitHub account. `provider switch gh <login>` runs `gh auth switch --hostname <host> --user <login>`; `provider login gh --account <login>` switches to that stored login first and re-authenticates it, and the session records `target_account`. If targeted login fails or is cancelled, the worker restores the prior selection when the account selected by the sign-in is still active and reports an error if restoration fails. The sign-in can select the target account at startup or the identity GitHub CLI reports approving. GitHub and Issue Tracker sign-ins on the same runtime wait for earlier sign-ins to finish or roll back, up to the startup timeout. Explicit GitHub switches also wait for that native selection to settle. If the active credential is rejected, the dashboard still lists stored accounts for switching. Switching away from a fleet-leased GitHub account keeps its lease. Renewal verifies the incoming credential belongs to the original host and account and checks ownership again before changing it. If restoring the selected account fails, a later renewal retries the restore. A controlling environment token must be unset before interactive login. The broker never requests a token or offers usage and logout for this provider.

From GitHub CLI 2.108.0, new sign-ins expire and `gh` renews them on the machine that signed in. **Lease to fleet…** delivers only the access token and delivers each renewed one, so targets can lose access for about a minute at a renewal. On a leased machine, do not run plain `gh auth logout`: it revokes the token for the source and every other target. Use `gh auth logout --no-revoke`, or sign in again through agent-auth to end the lease. Agent-auth sign-in and switching share the runtime lock with renewals. An explicit switch supersedes any pending account restoration.

### `issue-tracker`

Discovery requires both `issue-tracker` and `gh`. An explicit binary override selects `gh` directly. Check `agent-auth provider status issue-tracker` on the target machine. It verifies the GitHub.com login and the exact `project` scope without reading tickets. A stored token with only `read:project` reports `unauthenticated` with reason `access_denied`.

Use the same agent mode as the intended Issue Tracker command. In `$XDG_CONFIG_HOME/issue-tracker/config.toml` (default `~/.config/issue-tracker/config.toml`), `account` selects a stored login. In agent mode a nonempty `agent_account` takes priority. A named account ignores `GH_TOKEN` and `GITHUB_TOKEN`. Otherwise GitHub CLI selects the active account, including environment credentials. The dashboard rechecks Issue Tracker after switching the active GitHub account.

Run `agent-auth provider login issue-tracker` to request device approval. This refreshes the active GitHub credential or signs in for the first time. Approval must use the intended account. On `credential_conflict`, have the user select that account with `gh auth switch` or update the controlling environment token on the target. Never ask for the token. Wait for verification before reporting success. Usage, logout and fleet sync are unsupported.

### `remarkable`

Run `agent-auth provider status remarkable` on the target machine. Missing or rejected credentials give `unauthenticated`. Cloud failures are errors. To pair, run `agent-auth provider login remarkable` (method `pairing`), open [the pairing page](https://my.remarkable.com/device/desktop/connect), and submit the eight-character code via `agent-auth session submit <id> --input-stdin` or the masked dashboard field. **Submitting replaces existing credentials on that machine.** Obtain explicit consent before re-pairing. The native CLI accepts the code only as a process argument, briefly visible to local process inspection. It selects credentials using `REMARKABLE_CONFIG`, its XDG configuration or `~/.rmapi`. The worker verifies cloud access with `remarkable auth status` after pairing. If verification fails, check status before pairing again. Never transfer device tokens between machines. Usage and logout are unsupported.

### `opencode`

OpenCode 2.x (`opencode` on `PATH`) stores credentials in its own database. agent-auth manages only the `opencode` integration through `opencode auth` and `opencode api`; other providers configured inside OpenCode are outside this flow. Every invocation uses `--standalone`, runs inside the browser-blocking sandbox from an empty working directory, applies timeouts, and terminates its process group (including private server children). OpenCode 1.x returns a compatibility error instead of reading legacy storage.

- **Default method:** `device` (`opencode auth login opencode --method device --standalone`).
- **Supported methods:** `device`, `api_key` (native command `--method key`).
- **`device` flow:** Captures the device URL and user code, returns `expected_input.kind = "none"` with `required = false`, keeps the worker alive, and verifies a stored OAuth credential before success. Check the code on OpenCode's URL and finish with `session wait <id>`.
- **`api_key` flow:** Starts a PTY login, waits until the password prompt is live with echo disabled, returns `auth_url` for the OpenCode console (`https://opencode.ai/console`) and `expected_input.kind = "secret"` with `required = true`. The user creates a key in the console and submits it through `session submit <id> --input-stdin`, MCP `session_submit`, or the masked dashboard field. The key is never accepted through `--input`, never placed in argv or environment variables, never stored in session metadata or logs, and is scrubbed from any captured output or error. Empty values and control characters are rejected without echo while the session stays pending; one key is accepted per session, duplicate submissions are refused, and status must confirm a stored API-key credential.
- **Status:** parses `opencode auth list --format json --standalone`. The active stored OAuth or API-key credential is reported first using `credential_type` `oauth` or `api_key`; an email-shaped credential label becomes the email identity. Without a stored credential, an `OPENCODE_API_KEY` environment connection reports `environment_token`. A connection with `needs_auth` reports `unauthenticated` with `error.reason = "credentials_rejected"` and the provider's reason.
- **Usage:** `opencode api --standalone GET /api/experimental/usage/limits` maps OpenCode Go rolling, weekly and monthly meters to `5-hour`, `weekly` and `monthly` buckets with reset times; a rate-limited meter reports `used_fraction = 1` and `remaining_fraction = 0`. Console budgets become labeled spend buckets with fractions from spent and limit. Null or missing workspace data yields `unavailable` with no buckets.
- **Logout:** resolves the active stored credential ID and runs `opencode auth logout opencode <id> --standalone`, leaving other accounts and environment credentials untouched. Environment-only sign-out returns `credential_conflict`; signed-out logout returns `invalid_input`.

### `codex`

For fleet sign-in, the hub uses a fresh, isolated device login per approval. It needs a compatible Codex executable (container version 0.177.3). The hub keeps native refresh credentials and sends short-lived ChatGPT access only to selected signed-out machines or a CLI with that group’s handoff token. Targets must use file storage in their Codex home. A managed login uses the external token format with an empty refresh token. After installation the target checks the account with Codex. Never copy an existing native credential file. Local sign-out or independent replacement stops renewal. A disconnected target can use its current access until expiry.
- **Default method:** `device` (`chatgptDeviceCode` via `codex app-server --stdio`).
- **Supported methods:** `device`, `oauth`.
- **Browser policy:** Never invokes `codex login`; `codex app-server --stdio` never launches a browser.
- **`device` flow:** Returns `auth_url` (`https://auth.openai.com/codex/device`) and `user_code` with `expected_input.kind = "none"` and `required = false`. User approves in browser; agent calls `session wait <id>`.
- **`oauth` flow:** Starts Codex's local callback listener (`127.0.0.1:1455`) via `account/login/start` (`type: "chatgpt"`), returning `auth_url` with `expected_input.kind = "callback_url_optional"` and `required = false`. Same-machine browsers hit the listener directly (`session wait`); remote browsers can paste the final `http://127.0.0.1:1455/auth/callback?...` URL into `session submit` for validated local replay.
- **Status / usage / logout:** `account/read` returns `email`, `plan`, `workspace`, and `auth_method`; `provider usage` calls `account/rateLimits/read` (`excludeResetCreditDetails: true`) and normalizes each window's `usedPercent` and `resetsAt` into `buckets`; logout runs `codex logout`.

### `claude`
- **Default method:** `oauth` (`claude auth login`).
- **Supported methods:** `oauth`.
- **Browser policy:** Runs with a no-op `BROWSER` executable and `PATH` shims so no browser opens.
- **`oauth` flow:** Captures the manual authorization URL (`expected_input.kind = "code_or_url"`, `required = true`). User pastes either the full `<code>#<state>` string shown on the authorization page or the full address of that landing page; agent submits it via `session submit <id> --input-stdin`. A landing-page address is converted to `<code>#<state>` from its `code` and `state` query arguments before it reaches Claude Code's stdin. An address whose `state` differs from the session's authorization URL, or that lacks a `code` or `state`, is rejected with `invalid_input` without repeating the input, and the session stays in `awaiting_input` for a corrected submission.
- **Status / usage / logout:** `claude auth status` (JSON), `provider usage` sends `get_usage` (`skip_behaviors: true`) over `claude -p --input-format stream-json --output-format stream-json --verbose --no-session-persistence --setting-sources ""`, and `claude auth logout`.

### `agy` (alias: `antigravity`)
- **Aliases:** `antigravity` resolves to canonical provider `agy` on all commands (`provider status`, `provider usage`, `provider login`, `provider logout`).
- **Default method:** `oauth` (`agy acp --login`).
- **Supported methods:** `oauth`.
- **Browser policy:** `agy acp --login` is headless ACP terminal auth; `provider status` and `provider usage` run `agy usage --json` inside the browser-blocking sandbox and immediately terminate the child if unauthenticated prompts appear.
- **`oauth` flow:** Keeps stdin open, returns the Google OAuth URL (`expected_input.kind = "code_or_url"`, `required = true`). User pastes either the authorization code or the full landing URL (`https://antigravity.google/oauth-callback?...`).
- **Status / usage / logout:** `agy usage --json` returns normalized `buckets` (`id`, `group`, `label`, `window`, `used_fraction`, `remaining_fraction`, `reset_time`) when authenticated. `provider logout` starts `agy acp`, sends ACP `initialize`, and calls ACP `logout` when the response lists `agentCapabilities.auth.logout`; `agy -p /logout` is refused by agy because it clears stored credentials. An agy whose ACP server lacks `auth.logout` returns `unsupported_operation`, and an ACP error returns `provider_failed`.

## Output and error contracts

An authenticated account can have a null `identity`, for example after reMarkable pairing or an Antigravity usage probe. When present, `identity.kind` is `email`, `login` or `account_id` and `identity.value` is the identifier. TWG prefers email and falls back to account ID.

The session `method` identifies the flow (`device`, `oauth`, `pairing` or `api_key`). `expected_input.kind` is `none`, `code`, `code_or_url`, `callback_url_optional` or `secret`; `secret` is required, masked in the dashboard, and submitted only through stdin, MCP input, or the dashboard field. The account’s `credential_type` is `oauth`, `api_key`, `environment_token`, `stored_token`, `device_pairing` or `unknown`. An Antigravity login reports OAuth, while a later usage probe leaves the type unknown. Treat `auth_method` as a display label. Use `host` for the service, `profile` for the requested TWG profile and `workspace` for the organization or workspace.

For `provider_failed`, read the optional `error.reason` before choosing a recovery step. Older workers may omit it and the new account fields.

| Reason | Next step |
| --- | --- |
| `access_denied` | Stop and respect the decision. |
| `code_expired`, `credentials_rejected` | Check status. Request fresh authorization if needed. |
| `credential_conflict`, `configuration` | Resolve the credential override, locked store or target settings. |
| `unreachable` | Retry the check later. |
| `invalid_response`, `launch_failed` | Check the CLI installation and version. |
| `verification_failed`, `authorization_failed`, `command_failed` | Check status before repeating an operation that could change credentials. |

Only `unreachable` sets `retryable` for these provider failures. A retry flag never authorizes replacing credentials. Compact output uses `identity_kind` (`unknown` if absent), optional `identity`, `credential_type`, optional `profile`, `error_code`, optional `error_reason` and `retryable`.

- All `--json` success outputs include `"schema_version": 1`.
- `SessionSnapshot` fields: `schema_version`, `session_id`, `provider`, `method`, `status`, `auth_url`, `user_code`, `expected_input`, `account`, `expires_at`, `error`.
- Failure output in `--json` mode writes `{"schema_version":1,"error":{"code":...,"reason":...,"message":...,"retryable":...,"hint":...}}` to stderr.
- Home directory paths printed to stdout or stderr are folded to `~` using whole-segment matching.
- Submit codes, callbacks and secrets through stdin. Local workers use private sockets. Remote submissions use the authenticated dashboard API and, for hub requests, the machine connection. Never pass engine API keys through `--input`, argv, environment variables, session metadata, or logs; never persist or log submitted values.

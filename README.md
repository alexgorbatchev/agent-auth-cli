`agent-auth` lets agents and developers start a CLI sign-in, hand the approval link to a user and finish later. It returns consistent results across 18 providers and keeps the local browser closed.

Check `provider list` for installation (`available`) and independent `supports_usage` and `supports_logout` flags. Unsupported individual requests return `unsupported_operation`. Local commands need no configuration. Without a name, `provider status` and `provider usage` discover supported tools on `PATH` and skip missing binaries. Installed tools without quotas report `unavailable` with empty buckets. Hosted dashboards require a [per-machine provider list](#web-dashboard).

# What It Does

- **[SSH keys](#ssh-keys)** groups matching identities across machines. Enter a passphrase once to unlock the selected agents and retry individual failures.
- **Non-blocking sign-in:** Starts authentication, returns the authorization URL (and one-time user code when supported), and exits immediately so agent tool calls never hang.
- **No automatic browser launch:** Suppresses browser openers and uses headless native login paths so authentication works safely on local workstations, SSH hosts, and containers.
- **Consistent interface:** Uses the same commands, session lifecycle, exit codes, and structured output across all 18 providers.
- **Device-code first:** Defaults to device-code authentication whenever a provider supports it (`codex`, `gh`, `issue-tracker`, `twg`, `opencode`, `docker`, `vercel`, `amp`, `airlift` and `android-fleet`), while also supporting interactive OAuth code, API-key or callback-URL submission.
- **Live status, usage, and cleanup:** Reports provider login status and normalized rate-limit quotas where supported, auto-expires abandoned sessions after their TTL, and terminates child process groups cleanly on completion or cancellation.

# How It Works

- Check whether a provider is already signed in with `agent-auth provider status`, or inspect normalized rate-limit usage across installed providers with `agent-auth provider usage`.
- Start a login session with `agent-auth provider login <name>`; the command prints the `session_id`, `auth_url`, optional `user_code`, and expected user action, then exits immediately.
- Open the printed URL in your browser and complete sign-in.
- Finish authentication with `agent-auth session wait <id>` (for device-code or automatic local callbacks) or `agent-auth session submit <id> --input-stdin` (for providers that return a code or landing URL).

# How it Really Works

- `agent-auth provider login` spawns a short-lived detached worker process for that single session and creates a private `0600` Unix domain socket and metadata file in a `0700` per-user runtime directory (`$AGENT_AUTH_RUNTIME_DIR`, `$XDG_RUNTIME_DIR/agent-auth` on Linux, or `/tmp/agent-auth-<uid>`). No permanent system daemon is installed.
- Native sign-ins use the provider’s own storage. Codex fleet sign-in also writes short-lived access to each selected machine’s native store. Submitted codes and callback URLs stay out of logs and persistent state.
- For `codex`, `agent-auth` speaks JSON-RPC to `codex app-server --stdio` (`chatgptDeviceCode` by default, or `chatgpt` with `--method oauth`, strictly validating loopback `http://127.0.0.1:<port>/auth/callback` URLs before replaying them locally, and reading rate limits via `account/rateLimits/read`).
- For `claude`, `agent-auth` runs `claude auth login` with a no-op `BROWSER` opener so no browser opens, captures the manual OAuth URL, and delivers the pasted code over stdin (a pasted landing-page address is turned into `code#state` from its query arguments after its `state` is checked against the session); `provider status` reads `claude auth status`, and `provider usage` queries `get_usage` (`skip_behaviors: true`) over Claude's `stream-json` control channel.
- For `agy` (also accepted as `antigravity`), `agent-auth` runs `agy acp --login` with stdin held open until the code or callback URL is submitted; `provider status` probes `agy usage --json` inside a browser-blocked environment, aborts immediately if `agy` prompts for login, and returns parsed quota buckets when authenticated; `provider logout` signs out through the `logout` method of `agy acp`.
- For `opencode`, `agent-auth` drives OpenCode 2.x only through its `--standalone` CLI and local API. Every call runs in an empty working directory with browser openers blocked and its entire process group is cleaned up afterwards. Device sign-in is the default; `--method api_key` opens a private terminal, waits until OpenCode’s API-key prompt has echo disabled, accepts one key without putting it in arguments, environment variables, metadata or logs, and verifies the stored credential before reporting success. Status reports the active stored OAuth or API-key credential before `OPENCODE_API_KEY`; usage maps OpenCode Go meters and Console budgets; logout removes only the active stored credential.
- Every session enforces a hard TTL (default 900 seconds). When a session completes, is cancelled, or expires, the worker terminates its child process group and removes its socket, metadata, and temporary shims.
- Standard output carries results and standard error carries diagnostics. Set `AGENT=1` (or `true`/`yes`) for compact `key:value` lines, or pass `--json` for versioned JSON envelopes (`schema_version: 1`). Home paths are folded to `~` when printed.
- Exit codes are `0` for success, `1` for operational or provider failures, `2` for invalid arguments, `3` when `session wait` times out while login is still pending, and `130` for cancellation.

## Reading sign-in results

Use `status` to decide whether a tool is signed in. In JSON, `account.identity` gives the kind and value of the identifier, for example `{"kind":"login","value":"octo"}`. A paired reMarkable reports `authenticated` with a null identity. The device can reach the cloud even though the CLI supplies no account name.

Use `account.credential_type` for automation and `account.auth_method` for display. The session’s `method` describes the sign-in flow. For example, GitHub device authorization can leave a stored token. TWG reports the selected profile in `account.profile`. Integrations that read it from `account.workspace` should switch to the new field.

Providers whose native CLI stores several accounts (`gh`, `gcloud`, `amp`, `twg`, `aws` and `airlift`) include `accounts[]` in status, each with an opaque `id`, `account`, and `active`. The top-level `account` stays the active or selected account. Pass a listed `id` with `--account` on status, login, logout or usage to target that account for one operation. `provider switch <name> <account>` changes the stored active account for `gh`, `gcloud` and `amp`; the other three store profiles selected by their own environment variables, which agent-auth does not modify. Login sessions record the target selector as `target_account` when one was supplied. Single-account providers keep their existing shape, and fleet credential sync requires a single verified active account for providers that expose account lists.

AWS fleet sync leases login cache credentials that match the source's native CLI selection. The hub renews the original AWS principal. Recreate AWS leases created before principal verification to resume renewal. The target must start with its default profile and standard credentials file, with no environment credentials. The target verifies the delivered credential before committing the change. Airlift sync verifies the imported profile and server before committing. A conflicting target profile, server, organization or environment token blocks the copy. Amp sync accepts a file-backed API key when the native account ID confirms the key and the source and target use the same Amp server. Amp OAuth sign-ins stay in the native store on each machine.

For a `provider_failed` error, use `error.reason` and `error.retryable` to decide what to do next. Check status before repeating an operation that could have changed credentials. The [output reference](skills/agent-auth/references/providers.md#output-and-error-contracts) lists the values shared by the CLI, dashboard and hub.

# Installation

Download the prebuilt archive for your platform from the [latest release](https://github.com/alexgorbatchev/agent-auth-cli/releases/latest), replacing `X.X.X` with the version shown on that page.

```sh
# macOS (Apple Silicon)
curl -sSL https://github.com/alexgorbatchev/agent-auth-cli/releases/latest/download/agent-auth_X.X.X_darwin_arm64.tar.gz \
  | tar -xz -C ~/.local/bin agent-auth
agent-auth --version
```

# Setup

- [Google Workspace, Google Cloud, Docker Hub, npm, Vercel, Amp, Fly.io, AWS, Airlift and android-fleet](#cloud-and-developer-tools) use their respective CLI binaries on `PATH`.
- [Atlassian Teamwork Graph CLI](#atlassian-teamwork-graph-cli) (`twg` on `PATH`) for device login, account verification and profile removal.
- [GitHub CLI](https://cli.github.com/) (`gh` on `PATH`) with support for `auth status --active --json hosts --no-refresh` and device login.
- [Issue Tracker CLI](#issue-tracker-cli) needs both `issue-tracker` and `gh` on `PATH`.
- reMarkable CLI (`remarkable` on `PATH`) — required for cloud status and device pairing.
- [Codex CLI](https://developers.openai.com/codex/cli) (`codex` on `PATH`) — required for `codex` provider status, logout, device-code login, and OAuth login.
- [Claude Code](https://code.claude.com/docs/en/quickstart) (`claude` on `PATH`) — required for `claude` provider status, logout, and OAuth login.
- [Antigravity CLI](https://antigravity.google/docs/cli/reference) (`agy` on `PATH`) — required for `agy` / `antigravity` provider status and ACP OAuth login.
- [OpenCode](https://opencode.ai/) 2.x (`opencode` on `PATH`) — required for the `opencode` provider. Other providers configured inside OpenCode are separate.

# Quick Start

```sh
# Check sign-in status and rate-limit usage across installed providers
agent-auth provider status
agent-auth provider usage

# Start a non-blocking Codex device-code login
agent-auth provider login codex

# After approving in your browser, wait for completion
agent-auth session wait <id>

# Start a Claude login and submit the code shown on the callback page, or that page's full address
agent-auth provider login claude
agent-auth session submit <id> --input '<code>#<state>'
```

Sample Output:

```text
[PENDING] Session a1b2c3d4e5f60718 (codex, device): awaiting_input
  Auth URL:  https://auth.openai.com/codex/device
  User Code: ABCD-EFGH
  Next:      Open the URL, sign in, and enter the one-time code. Then call `agent-auth session wait <id>`.
  Expires:   2026-11-21T15:15:00Z
```

## Atlassian Teamwork Graph CLI

Use the official [Atlassian Teamwork Graph CLI](https://developer.atlassian.com/cloud/twg-cli/getting-started/installation/) (`twg`, tested against 1.6.0). Complete any first-run terms prompt directly with Atlassian. For a first login, set `TWG_SITE` to the site hostname on the target machine. To select an existing profile, set `TWG_PROFILE` to its name or `default`. Leave it unset when no profile exists.

```sh
export TWG_SITE=example.atlassian.net
agent-auth provider status twg
agent-auth provider login twg
# After approval, replace SESSION_ID with the ID printed by login.
agent-auth session wait SESSION_ID
```

Share the activation URL and code with the user. Confirm the code only on `auth.atlassian.com`. The worker declines browser launch in a private terminal and checks `twg whoami` after approval. It reports email or account ID, the requested site as `host` and the requested profile as `profile`. If TWG asks for a site, set `TWG_SITE` and retry. Quotas are unavailable. Each machine keeps its own credentials. To use hosted access, ensure `twg` is installed and listed in `dashboard.providers` and set the selectors in that machine’s service environment before restarting.

`agent-auth provider status twg` lists stored profiles and marks the selected profile active. With only `TWG_SITE` set, a profile is marked active and reported as `account.profile` if exactly one stored profile matches both the site and the verified identity. With neither selector set, it marks the saved default. Use `--account <profile>` on status, logout or usage to target that profile for one call. `provider login twg --account <existing>` refreshes it; a new safe name creates a profile with `--new-profile`. **Signing out removes the selected TWG profile and all its local tokens.** Confirm the target with the user first. With `TWG_SITE` set, choose the profile explicitly from `twg auth profile list` using `TWG_PROFILE` or `--account` before running `agent-auth provider logout twg`. Without either selector, TWG uses its default profile. Login and logout refuse to change saved credentials while `TWG_TOKEN` or `TWG_OAUTH_ACCESS_TOKEN` is set.

## GitHub CLI

Run `agent-auth provider status gh` for the host's stored accounts. The result includes the active `account` and an `accounts[]` entry for every stored login, each with its login selector, host and credential type. Status uses `gh auth status --json hosts --no-refresh`. No account means signed out. Invalid credentials, connectivity problems and unsupported CLI versions return errors. Set `GH_HOST` on the target machine to select a host explicitly. Otherwise the sole reported host or `github.com` is used for status. Native configuration, including `GH_CONFIG_DIR`, and token environment variables remain in effect.

Run `agent-auth provider login gh` to start device authorization. Give the user the verification URL and one-time code, then call `agent-auth session wait <id>`. Enter the code on GitHub only. The worker runs `gh auth login --web --skip-ssh-key` without a terminal or Git protocol override and verifies the active account on the challenge host. Approve a different GitHub account to add another stored login. `provider switch gh <login>` selects the active login, and `provider login gh --account <login>` switches to and re-authenticates it. A controlling environment token must be unset on the target machine before interactive login. The broker never requests a token or offers usage and logout for this provider.

In the fleet dashboard, the GitHub lease dialog shows the source account and host. The hub refuses delivery if the source no longer verifies as that account. Use **Close and check all machines**, then reopen the dialog to confirm the current account. If a source machine runs an older version that cannot report the leased account, update agent-auth on that machine before retrying. If a target cannot confirm delivery, the hub checks the lease when both machines are online. A target can hold one GitHub fleet lease alongside its other native sign-ins. On a leased machine, use `agent-auth provider login gh` to replace the leased account's sign-in under the same runtime lock used by renewals.

## Issue Tracker CLI

Run `agent-auth provider status issue-tracker` to check the GitHub.com account Issue Tracker uses. A regular GitHub sign-in can lack the `project` scope needed to update boards. The check requires that exact scope. It does not read issues or test access to any particular board.

Run `agent-auth provider login issue-tracker` to grant access. Enter the device code on GitHub, then run `agent-auth session wait <id>` with the returned session ID. This refreshes the active GitHub CLI login or creates one on first use. The worker verifies the account and scope after approval.

Issue Tracker can select a stored login with `account` in its configuration or `ISSUE_TRACKER_ACCOUNT`. In agent mode, `agent_account` or `ISSUE_TRACKER_AGENT_ACCOUNT` takes priority. Environment settings override their corresponding file settings. If a different login is active, select the intended account with `gh auth switch --hostname github.com --user <login>` before refreshing. When Issue Tracker follows the active account, switching accounts in the dashboard rechecks Issue Tracker. Without a named account, an environment token can control GitHub CLI. Update or unset it on the target machine before signing in.

## reMarkable

Run `agent-auth provider status remarkable` on the target machine. Missing or rejected credentials give `unauthenticated`. Cloud failures are errors.

To pair, run `agent-auth provider login remarkable` (method `pairing`), open [the pairing page](https://my.remarkable.com/device/desktop/connect), and submit the eight-character code via `agent-auth session submit <id> --input-stdin` or the masked dashboard field. **Submitting replaces existing credentials on that machine.** Obtain explicit consent before re-pairing.

The native CLI accepts the code only as a process argument, briefly visible to local process inspection. It selects credentials using `REMARKABLE_CONFIG`, its XDG configuration or `~/.rmapi`. The worker verifies cloud access with `remarkable auth status` after pairing. If verification fails, check status before pairing again. Never transfer device tokens between machines. Usage and logout are unsupported.

## OpenCode

Use OpenCode 2.x (`opencode` on `PATH`). agent-auth manages only OpenCode's own `opencode` integration; OpenAI, Anthropic, Google, Copilot, custom providers and their credentials stay outside this flow.

Run `agent-auth provider status opencode` to inspect the active stored OAuth or API-key credential. Status falls back to an `OPENCODE_API_KEY` environment connection when no stored credential exists. A stored connection that needs re-authentication reports `unauthenticated` with OpenCode's reason. Email-shaped credential labels appear as the account identity.

```sh
agent-auth provider status opencode
agent-auth provider login opencode
# Share the device URL and code, then wait for approval.
agent-auth session wait SESSION_ID

# Or sign in with an API key created in https://opencode.ai/console.
agent-auth provider login opencode --method api_key
printf '%s' "$OPENCODE_KEY" | agent-auth session submit SESSION_ID --input-stdin
```

For API-key sign-in, send the key only through stdin or a masked dashboard field. agent-auth rejects empty values and control characters without echoing them, accepts one key per session, and verifies the stored credential after OpenCode exits. The key is never written to arguments, environment variables, session metadata, logs or errors. Usage uses OpenCode's local usage endpoint and maps OpenCode Go's 5-hour, weekly and monthly meters plus labeled Console spend budgets. `agent-auth provider logout opencode` removes only the active stored credential; environment-only sign-in returns `credential_conflict` and signed-out logout is refused. OpenCode 1.x is rejected with a compatibility error rather than reading legacy storage.

## Cloud and developer tools

Run `agent-auth provider status <name>` first. If signed out, use `agent-auth provider login <name>` on that machine. Each tool stores its own credentials. The first seven providers support status and sign-in only (use their native CLI for sign-out); AWS, Airlift, android-fleet and OpenCode also support sign-out.

| Provider | How to finish | What status checks |
| --- | --- | --- |
| Google Workspace (`gws`) | Approve access. If the local page fails to load, submit its full callback URL. | `gws auth status` validates the grant. |
| Google Cloud (`gcloud`) | Submit Google's verification code. | The active CLI account from `gcloud auth list`. Application Default Credentials are separate. |
| Docker Hub (`docker`) | Enter the device code on Docker Hub and wait. | The username from `docker info` or the configured credential helper's registry list. The Docker engine must be reachable. |
| npm (`npm`) | Open the web login link and wait. | `npm whoami` against the public npm registry. Private registries are outside this flow. |
| Vercel (`vercel`) | Check the device code in the browser and wait. | `vercel whoami`. |
| Amp (`amp`) | Check the device code in the browser and wait. | The selected account in `amp account list --json`. |
| Fly.io (`fly`) | Submit the one-time code from Fly.io. | `fly auth whoami`. **Signing in clears saved WireGuard peers and other per-login settings.** |
| AWS (`aws`) | Submit the authorization code from `aws login --remote` (defaults to `us-east-1` when no region is configured). | `aws sts get-caller-identity --output json`. Lists profiles from AWS config and shared credentials files. Named sign-ins and sign-outs preserve the fleet-managed default profile. Environment credentials block account-targeted status and sign-in. |
| Airlift (`airlift`) | Check the device code in the browser (`airlift login --no-browser`) and wait. | `AGENT=1 airlift whoami`. Respects `AIRLIFT_API_URL`, `AIRLIFT_PROFILE`, and `AIRLIFT_CONFIG`; refuses login and logout while `AIRLIFT_TOKEN` is set. Supports local sign-out and portable fleet sync. |
| [android-fleet](https://github.com/alexgorbatchev/android-fleet-cli) (`android-fleet`) | Check the device code in the browser (`android-fleet login --no-browser`) and wait. | `AGENT=1 android-fleet whoami`. Needs version 0.1.1 or newer. Set `ANDROID_FLEET_URL` for the first sign-in on a machine; refuses login and logout while `ANDROID_FLEET_TOKEN` is set. Supports local sign-out and portable fleet sync. |

For Google Workspace, configure the OAuth client with `gws auth setup` first. The default request is read-only access to Gmail, Calendar and Drive. Set `AGENT_AUTH_GWS_SCOPES` on the target machine to replace that request with a comma-separated list of Google scope URLs. The native CLI adds its identity scopes. To request the Drive file scope instead of the default service scopes, run

```sh
AGENT_AUTH_GWS_SCOPES=https://www.googleapis.com/auth/drive.file agent-auth provider login gws
```

Google Cloud, Docker Hub and Amp report the saved account selection. That does not establish that a remote API still accepts the credential. Check the target account before signing in again. Environment credentials can override saved accounts and block interactive sign-in.

# Web Dashboard

A standalone loopback dashboard discovers installed tools automatically. With `--hub`, `--public-url` or a non-loopback listener, set `dashboard.providers` on each machine before starting the dashboard. An explicit list restricts any dashboard to those tools. An empty list disables all providers. A hosted machine without a selection shows [setup instructions](docs/screenshots/dashboard-empty.png). If a proxy forwards to loopback, supply `--public-url` or an explicit list.

Save a selection in `~/.config/agent-auth/config.toml` (or `$XDG_CONFIG_HOME/agent-auth/config.toml` when set to an absolute directory). For example, to share three tools on this machine, use

```toml
[dashboard]
providers = ["codex", "claude", "gh"]
```

Choose names from `agent-auth provider list`. Use `["*"]` to enable all registered providers (uninstalled CLIs stay hidden until installed). The aliases `antigravity` and `issue-tracker-cli` select `agy` and `issue-tracker` respectively. For a service with its own configuration, use `agent-auth dashboard serve --config /path/to/config.toml`. Restart to apply edits. Unknown names, malformed configuration and missing explicit files stop startup. Installing a CLI or passing `--provider-bin` never adds it to an explicit selection. Local commands ignore this file.

Each installed, enabled provider has a row with status and actions. Select a signed-in provider’s name to [expand account details](docs/screenshots/dashboard-details-dark.png). Sign-ins use the same workers as the local CLI. The dashboard and hub can see and control CLI-started sessions only for enabled providers.

Press `/` or select **Filter providers** to narrow the list or the fleet columns. Type letters in order, such as [`istrk` for Issue Tracker](docs/screenshots/provider-filter-dark.png). Each word can match a name, command or alias, and the closest matches appear first. Press Escape or use the clear button to show everything again. Filtering leaves sign-ins, **Check all** and machine totals unchanged.

![Dashboard showing all 18 CLI providers](docs/screenshots/providers-dark.png)

See [all providers on a phone](docs/screenshots/providers-phone.png) and [Vercel and Fly.io sign-in](docs/screenshots/providers-sign-in.png).

![Codex, reMarkable, GitHub CLI and Atlassian TWG sign-ins in progress on the dashboard](docs/screenshots/sign-in-dark.png)

<p align="center"><img src="docs/screenshots/dashboard-phone.png" width="320" alt="Dashboard at phone width in the light theme"></p>

```sh
# Run in the foreground (launchd, systemd, or a container); stops on SIGINT or SIGTERM
agent-auth dashboard serve --token-file ~/.config/agent-auth/dashboard-token

# From another shell: check it and print the access link to share
agent-auth dashboard status
agent-auth dashboard url
```

- The access link carries a random token in the URL fragment (`/#token=...`); the page trades it for an `HttpOnly`, `SameSite=Strict` cookie. Without `--token-file` the token changes on every start.
- The default listener is `127.0.0.1:7878`. To serve other machines, listen on another address and put the external address in `--public-url` so printed links and the allowed `Origin` match it. `--auth none` is accepted only on a loopback listener.
- Only one dashboard runs per runtime directory. It checks enabled, installed providers at startup and rechecks the affected tool after sign-in or sign-out. It never polls providers on a timer.
- Provider children run with the same no-browser sandbox as the CLI, and submitted codes are never logged or written to disk.
- The page loads nothing from other sites. Its typeface, [Maple Mono](https://github.com/subframe7536/maple-font), is built into the binary and served from `/fonts/` under the [SIL Open Font License 1.1](src/dashboard/ui/fonts/LICENSE.txt).

The HTTP API is documented in [the skill's command reference](skills/agent-auth/references/commands.md#dashboard-api).

## One page for several machines

Upgrade the hub before its machines. Older hubs cannot decode the new `pairing` method in machine announcements.

`agent-auth dashboard hub` shows every enrolled machine on one page and runs sign-ins and sign-outs on them. Each machine runs its own `dashboard serve` and connects out to the hub over a WebSocket, so machines need no inbound port, tunnel, or certificate. The fleet status matrix lists enrolled hosts alphabetically across provider columns and shows where providers are signed in, signed out, in error, in progress, offline, or unavailable. Each machine enforces its own selection, including for requests forwarded by the hub. Select a status cell to inspect provider details, explanations, and sign-in or sign-out controls below the matrix. An unreachable host shows offline cells for its last reported providers, and its inspector retains their last reported status.

![Fleet status matrix hub showing ten hosts and selected provider inspector](docs/screenshots/hub-dark.png)

The [GitHub lease picker](docs/screenshots/lease-dark.png) shows the account and host for the selected source machine before sharing access.

```sh
# On each machine: create its token and print its line for the hub's machines file
agent-auth dashboard enroll workstation --token-file ~/.config/agent-auth/hub-token

# On the hub: list the enrolled machines, one printed line each
agent-auth dashboard hub --machines ~/.config/agent-auth/machines --token-file ~/.config/agent-auth/hub-page-token

# On each machine: run its dashboard connected to the hub's connector address
agent-auth dashboard serve --hub https://hub-connect.example.com --hub-token-file ~/.config/agent-auth/hub-token --display-name "Workstation"
```

- The hub listens on two addresses: `--listen` (default `127.0.0.1:7880`) for the page and `--connect-listen` (default `127.0.0.1:7881`) for machines. The connector serves only the machine connection and `/health`, so it can be exposed without the page's sign-in while the page stays behind it.
- Each machine has its own token. The hub keeps only `<name> sha256:<hex>` entries, from the `--machines` file or repeated `--machine <name>=sha256:<hex>` flags, and a token connects only as the machine it was enrolled for. Remove a machine's entry and restart the hub to revoke it.
- Behind an authenticating reverse proxy, run the page with `--auth none --trusted-user-header <header>`, naming a header the proxy sets on every request it lets through. Browser routes require that header. The separate CLI routes require bearer authentication.
- Machines refuse a plain `http://` hub address unless it is on a loopback host, because sign-in codes travel over that connection.
- The container image `ghcr.io/alexgorbatchev/agent-auth` runs the hub as a non-root user and listens on ports 7880 and 7881. By default it reads the machines file from `/config/machines`; passing the machines as `--machine` flags needs no file at all. `agent-auth dashboard probe http://127.0.0.1:7881/health` works as its health check.

```sh
docker run -v agent-auth-state:/data -p 7880:7880 -p 7881:7881 ghcr.io/alexgorbatchev/agent-auth:latest \
  --runtime-dir /data/private dashboard hub --listen 0.0.0.0:7880 --connect-listen 0.0.0.0:7881 \
  --machine workstation=sha256:<hex> --machine build-server=sha256:<hex> \
  --public-url https://hub.example.com --auth none --trusted-user-header X-Forwarded-User
```

## Upgrade the fleet

Open **Upgrades** on the hub to compare the installed and latest verified releases. **Upgrade fleet** queues the hub first. Automatic machines follow the running hub, including machines that reconnect later. Choose **Manual** to upgrade a machine separately or **Pin** to hold its installed version. Active sign-ins defer an upgrade. A rolled-back release needs an explicit retry. Upgrades preserve provider accounts and configuration.

![Fleet upgrades](docs/screenshots/upgrades-dark.png)

Create a **Manage fleet upgrades** token in **CLI tokens**, or use `agent-auth token create NAME --upgrades --output FILE` with a hub page session. This permission is separate from sign-ins, Codex access and token administration.

```sh
export AGENT_AUTH_URL=https://hub.example.org AGENT_AUTH_TOKEN_FILE=./upgrade-token
agent-auth remote upgrade status
agent-auth remote --machine laptop upgrade policy manual
agent-auth remote upgrade apply
agent-auth remote --machine laptop upgrade apply
agent-auth remote --machine laptop upgrade policy auto
```

### Set up a deployment manager

A standalone dashboard never replaces itself. For a linked workstation, run the trusted `managed-dashboard` from the release archive as the service entry point, followed by the absolute path to the writable agent-auth executable and the usual `dashboard serve` arguments. Use one supervisor per binary. Requires Bash, curl, OpenSSL, tar and standard Unix utilities. The supervisor downloads only versioned project releases, verifies the signed SHA-256 manifest, stages the native executable and waits for a second idle check. It restores the previous executable if the dashboard fails to rejoin the hub within 60 seconds. Keep the supervisor and its embedded public key under local configuration management.

Containers stay under their deployment manager. Run the following loop outside the hub, with page authorization and a persistent hub runtime directory.

1. Resolve the latest stable tag from the project releases. Run `managed-dashboard image VERSION` with the numeric version to verify the signed image digest. Stop on failure.
2. Every minute, POST `{"latest":"2.1.0","containers":["build-server"]}` to `/api/upgrades/reconcile` on the page listener. This publishes availability, dispatches eligible workstation updates and returns the same plan as `GET /api/upgrades`. After ten minutes without a report, new rollout requests are disabled.
3. Deploy only a **queued** hub or online container, verifying the exact target digest and workload readiness immediately before deployment. Use `ghcr.io/alexgorbatchev/agent-auth:VERSION@DIGEST`. Check health and the reported version after deployment, restore the last healthy image on failure and post a fresh report. Include optional `results` keyed by machine name (empty string for the hub) with `queued`, `installing`, `failed` or `rolled_back`. Keep the management API and deployment credentials outside the hub.

## Sign in to Codex across the fleet

On the hub, choose **Sign in** for a signed-out Codex. **Sign in across fleet** starts checked. Review the machine list, remove individual targets, or uncheck it to use just the selected machine’s native sign-in. Approve one device code and check each result. Offline, busy, unknown and already signed-in machines are excluded. A machine that misses delivery needs a new approval.

![Codex approval with two selected machines](docs/screenshots/fleet-dark.png)

The hub needs Codex on its PATH or via `dashboard hub --provider-bin <path>`. The image includes Codex 0.177.3. Each approval creates an isolated native login on the hub. Its refresh token stays there. Selected machines receive the same short-lived ChatGPT access token over their private connections. Only use this with machines and operators you trust with that account. The integration depends on Codex’s file-backed external login format. Keyring and automatic storage selections are excluded. Other providers keep their own sign-in flows.

The hub renews access while connected. If disconnected, a machine can use its current access until expiry. Reconnecting resumes renewal while the managed login is intact. Use **Sign in again** on the machine dashboard to replace it independently, or **Sign out** to leave the group. Cancellation preserves the existing login. A new fleet approval never copies an existing local account.

Keep `--runtime-dir` on private persistent storage. The hub stores native credentials and group membership there alongside CLI token hashes. For containers, mount a directory writable by UID 65532 and pass `--runtime-dir /data/private` before `dashboard hub`. A fresh Docker volume mounted at `/data` inherits the private directory from the image. Losing that state requires fresh approvals and CLI tokens.

## Hand off to a terminal

Open **CLI tokens** on the dashboard or hub. Choose a name, lifetime and permission. Save the token when shown in a file readable only by you (mode 0600). The dashboard lists expiry dates and lets you revoke tokens. Anyone with dashboard access can create tokens. Keep the page and its API behind authentication.

Agents can manage the same tokens with dashboard administrator access. For a dashboard with token authentication, set `AGENT_AUTH_URL` to the page base URL and use the server's access file. For a proxy, replace `--dashboard-token-file FILE` with `--cookie-stdin` and pipe the authenticated Cookie header value directly from the session helper. Use only a trusted URL for that session.

```sh
export AGENT_AUTH_URL=https://hub.example.com
agent-auth --json token --dashboard-token-file "$HOME/.config/agent-auth/dashboard-token" list
agent-auth --json token --dashboard-token-file "$HOME/.config/agent-auth/dashboard-token" create terminal --days 7 --output ./terminal.key
agent-auth --json token --dashboard-token-file "$HOME/.config/agent-auth/dashboard-token" revoke TOKEN_ID
```

Creation writes only to a new private file. Output contains metadata and never displays the secret. Add `--group GROUP_ID` from the list for receive-only access. Delegated CLI tokens cannot administer other tokens.

![Create a scoped CLI token](docs/screenshots/tokens-dark.png)

- **Manage remote sign-ins** reads status and starts, completes or cancels native sessions on that dashboard or all enrolled machines. Omit `--machine` for a single dashboard. Use `remote status` to continue a session started in the browser.
- **Receive Codex** grants access to one approved fleet account. Choose the group by machine names. Run `receive --follow` to keep renewing in the foreground. Without `--follow`, access lasts until the current token expires. Revoking a handoff stops further renewals. It cannot invalidate an access token already delivered. Renewal also ends when the group loses its last enrolled member.

```sh
export AGENT_AUTH_URL=https://hub.example.com
export AGENT_AUTH_TOKEN_FILE="$HOME/.config/agent-auth/control"
agent-auth remote --machine workstation status claude
agent-auth remote --machine workstation login claude
# For a session requesting input, pipe the code or callback to this command.
agent-auth remote --machine workstation submit SESSION_ID
agent-auth remote --machine workstation cancel SESSION_ID

# On a signed-out terminal, use a separate Receive Codex token.
agent-auth remote --token-file "$HOME/.config/agent-auth/handoff" receive --follow
```

Use the page URL without the access fragment. HTTPS is required off loopback. If a proxy requires browser login, forward only `/api/cli/` to the page listener with the `Authorization` header intact and request logging of secrets disabled. Those routes always require a valid scoped bearer token, including with `--auth none`. Keep the proxy’s identity checks on all other routes.

The hub API and the machine connection protocol are documented in [the skill's command reference](skills/agent-auth/references/commands.md#hub-api).

## SSH keys

Open **SSH keys** to see which agents have each identity loaded. The hub groups keys by the full SHA-256 public fingerprint, even when filenames differ. Select a host name in the matrix to see its SSH keys and choose **Manage** to narrow the view. Selecting a provider shows only that provider.

![SSH keys grouped across machines](docs/screenshots/ssh-dark.png)

![SSH keys for a host selected in the matrix](docs/screenshots/hub-host-dark.png)

### Set up each machine

Install OpenSSH with `ssh-add` on each target. Run a local agent and use the same socket as your terminal. The CLI uses `SSH_AUTH_SOCK` outside SSH sessions. Set `AGENT_AUTH_SSH_SOCKET` in the dashboard service environment to its absolute local path and restart the service. This is an independent opt-in for the dashboard, enrolled hub and its remote sign-in tokens. Leave it unset on machines that should not expose SSH actions. No inbound SSH connection is needed.

```sh
# In a local terminal on the target, with the intended agent already running
export AGENT_AUTH_SSH_SOCKET="$SSH_AUTH_SOCK"
agent-auth ssh identity
agent-auth ssh list
agent-auth ssh name SHA256:YOUR_FINGERPRINT engineering
agent-auth ssh add engineering --lifetime 8h
agent-auth ssh remove engineering
```

Use OpenSSH-format private keys owned by the service user with owner-only permissions and matching `.pub` files under `~/.ssh`. The dashboard uses its configured provider home if set. The scan follows symlinks whose canonical target stays within the user's home directory and meets the same regular-file, size, and private-key permission checks, and selects the first matching filename alphabetically. Loaded identities without files appear as **Agent only**. Unload removes just the selected identity from the agent. It leaves the files and existing connections alone. Loading skips already loaded keys and doesn't reset their constraints. The lifetime defaults to the agent's policy.

### Unlock across machines

From a trusted terminal on each target, get the **public pin** with `agent-auth ssh identity`. Run this as the service user with the same home as the dashboard, including any `--home` override. The command works without a running agent. Each browser and CLI client verifies the target against that pin independently. In the dashboard choose **Unlock**, select machines, enter new pins, and enter the passphrase once. For different passphrases retry only the failed machines. **Agent sockets and trust** shows saved browser pins and lets you forget one after a verified identity change.

![Selecting SSH recipients](docs/screenshots/ssh-unlock.png)

[Phone view](docs/screenshots/ssh-phone.png)

For CLI access configure the hub URL and a **Manage remote sign-ins** token as described in [Hand off to a terminal](#hand-off-to-a-terminal). Substitute the two public pins below.

```sh
agent-auth remote ssh trust dev DEV_PUBLIC_PIN
agent-auth remote ssh trust build BUILD_PUBLIC_PIN
agent-auth remote ssh list
agent-auth remote ssh name SHA256:YOUR_FINGERPRINT engineering
agent-auth remote ssh request engineering --machine dev
agent-auth remote ssh add engineering --machine dev --machine build --lifetime 8h
agent-auth remote ssh remove engineering --machine build

# Pipe one line directly from a password manager
op read 'op://Private/Engineering SSH/password' |
  agent-auth remote ssh add engineering --all-machines --passphrase-stdin
```

Use `--standalone` and trust the target `local` for a single dashboard. The CLI reports per-machine results and exits nonzero on partial failure. Use the full fingerprint when a name or prefix is ambiguous. A rename saves the label on the selected reachable machines and at the hub. The hub also displays it for matching copies as machines reconnect. After verifying a changed public pin, use `remote ssh trust <machine> <pin> --replace`.

Use `request` to ask a person to unlock the key in the dashboard. It marks the key for ten minutes. The `add` command prompts privately unless you use `--passphrase-stdin`. Pass an empty line for an unencrypted key.

**Trust boundary.** Use a trusted HTTPS page or loopback and a browser supporting Web Crypto Ed25519. A browser trusts the hub to serve its JavaScript. The CLI uses its own installed code. The client encrypts a separate, short-lived message for each selected machine. The hub relays ciphertext. Each recipient can read the passphrase, so select only machines you trust with it. Use a local socket, never an SSH-forwarded one. Agent Auth refuses the inherited agent in SSH sessions. A service without SSH session metadata cannot reliably detect forwarding.

Private SSH keys stay on the target. The service stores its own signing identity and labels under `~/.local/state/agent-auth/ssh`. Keep that directory private and persistent. SSH identities never participate in credential sync. MCP and Executor can [request an unlock](docs/mcp.md#ssh-identities) without receiving a passphrase.

# MCP Server

`agent-auth mcp serve` exposes SSH inventory and human unlock requests, local provider, session, dashboard status, CLI token, remote control, Codex receive handoff, fleet upgrade, and fleet approval/sync capabilities over the Model Context Protocol (MCP, JSON-RPC 2.0) — using **stdio** by default for local MCP clients, or **Streamable HTTP** (`--listen <addr:port>` on `POST /mcp` and `GET /health`) for remote clients and Executor.

See [docs/mcp.md](docs/mcp.md) for the complete 32-tool catalog, parameter schemas, error contract, security and redaction guarantees, and registration examples for Claude Code, `mcpServers`, and Executor.

```json
{
  "mcpServers": {
    "agent-auth": {
      "command": "agent-auth",
      "args": ["mcp", "serve"]
    }
  }
}
```

# Options & Flags

`agent-auth`

| Flag | Short | Default | Description |
| :--- | :--- | :--- | :--- |
| `--json` | | `false` | Print machine-readable JSON output |
| `--runtime-dir <dir>` | | `$AGENT_AUTH_RUNTIME_DIR` or per-user runtime dir | Override the per-user runtime socket directory |
| `--version` | | `false` | Print the raw version string |
| `--help` | `-h` | `false` | Print command help |

`agent-auth provider status [name]`

| Flag | Short | Default | Description |
| :--- | :--- | :--- | :--- |
| `--provider-bin <path>` | | lookup on `PATH` | Override the provider CLI executable path |
| `--home <dir>` | | native home | Override the provider home directory |
| `--timeout <sec>` | | `15` | Status check timeout in seconds |

`agent-auth provider usage [name]`

| Flag | Short | Default | Description |
| :--- | :--- | :--- | :--- |
| `--provider-bin <path>` | | lookup on `PATH` | Override the provider CLI executable path |
| `--home <dir>` | | native home | Override the provider home directory |
| `--timeout <sec>` | | `15` | Usage fetch timeout in seconds |

`agent-auth provider login <name>`

| Flag | Short | Default | Description |
| :--- | :--- | :--- | :--- |
| `--method <name>` | | `auto` | Authentication method (`auto`, `device`, `oauth` or `pairing`) |
| `--ttl <sec>` | | `900` | Maximum session lifetime in seconds |
| `--start-timeout <sec>` | | `20` | Startup timeout in seconds while waiting for the auth URL |
| `--provider-bin <path>` | | lookup on `PATH` | Override the provider CLI executable path |
| `--home <dir>` | | native home | Override the provider home directory |
| `--console` | | `false` | Use Anthropic Console API billing (`claude` only) |
| `--sso` | | `false` | Use SSO sign-in (`claude` only) |
| `--email <addr>` | | unset | Prefill email address on the login page (`claude` only) |

`agent-auth provider logout <name>`

| Flag | Short | Default | Description |
| :--- | :--- | :--- | :--- |
| `--provider-bin <path>` | | lookup on `PATH` | Override the provider CLI executable path |
| `--home <dir>` | | native home | Override the provider home directory |
| `--timeout <sec>` | | `15` | Logout timeout in seconds |

`agent-auth session submit <id>`

| Flag | Short | Default | Description |
| :--- | :--- | :--- | :--- |
| `--input <text>` | | unset | Authorization code or callback URL from the user |
| `--input-stdin` | | `false` | Read authorization code or callback URL from stdin |
| `--timeout <sec>` | | `120` | Completion wait timeout in seconds |

`agent-auth session wait <id>`

| Flag | Short | Default | Description |
| :--- | :--- | :--- | :--- |
| `--timeout <sec>` | | `300` | Wait timeout in seconds |

`agent-auth dashboard serve`

| Flag | Short | Default | Description |
| :--- | :--- | :--- | :--- |
| `--config <path>` | | `$XDG_CONFIG_HOME/agent-auth/config.toml` or `~/.config/agent-auth/config.toml` | TOML provider list. Defaults to installed tools on standalone loopback and none when hosted. |
| `--listen <addr:port>` | | `127.0.0.1:7878` | Socket address to listen on |
| `--public-url <url>` | | unset | External base URL for printed links and the allowed `Origin` |
| `--auth <mode>` | | `token` | `token` or `none`; `none` is refused unless `--listen` is loopback |
| `--token-file <path>` | | unset | Read the access token from this file, creating it (`0600`) when missing |
| `--home <dir>` | | native home | Provider home directory for every check, sign-in, and sign-out |
| `--provider-bin <name=path>` | | lookup on `PATH` | Override one provider executable (repeatable) |
| `--hub <url>` | | unset | Hub connector address to connect to (`https://`, or `http://` on loopback) |
| `--hub-token-file <path>` | | unset | This machine's hub token from `dashboard enroll` |
| `--display-name <name>` | | enrolled name | Human-readable hub label (1–80 characters, no control characters); requires `--hub`. Enrollment and routing stay unchanged |

`agent-auth dashboard hub`

| Flag | Short | Default | Description |
| :--- | :--- | :--- | :--- |
| `--machines <path>` | | required without `--machine` | File of `<name> sha256:<hex>` lines printed by `dashboard enroll` |
| `--machine <name=sha256:hex>` | | unset | Enroll one machine without a file, as printed by `dashboard enroll` (repeatable) |
| `--listen <addr:port>` | | `127.0.0.1:7880` | Socket address for the page |
| `--provider-bin <path>` | | `codex` on PATH | Native Codex executable for fleet approval and renewal |
| `--connect-listen <addr:port>` | | `127.0.0.1:7881` | Socket address machines connect to |
| `--public-url <url>` | | unset | External base URL of the page for printed links and the allowed `Origin` |
| `--auth <mode>` | | `token` | `token` or `none`; `none` off loopback needs `--trusted-user-header` |
| `--token-file <path>` | | unset | Read the page's access token from this file, creating it (`0600`) when missing |
| `--trusted-user-header <name>` | | unset | Serve only requests carrying this header, set by the authenticating proxy |

`agent-auth dashboard enroll <name>`

| Flag | Short | Default | Description |
| :--- | :--- | :--- | :--- |
| `--token-file <path>` | | required | Where the machine keeps its hub token, created (`0600`) when missing |

`agent-auth dashboard probe <url>`

| Flag | Short | Default | Description |
| :--- | :--- | :--- | :--- |
| `--timeout <sec>` | | `5` | Request timeout in seconds |

`agent-auth mcp serve`

| Flag | Short | Default | Description |
| :--- | :--- | :--- | :--- |
| `--listen <addr:port>` | | unset (stdio) | Serve Streamable HTTP MCP on `POST /mcp` and `GET /health` instead of stdio |
| `--auth <mode>` | | `token` | Access control for `--listen` (`token` or `none`; `none` requires loopback) |
| `--mcp-token-file <path>` | | `$AGENT_AUTH_MCP_TOKEN_FILE` or random per start | Bearer token file for `--listen`, created (`0600`) when missing |
| `--url <url>` | | `$AGENT_AUTH_URL` or unset | Default dashboard or hub base URL for remote, token, and fleet tools |
| `--token-file <path>` | | `$AGENT_AUTH_TOKEN_FILE` or unset | Default scoped CLI token file for remote tools |
| `--dashboard-token-file <path>` | | `$AGENT_AUTH_DASHBOARD_TOKEN_FILE` or unset | Default dashboard or hub administrator token file for token and fleet tools |
| `--trusted-user <header=value>` | | `$AGENT_AUTH_TRUSTED_USER` or unset | Trusted proxy user header (`HEADER=VALUE`) for `--auth none` hubs on a private network |
| `--allow-insecure-http` | | `false` | Allow plain `http://` `--url` for private internal networks |
| `--home <dir>` | | native home | Default provider home directory override for local provider tools |
| `--provider-bin <name=path>` | | lookup on `PATH` | Default provider executable override for local provider tools (repeatable) |

`agent-auth completion script <shell>`

| Flag | Short | Default | Description |
| :--- | :--- | :--- | :--- |
| `--no-descriptions` | | `false` | Omit completion descriptions |

# License

[MIT](LICENSE).

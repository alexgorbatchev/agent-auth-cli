#!/usr/bin/env bash
# Retake the README screenshots of the web dashboard and the hub.
#
# Runs `agent-auth dashboard serve` (and `dashboard hub`) against the offline stand-in providers in
# this directory, in isolated temporary homes and runtime directories, and captures pages with
# agent-browser.
# Requires: cargo, python3, curl, agent-browser.
#
# Usage: scripts/screenshots/take.sh [output-dir]   (default: docs/screenshots)
set -euo pipefail
export GH_HOST=github.com
unset TWG_PROFILE TWG_TOKEN TWG_OAUTH_ACCESS_TOKEN TWG_AGENT_DEFAULTS
unset GOOGLE_WORKSPACE_CLI_TOKEN GOOGLE_WORKSPACE_CLI_CREDENTIALS_FILE CLOUDSDK_AUTH_ACCESS_TOKEN CLOUDSDK_AUTH_ACCESS_TOKEN_FILE CLOUDSDK_AUTH_CREDENTIAL_FILE_OVERRIDE
unset DOCKER_CONFIG DOCKER_AUTH_CONFIG NPM_TOKEN NODE_AUTH_TOKEN VERCEL_TOKEN AMP_API_KEY FLY_API_TOKEN FLY_ACCESS_TOKEN
export TWG_SITE=example.atlassian.net

here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
out="${1:-$repo/docs/screenshots}"
mkdir -p "$out"
out="$(cd "$out" && pwd)"

for tool in cargo python3 curl agent-browser; do
  command -v "$tool" >/dev/null || { echo "missing required tool: $tool" >&2; exit 1; }
done

cargo build --locked --quiet --manifest-path "$repo/Cargo.toml" --bin agent-auth
bin="$repo/target/debug/agent-auth"

# A short path keeps the runtime directory's Unix socket paths under the platform limit.
work="$(mktemp -d /tmp/agent-auth-shots-XXXXXX)"
session="$(agent-browser session id --scope worktree --prefix screenshots)"
# "pid runtime-dir" per running server; the runtime directory is empty for the hub.
servers=()

stop_one() {
  local pid="$1" rt="$2"
  if [ -n "$rt" ]; then
    # Cancel any sign-in the scenario started so its worker and provider child exit.
    "$bin" --runtime-dir "$rt" --json session list 2>/dev/null \
      | python3 -I -c 'import json,sys; [print(s["session_id"]) for s in json.load(sys.stdin)["sessions"]]' 2>/dev/null \
      | while read -r sid; do "$bin" --runtime-dir "$rt" session cancel "$sid" >/dev/null 2>&1 || true; done
  fi
  kill -TERM "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
}
stop_servers() {
  local entry
  for entry in ${servers[@]+"${servers[@]}"}; do
    stop_one ${entry% *} "$(printf '%s' "$entry" | cut -s -d' ' -f2)"
  done
  servers=()
}
cleanup() {
  agent-browser --session "$session" close >/dev/null 2>&1 || true
  stop_servers
  rm -rf "$work"
}
trap cleanup EXIT

ab() { agent-browser --session "$session" "$@" >/dev/null; }
free_port() { python3 -I -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])'; }
wait_http() {
  local url="$1" pid="$2" log="$3"
  for _ in $(seq 1 80); do
    curl -fs -o /dev/null "$url" && return 0
    kill -0 "$pid" 2>/dev/null || { cat "$log" >&2; exit 1; }
    sleep 0.25
  done
  echo "timed out waiting for $url" >&2
  exit 1
}

# Start a machine dashboard whose providers are in the state the setup function writes. Extra
# arguments go to `dashboard serve`. Sets $dashboard_url and $last_pid.
start_machine() {
  local name="$1" setup="$2"
  shift 2
  local dir="$work/$name"
  rm -rf "$dir"
  mkdir -p "$dir/home/.codex" "$dir/rt"
  printf '%s\n' '[dashboard]' 'providers = ["codex", "claude", "agy", "remarkable", "gh", "twg"]' >"$dir/config.toml"
  "$setup" "$dir/home"
  local tool
  if [[ "$setup" = all_tools ]]; then
    for tool in gws gcloud docker npm vercel amp fly aws; do
      cp "$repo/tests/fixtures/tools" "$dir/$tool"
      chmod 700 "$dir/$tool"
      set -- "$@" --provider-bin "$tool=$dir/$tool"
    done
  fi
  local port
  port="$(free_port)"
  AGENT= "$bin" --runtime-dir "$dir/rt" dashboard serve --config "$dir/config.toml" --listen "127.0.0.1:$port" --home "$dir/home" \
    --provider-bin "codex=$here/fake-codex" --provider-bin "claude=$here/fake-claude" \
    --provider-bin "remarkable=$here/fake-remarkable" \
    --provider-bin "gh=$here/fake-gh" \
    --provider-bin "twg=$here/fake-twg" \
    --provider-bin "agy=$here/fake-agy" "$@" >"$dir/serve.log" 2>&1 &
  last_pid=$!
  servers+=("$last_pid $dir/rt")
  wait_http "http://127.0.0.1:$port/" "$last_pid" "$dir/serve.log"
  dashboard_url="$(AGENT= "$bin" --runtime-dir "$dir/rt" --json dashboard url \
    | python3 -I -c 'import json,sys; print(json.load(sys.stdin)["url"])')"
}

# Start a hub for the named machines and enroll a token for each. Sets $hub_url and $connect_url.
start_hub() {
  local name machines="$work/machines"
  : >"$machines"
  for name in "$@"; do
    AGENT=1 "$bin" dashboard enroll "$name" --token-file "$work/$name.token" \
      | sed -n 's/^machines_line://p' >>"$machines"
  done
  local port connect
  port="$(free_port)"
  connect="$(free_port)"
  AGENT=1 "$bin" --runtime-dir "$work/hub-rt" dashboard hub --provider-bin "$here/fake-codex" --machines "$machines" --listen "127.0.0.1:$port" \
    --connect-listen "127.0.0.1:$connect" >"$work/hub.log" 2>&1 &
  local pid=$!
  servers+=("$pid")
  wait_http "http://127.0.0.1:$connect/health" "$pid" "$work/hub.log"
  hub_url="$(sed -n 's/^url://p' "$work/hub.log")"
  connect_url="http://127.0.0.1:$connect"
}

# Open a page at the given size and colour scheme and wait until `ready` holds.
open_page() {
  local url="$1" scheme="$2" width="$3" height="$4" ready="$5"
  agent-browser --session "$session" close >/dev/null 2>&1 || true
  ab --color-scheme "$scheme" open "about:blank"
  ab set viewport "$width" "$height"
  ab open "$url"
  ab wait --fn "$ready"
  ab wait 500
}

shot() { ab screenshot --full "$out/$1.png"; echo "wrote $out/$1.png"; }

check_provider_icons() {
  ab eval 'for (const card of document.querySelectorAll(".card")) {
    const svg = card.querySelector(".mark[aria-hidden=true] > svg");
    if (!svg?.querySelector("path") || !svg.getBoundingClientRect().width ||
        svg.querySelector("image, script, foreignObject, [href]")) {
      throw new Error("Missing or invalid inline icon for " + card.id);
    }
  }'
}

signed_in_mix() {
  local home="$1"
  touch "$home/.github" "$home/.twg"
  printf '%s' '{"type":"chatgpt","email":"dana@example.com","planType":"pro","workspaceName":"Acme"}' >"$home/.codex/auth.json"
  printf '%s' '{"loggedIn":true,"authMethod":"claudeai","email":"dana@example.com","subscriptionType":"max","orgName":"Acme"}' >"$home/.claude-auth.json"
}
codex_only() {
  printf '%s' '{"type":"chatgpt","email":"ci@example.com","planType":"team","workspaceName":"Acme"}' >"$1/.codex/auth.json"
}
all_signed_in() {
  signed_in_mix "$1"
  touch "$1/.agy-auth.txt" "$1/.paired"
}
all_signed_out() { :; }

provider_cards='[...document.querySelectorAll(".card")].length === 6 && !document.querySelector(".badge.busy")'

start_machine workstation signed_in_mix
open_page "$dashboard_url" dark 960 720 "$provider_cards"
ab eval 'if (document.querySelector("#card-twg").getBoundingClientRect().bottom > innerHeight) throw new Error("provider list does not fit desktop viewport");'
shot dashboard-dark
ab click '#card-twg button[data-focus="logout"]'
ab wait --fn 'document.querySelector("#card-twg .confirm")?.textContent.includes("all its local tokens")'
ab click '#card-twg button[data-focus="confirm"]'
ab click '#card-codex .disclosure'
ab click '#card-codex .slot-check button'
ab wait 500
ab wait --fn '!!document.querySelector("#card-codex .facts:not([hidden])") && !document.querySelector("#card-codex .spin")'
shot dashboard-details-dark
ab click '#card-codex .disclosure'
ab wait --fn 'document.querySelector("#card-codex .facts").hidden'
open_page "$dashboard_url" light 390 844 "$provider_cards"
shot dashboard-phone
ab eval 'if (document.documentElement.scrollWidth > innerWidth || document.querySelector("#card-twg").getBoundingClientRect().bottom > innerHeight) throw new Error("provider list does not fit phone viewport");'
stop_servers

all_tools() {
  signed_in_mix "$1"
  touch "$1"/approved-{gws,gcloud,docker,npm,amp,fly,aws}
  printf '%s\n' '[dashboard]' 'providers = ["codex","claude","agy","remarkable","gh","twg","gws","gcloud","docker","npm","vercel","amp","fly","aws"]' >"$1/../config.toml"
}
start_machine workstation all_tools
all_cards='document.querySelectorAll(".card").length === 14 && !document.querySelector(".badge.busy")'
open_page "$dashboard_url" dark 960 720 "$all_cards"
check_provider_icons
shot providers-dark
open_page "$dashboard_url" light 390 844 "$all_cards"
check_provider_icons
ab eval 'if (document.documentElement.scrollWidth > innerWidth) throw new Error("horizontal overflow");'
shot providers-phone
ab click '#card-vercel .slot-signin button.primary'
ab wait --fn 'document.querySelector("#card-vercel .code")?.textContent === "ABCD-EFGH"'
ab click '#card-fly .slot-signin button'
ab wait --fn 'document.querySelector("#card-fly .panel")?.textContent.includes("WireGuard")'
ab eval "window.scrollTo(0, 0)"
ab wait 300
shot providers-sign-in
stop_servers

no_providers() { printf '%s\n' '[dashboard]' 'providers = []' >"$1/../config.toml"; }
start_machine workstation no_providers
open_page "$dashboard_url" dark 960 720 '!!document.querySelector(".machine-note") && document.querySelector("#check-all").disabled'
shot dashboard-empty
stop_servers

start_machine workstation all_signed_out
open_page "$dashboard_url" dark 960 720 "$provider_cards"
ab select '#card-codex select.menu' device
ab wait --fn '!!document.querySelector("#card-codex .code")'
ab wait 300
ab click '#card-remarkable .slot-signin button.primary'
ab wait --fn '!!document.querySelector("#card-remarkable input[type=password]")'
ab click '#card-gh .slot-signin button.primary'
ab wait --fn '!!document.querySelector("#card-gh .code")'
ab click '#card-twg .slot-signin button.primary'
ab wait --fn 'document.querySelector("#card-twg .code")?.textContent === "AB12-CD34"'
ab eval "window.scrollTo(0, 0)"
ab wait 300
shot sign-in-dark
stop_servers

# Ten hosts: one with signed-out providers, one offline, and eight healthy.
start_hub workstation build-server laptop dev-sandbox home-server mac-mini preview-runner qa-runner work-laptop gpu-worker
start_machine workstation all_signed_in --display-name "Desktop" --hub "$connect_url" --hub-token-file "$work/workstation.token"
start_machine build-server codex_only --display-name "Build runner" --hub "$connect_url" --hub-token-file "$work/build-server.token"
start_machine laptop signed_in_mix --display-name "Travel laptop" --hub "$connect_url" --hub-token-file "$work/laptop.token"
laptop_pid="$last_pid"
for entry in "dev-sandbox:Dev sandbox" "home-server:Home server" "mac-mini:Mac mini" "preview-runner:Preview runner" "qa-runner:QA runner" "work-laptop:Work laptop" "gpu-worker:GPU worker"; do
  name="${entry%%:*}"
  start_machine "$name" all_signed_in --display-name "${entry#*:}" --hub "$connect_url" --hub-token-file "$work/$name.token"
done
hub_cards='[...document.querySelectorAll(".card")].length === 60 && !document.querySelector(".badge.busy")'
open_page "$hub_url" dark 960 720 "$hub_cards"
stop_one "$laptop_pid" "$work/laptop/rt"
ab wait --fn 'document.querySelector("#machine-laptop summary .machine-connection")?.textContent === "Offline"'
ab wait 300
shot hub-dark
ab eval 'fetch("/api/upgrades/reconcile",{method:"POST",headers:{"content-type":"application/json"},body:JSON.stringify({latest:"2.5.0",containers:["build-server"]})}).then(r=>r.json())' >/dev/null
ab click '#upgrades'
ab wait --fn 'document.querySelector("dialog")?.textContent.includes("Latest release")'
ab screenshot "$out/upgrades-dark.png"
ab select 'dialog select[aria-label$="build-server"]' manual
ab wait --fn '[...document.querySelectorAll("dialog button")].some(b=>b.textContent==="Upgrade")'
ab click 'dialog .primary'
ab wait --fn 'document.querySelector("dialog")?.textContent.includes("Queued")'
ab press Escape
ab click '#machine-build-server summary'
ab wait --fn 'document.querySelector("#machine-build-server").open'
shot hub-details-dark
ab click '#machine-build-server summary'
ab wait --fn '!document.querySelector("#machine-build-server").open'
ab eval 'if (document.querySelectorAll("#grid-healthy > .machine").length !== 8 || document.querySelectorAll("#grid-attention > .machine").length !== 2) throw new Error("incorrect host grouping"); if (document.querySelector("#machine-laptop summary .ok")) throw new Error("offline host shows green state");'
open_page "$hub_url" light 390 844 'document.querySelector("#machine-laptop summary .machine-connection")?.textContent === "Offline" && !document.querySelector(".badge.busy")'
shot hub-phone
ab click "#upgrades"
ab wait --fn 'document.querySelector("dialog")?.textContent.includes("Queued")'
ab screenshot "$out/upgrades-phone.png"
ab press Escape
ab click '#machine-laptop summary'
ab click '#card-laptop--codex .disclosure'
ab wait --fn '!!document.querySelector("#card-laptop--codex .facts:not([hidden])")'
ab eval 'if (document.querySelector("#card-laptop--codex .slot-check button:not(:disabled)")) throw new Error("offline action enabled");'
ab click '#machine-laptop summary'

# Exercise disclosure and live movement between groups without losing the open host.
ab eval 'if ([...document.querySelectorAll("summary")].some(s => s.textContent.includes("null"))) throw new Error("null rendered in summary"); for (const grid of document.querySelectorAll(".machine-grid")) { const names = [...grid.querySelectorAll("summary strong")].map(n => n.textContent); if (JSON.stringify(names) !== JSON.stringify([...names].sort((a,b) => a.localeCompare(b)))) throw new Error("hosts not alphabetical"); }'
ab click '#machine-workstation summary'
ab click '#card-workstation--codex button[data-focus="logout"]'
ab wait --fn '!!document.querySelector("#card-workstation--codex .danger.solid")'
ab click '#card-workstation--codex .danger.solid'
ab wait --fn 'document.querySelector("#grid-attention > #machine-workstation") && document.querySelector("#machine-workstation").open && !!document.querySelector("#machine-workstation summary .machine-provider.warn")'
ab eval 'if (document.querySelectorAll("#grid-healthy > .machine").length !== 7) throw new Error("healthy count not updated"); if (document.documentElement.scrollWidth > innerWidth) throw new Error("horizontal overflow");'

# Overview keeps details out of sight, uses CSS SVG icons, and preserves badge geometry.
ab eval 'for (const host of document.querySelectorAll("#grid-healthy > .machine")) { if (host.querySelector("summary .machine-provider") || host.querySelectorAll("summary .host-icon-check").length !== 1) throw new Error("healthy summary is not minimal"); } for (const badge of document.querySelectorAll("summary .machine-provider")) { const css = getComputedStyle(badge); if (css.borderRadius !== "999px" || css.fontSize !== "12px" || css.borderTopWidth !== "1px") throw new Error("badge styling changed"); if (!getComputedStyle(badge.querySelector(".host-icon")).maskImage.includes("data:image/svg+xml")) throw new Error("status icon is not CSS SVG"); } const host = document.querySelector("#machine-build-server"); if (getComputedStyle(host).borderRadius !== "1.5px" || getComputedStyle(host).borderLeftWidth !== "0px") throw new Error("host styling changed"); if (host.querySelector("summary .machine-issues")) throw new Error("sign-out details shown in overview");'

# Select two different targets, including individual and fleet-wide opt-out.
ab click '#machine-build-server summary'
ab click '#card-build-server--codex button[data-focus="logout"]'
ab click '#card-build-server--codex .danger.solid'
ab wait --fn '!!document.querySelector("#card-build-server--codex .slot-signin button.primary:not(:disabled)")'
open_page "$hub_url" dark 960 720 '!!document.querySelector("#card-workstation--codex .slot-signin button.primary:not(:disabled)")'
ab click '#machine-workstation summary'
ab eval 'const refs = [...document.querySelectorAll(".mark svg [id]")].map(el => el.id); if (!refs.length || new Set(refs).size !== refs.length) throw new Error("provider marks share SVG IDs");'
ab click '#card-workstation--codex .slot-signin button'
ab wait --fn 'document.querySelector("dialog").textContent.includes("Will sign in on 2 machines")'
ab screenshot "$out/fleet-dark.png"
ab click 'dialog .targets label:first-child'
ab wait --fn 'document.querySelector("dialog").textContent.includes("Will sign in on 1 machine")'
ab click '#fleet-all'
ab wait --fn 'document.querySelector("dialog .targets").offsetHeight === 0'
ab select 'dialog select' oauth
ab click '#fleet-all'
ab click '#fleet-start'
ab wait --fn 'document.querySelector("dialog .code")?.textContent === "K7QF-2MXR"'
ab press Escape
ab click '#tokens'
ab wait --fn '!!document.querySelector("#token-name") && document.querySelector("#token-example")?.textContent.includes("agent-auth remote")'
ab fill '#token-name' 'Build runner'
ab screenshot "$out/tokens-dark.png"
ab click '#tokens-page button[type=submit]'
ab wait --fn '!!document.querySelector("#tokens-page .token")'
ab click '#tokens-page .token button'
ab wait --fn '!!document.querySelector("dialog .danger.solid")'
ab click 'dialog .danger.solid'
ab wait --fn '!document.querySelector("#tokens-page .token")'

#!/usr/bin/env bash
# Retake the README screenshots of the web dashboard and the hub.
#
# Runs `agent-auth dashboard serve` (and `dashboard hub`) against the offline stand-in providers in
# this directory, in isolated temporary homes and runtime directories, and captures pages with
# agent-browser.
# Requires: cargo, python3, curl, agent-browser, ssh-agent, ssh-keygen, ssh-add.
#
# Usage: scripts/screenshots/take.sh [output-dir]   (default: docs/screenshots)
set -euo pipefail
unset SSH_AUTH_SOCK SSH_CONNECTION SSH_CLIENT AGENT_AUTH_SSH_SOCKET
export GH_HOST=github.com
unset GH_TOKEN GITHUB_TOKEN ISSUE_TRACKER_ACCOUNT ISSUE_TRACKER_AGENT_ACCOUNT
unset TWG_PROFILE TWG_TOKEN TWG_OAUTH_ACCESS_TOKEN TWG_AGENT_DEFAULTS
unset GOOGLE_WORKSPACE_CLI_TOKEN GOOGLE_WORKSPACE_CLI_CREDENTIALS_FILE CLOUDSDK_AUTH_ACCESS_TOKEN CLOUDSDK_AUTH_ACCESS_TOKEN_FILE CLOUDSDK_AUTH_CREDENTIAL_FILE_OVERRIDE
unset DOCKER_CONFIG DOCKER_AUTH_CONFIG NPM_TOKEN NODE_AUTH_TOKEN VERCEL_TOKEN AMP_API_KEY FLY_API_TOKEN FLY_ACCESS_TOKEN
unset AWS_PROFILE AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY AWS_SESSION_TOKEN AWS_WEB_IDENTITY_TOKEN_FILE AWS_REGION AWS_DEFAULT_REGION AWS_CONFIG_FILE AWS_SHARED_CREDENTIALS_FILE
unset AIRLIFT_TOKEN AIRLIFT_API_URL AIRLIFT_PROFILE AIRLIFT_CONFIG
unset ANDROID_FLEET_TOKEN ANDROID_FLEET_URL ANDROID_FLEET_CONFIG_DIR
export TWG_SITE=example.atlassian.net

here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
out="${1:-$repo/docs/screenshots}"
mkdir -p "$out"
out="$(cd "$out" && pwd)"

for tool in cargo python3 curl agent-browser ssh-agent ssh-keygen ssh-add; do
  command -v "$tool" >/dev/null || { echo "missing required tool: $tool" >&2; exit 1; }
done

cargo build --locked --quiet --manifest-path "$repo/Cargo.toml" --bin agent-auth
bin="${CARGO_TARGET_DIR:-$repo/target}/debug/agent-auth"

# A short path keeps the runtime directory's and Chromium's Unix socket paths under the platform limit.
work="$(mktemp -d /tmp/agent-auth-shots-XXXXXX)"
mkdir -p "$work/tmp"
if [ -r /proc/sys/kernel/apparmor_restrict_unprivileged_userns ] \
  && [ "$(cat /proc/sys/kernel/apparmor_restrict_unprivileged_userns)" = "1" ] \
  && [[ "${AGENT_BROWSER_ARGS:-}" != *--no-sandbox* ]]; then
  export AGENT_BROWSER_ARGS="${AGENT_BROWSER_ARGS:+${AGENT_BROWSER_ARGS}$'\n'}--no-sandbox"
fi
session="$(agent-browser session id --scope worktree --prefix screenshots)"
# "pid runtime-dir" per running server; the runtime directory is empty for the hub.
servers=()
agents=()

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
  for pid in ${agents[@]+"${agents[@]}"}; do
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  done
  rm -rf "$work"
}
trap cleanup EXIT

ab() { TMPDIR="$work/tmp" agent-browser --session "$session" "$@" >/dev/null; }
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
  if [[ "$setup" = all_tools || "$setup" = fly_and_vercel ]]; then
    for tool in gws gcloud docker npm vercel amp fly aws airlift android-fleet; do
      cp "$repo/tests/fixtures/tools" "$dir/$tool"
      chmod 700 "$dir/$tool"
      set -- "$@" --provider-bin "$tool=$dir/$tool"
    done
  fi
  local port
  port="$(free_port)"
  local socket="" file="work"
  if [ -f "$work/shared.pub" ]; then
    socket="$dir/home/agent.sock"
    ssh-agent -D -a "$socket" >/dev/null &
    agents+=("$!")
    for _ in {1..80}; do [ ! -S "$socket" ] || break; sleep 0.05; done
    [ -S "$socket" ]
    mkdir -m 700 "$dir/home/.ssh"
    case "$name" in
      workstation|build-server|dev-sandbox)
        if [ "$name" = dev-sandbox ]; then file="id_ed25519"; fi
        cp "$work/shared" "$dir/home/.ssh/$file"
        cp "$work/shared.pub" "$dir/home/.ssh/$file.pub"
        HOME="$dir/home" AGENT_AUTH_SSH_SOCKET="$socket" "$bin" ssh name "$shared_fp" "Engineering" >/dev/null
        HOME="$dir/home" AGENT_AUTH_SSH_SOCKET="$socket" "$bin" --json ssh identity | python3 -Ic 'import sys,json;print(json.load(sys.stdin)["pin"])' >"$dir/pin"
        if [ "$name" = workstation ]; then
          echo fixture | HOME="$dir/home" AGENT_AUTH_SSH_SOCKET="$socket" "$bin" ssh add Engineering --passphrase-stdin >/dev/null
        fi
        ;;
      mac-mini)
        ssh-keygen -q -t ed25519 -N '' -C demo -f "$dir/home/.ssh/personal"
        SSH_AUTH_SOCK="$socket" ssh-add "$dir/home/.ssh/personal" 2>/dev/null
        ;;
    esac
  fi
  HOME="$dir/home" AGENT_AUTH_SSH_SOCKET="$socket" AGENT= "$bin" --runtime-dir "$dir/rt" dashboard serve --config "$dir/config.toml" --listen "127.0.0.1:$port" --home "$dir/home" \
    --provider-bin "codex=$here/fake-codex" --provider-bin "claude=$here/fake-claude" \
    --provider-bin "remarkable=$here/fake-remarkable" \
    --provider-bin "gh=$here/fake-gh" --provider-bin "issue-tracker=$here/fake-gh" \
    --provider-bin "twg=$here/fake-twg" \
    --provider-bin "agy=$here/fake-agy" \
    --provider-bin "opencode=$here/fake-opencode" "$@" >"$dir/serve.log" 2>&1 &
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

shot() { ab mouse move 0 0; ab wait 200; ab screenshot --full "$out/$1.png"; echo "wrote $out/$1.png"; }
shot_viewport() { ab mouse move 0 0; ab wait 200; ab screenshot "$out/$1.png"; echo "wrote $out/$1.png"; }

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
ab wait --fn '!!document.querySelector("#card-codex .facts") && !document.querySelector("#card-codex .badge.busy")'
shot dashboard-details-dark
ab click '#card-codex .disclosure'
ab wait --fn '!document.querySelector("#card-codex .facts")'
open_page "$dashboard_url" light 390 844 "$provider_cards"
shot dashboard-phone
ab eval 'if (document.documentElement.scrollWidth > innerWidth || document.querySelector("#card-twg").getBoundingClientRect().bottom > innerHeight) throw new Error("provider list does not fit phone viewport");'
stop_servers

all_tools() {
  signed_in_mix "$1"
  touch "$1"/approved-{gws,gcloud,docker,npm,amp,fly,aws,airlift,android-fleet} "$1/.opencode-auth"
  printf '%s\n' '[dashboard]' 'providers = ["codex","claude","agy","remarkable","gh","issue-tracker","twg","opencode","gws","gcloud","docker","npm","vercel","amp","fly","aws","airlift","android-fleet"]' >"$1/../config.toml"
}
start_machine workstation all_tools
all_cards='document.querySelectorAll(".card").length === 18 && !document.querySelector(".badge.busy")'
open_page "$dashboard_url" dark 960 720 "$all_cards"
check_provider_icons
shot providers-dark
ab press /
ab wait --fn 'document.activeElement.id === "provider-filter"'
ab fill '#provider-filter' 'istrk'
ab wait --fn 'document.querySelectorAll(".card").length === 1 && document.querySelector("#card-issue-tracker")?.textContent.includes("dana")'
ab click '#card-issue-tracker .slot-signin button'
ab wait --fn 'document.querySelector("#card-issue-tracker .code")?.textContent === "ABCD-1234"'
ab eval 'window.scrollTo(0,0)'
ab wait 300
shot provider-filter-dark
ab fill '#provider-filter' 'no-match'
ab wait --fn 'document.querySelector(".machine-note")?.textContent.includes("No providers match") && !document.querySelector(".card") && !document.querySelector("#check-all").disabled'
ab press Escape
ab wait --fn 'document.querySelectorAll(".card").length === 18 && !!document.querySelector("#card-issue-tracker .code")'
ab eval '[...document.querySelectorAll("#card-issue-tracker button")].find(b=>b.textContent.trim()==="Cancel").click()'
ab wait --fn '!document.querySelector("#card-issue-tracker .code")'
open_page "$dashboard_url" light 390 844 "$all_cards"
check_provider_icons
ab eval 'if (document.documentElement.scrollWidth > innerWidth) throw new Error("horizontal overflow");'
shot_viewport providers-phone
ab fill '#provider-filter' 'Goo'
ab wait --fn 'document.querySelectorAll(".card").length === 2 && !!document.querySelector("#card-gcloud") && !!document.querySelector("#card-gws")'
ab click 'button[aria-label="Clear provider filter"]'
ab wait --fn 'document.activeElement.id === "provider-filter" && document.querySelectorAll(".card").length === 18'
stop_servers

fly_and_vercel() {
  touch "$1"/approved-fly
  printf '%s\n' '[dashboard]' 'providers = ["fly","vercel"]' >"$1/../config.toml"
}
start_machine workstation fly_and_vercel
open_page "$dashboard_url" light 390 844 'document.querySelectorAll(".card").length === 2 && !document.querySelector(".badge.busy")'
ab click '#card-vercel .slot-signin button'
ab wait --fn 'document.querySelector("#card-vercel .code")?.textContent === "ABCD-EFGH"'
ab wait --fn '(() => { const panel = document.querySelector("#card-vercel .panel")?.textContent; const open = panel?.indexOf("Open the sign-in page"); const enter = panel?.indexOf("Enter this one-time code when asked, then approve access"); return open >= 0 && enter > open; })()'
ab click '#card-fly .slot-signin button'
ab wait --fn 'document.querySelector("#card-fly .panel")?.textContent.includes("WireGuard")'
ab eval "window.scrollTo(0, 0)"
ab wait 300
shot providers-sign-in
stop_servers

no_providers() { printf '%s\n' '[dashboard]' 'providers = []' >"$1/../config.toml"; }
start_machine workstation no_providers
open_page "$dashboard_url" dark 960 720 '!!document.querySelector(".machine-note") && document.querySelector("#check-all").disabled'
ab eval 'if (document.querySelector("#provider-filter")) throw new Error("empty dashboard shows filter")'
shot dashboard-empty
stop_servers

start_machine workstation all_signed_out
open_page "$dashboard_url" dark 960 720 "$provider_cards"
ab click '#card-codex .slot-signin button'
ab wait --fn '[...document.querySelectorAll("[role=menuitem]")].some(o=>o.textContent.includes("Device code"))'
ab eval '[...document.querySelectorAll("[role=menuitem]")].find(o=>o.textContent.includes("Device code")).click()'
ab wait --fn '!!document.querySelector("#card-codex .code")'
ab wait 300
ab click '#card-remarkable .slot-signin button'
ab wait --fn '!!document.querySelector("#card-remarkable input[type=password]")'
ab click '#card-gh .slot-signin button'
ab wait --fn '!!document.querySelector("#card-gh .code")'
ab click '#card-twg .slot-signin button'
ab wait --fn 'document.querySelector("#card-twg .code")?.textContent === "AB12-CD34"'
ab eval "window.scrollTo(0, 0)"
ab wait 300
shot sign-in-dark
ab click '#card-remarkable input[type=password]'
ab press /
ab eval 'if (document.activeElement.type !== "password" || document.querySelector("#provider-filter").value) throw new Error("filter stole sign-in input")'
# A browser that refuses the clipboard must leave the sign-in link readable for a manual copy.
ab eval 'navigator.clipboard.writeText = () => Promise.reject(new Error("refused")); [...document.querySelectorAll("#card-codex button")].find(b=>b.textContent.trim()==="Copy link").click()'
ab wait --fn '!!document.querySelector("#card-codex [data-copy-status=failed]") && [...document.querySelectorAll("#card-codex code")].some(c=>c.textContent === document.querySelector("#card-codex a[target=_blank]").getAttribute("href"))'
stop_servers

# Ten hosts: one with signed-out providers, one offline, and eight healthy.
ssh-keygen -q -t ed25519 -N fixture -C demo -f "$work/shared"
shared_fp="$(ssh-keygen -lf "$work/shared.pub" | cut -d' ' -f2)"
start_hub workstation build-server laptop dev-sandbox home-server mac-mini preview-runner qa-runner work-laptop gpu-worker
fleet_workstation() {
  all_signed_in "$1"
  printf '%s\n' '[dashboard]' 'providers = ["codex", "claude", "agy", "remarkable", "gh", "issue-tracker", "twg"]' >"$1/../config.toml"
}
fleet_home_server() {
  all_signed_in "$1"
  printf '%s\n' dana-ops >"$1/.github-login"
}
start_machine workstation fleet_workstation --display-name "Desktop" --hub "$connect_url" --hub-token-file "$work/workstation.token"
start_machine build-server codex_only --display-name "Build runner" --hub "$connect_url" --hub-token-file "$work/build-server.token"
start_machine laptop signed_in_mix --display-name "Travel laptop" --hub "$connect_url" --hub-token-file "$work/laptop.token"
laptop_pid="$last_pid"
for entry in "dev-sandbox:Dev sandbox" "home-server:Home server" "mac-mini:Mac mini" "preview-runner:Preview runner" "qa-runner:QA runner" "work-laptop:Work laptop" "gpu-worker:GPU worker"; do
  name="${entry%%:*}"
  setup=all_signed_in
  if [[ "$name" = home-server ]]; then setup=fleet_home_server; fi
  start_machine "$name" "$setup" --display-name "${entry#*:}" --hub "$connect_url" --hub-token-file "$work/$name.token"
done
hub_cards='document.querySelectorAll("#fleet-matrix .cell-btn").length === 61 && !document.querySelector("#fleet-matrix .cell-btn.busy")'
open_page "$hub_url" dark 1280 820 "$hub_cards"
stop_one "$laptop_pid" "$work/laptop/rt"
ab wait --fn 'document.querySelector("#machine-laptop")?.textContent.includes("Offline")'
ab wait 300
shot hub-dark
ab click '#col-gh'
ab click '#fleet-sync-col'
ab wait --fn 'document.querySelector("[role=dialog]")?.textContent.replace(/\s+/g, " ").includes("Account: dana · github.com")'
ab click 'button[aria-label="Source machine"]'
ab eval '[...document.querySelectorAll("[role=option]")].find(o => o.textContent.trim() === "Home server").click()'
ab wait --fn 'document.querySelector("[role=dialog]")?.textContent.replace(/\s+/g, " ").includes("Account: dana-ops · github.com")'
shot_viewport lease-dark
ab press Escape
ab wait --fn '!document.querySelector("[role=dialog]")'
ab click '#cell-build-server--gh'
ab fill '#provider-filter' 'IsTrk'
ab wait --fn 'document.querySelectorAll(".th-id").length === 1 && !!document.querySelector("#col-issue-tracker") && !!document.querySelector("#card-workstation--issue-tracker")'
ab eval 'if (document.querySelectorAll("#fleet-matrix tbody tr").length !== 10 || !document.querySelector("#machine-workstation").textContent.includes("7/7")) throw new Error("filter changed host totals")'
ab fill '#provider-filter' 'no-match'
ab wait --fn '!!document.querySelector(".machine-note") && !document.querySelector("#inspector-pane")'
ab press Escape
ab wait --fn '!!document.querySelector("#card-build-server--gh") && document.querySelectorAll(".th-id").length === 7'
ab click '#ssh'
ab wait --fn 'document.querySelectorAll("#ssh-page .ssh-host strong").length === 4'
shot_viewport ssh-dark
ab set viewport 390 844
ab eval 'if (document.documentElement.scrollWidth > innerWidth) throw new Error("SSH page horizontal overflow")'
shot_viewport ssh-phone
ab set viewport 1280 820
ab eval '[...document.querySelectorAll(".ssh-card button")].find(b=>b.textContent.trim().startsWith("Unlock ")).click()'
ab wait --fn '!!document.querySelector("[role=dialog]")'
ab eval 'document.querySelectorAll("[role=dialog] [role=checkbox]").forEach(box=>box.click())'
ab wait 300
shot_viewport ssh-unlock
for name in build-server dev-sandbox; do
  ab fill "[role=dialog] input[aria-label='Pin for $name']" "$(cat "$work/$name/pin")"
done
ab fill '#ssh-password' 'incorrect'
ab click '[role=dialog] button[type=submit]'
ab wait --fn 'document.querySelectorAll("[role=dialog] .targets small[role=status]").length >= 2 && [...document.querySelectorAll("[role=dialog] .targets small[role=status]")].filter(s=>s.textContent.includes("failed")).length === 2'
ab eval '[...document.querySelectorAll("[role=dialog] .targets button")].find(b=>b.textContent.includes("Retry")).click()'
ab wait --fn 'document.querySelectorAll("[role=dialog] [role=checkbox][aria-checked=true]").length === 1'
ab fill '#ssh-password' 'fixture'
ab click '[role=dialog] button[type=submit]'
ab wait --fn '!document.querySelector("#ssh-password")?.disabled && document.querySelectorAll("[role=dialog] .targets button").length === 1'
ab eval '[...document.querySelectorAll("[role=dialog] .targets button")].find(b=>b.textContent.includes("Retry")).click()'
ab wait --fn 'document.querySelectorAll("[role=dialog] [role=checkbox][aria-checked=true]").length === 1'
ab fill '#ssh-password' 'fixture'
ab press Enter
ab wait --fn '!document.querySelector("[role=dialog]") && document.querySelector("#ssh-page").textContent.includes("3/3 loaded")'
for name in build-server dev-sandbox; do
  SSH_AUTH_SOCK="$work/$name/home/agent.sock" ssh-add -l | grep -Fq "$shared_fp"
done
ab click '#ssh'
ab eval 'fetch("/api/upgrades/reconcile",{method:"POST",headers:{"content-type":"application/json"},body:JSON.stringify({latest:"9.9.0",containers:["build-server"]})}).then(r=>r.json())' >/dev/null
ab click '#upgrades'
ab wait --fn 'document.querySelector("[role=dialog]")?.textContent.includes("Latest release")'
ab wait --fn 'document.querySelector("#upgrade-machines-title")?.textContent === "Machines (10)" && !!document.querySelector("button[aria-label=\"Upgrade policy for Build runner (build-server)\"]")'
ab wait --fn 'document.querySelector("[role=dialog]")?.textContent.includes("Scroll for more machines")'
ab eval 'document.querySelector("[aria-labelledby=upgrade-machines-title]").focus()'
ab press End
ab wait --fn '(() => { const list = document.querySelector("[aria-labelledby=upgrade-machines-title]"); return list.scrollTop > 0 && list.scrollHeight - list.clientHeight - list.scrollTop < 2; })()'
ab press Home
ab wait --fn 'document.querySelector("[aria-labelledby=upgrade-machines-title]").scrollTop === 0'
ab eval 'document.querySelector("[aria-labelledby=upgrade-machines-title]").blur()'
ab wait 300
shot_viewport upgrades-dark
ab click '[role=dialog] button[aria-label="Upgrade policy for Build runner (build-server)"]'
ab wait --fn '[...document.querySelectorAll("[role=option]")].some(o=>o.textContent.trim()==="Manual")'
ab eval '[...document.querySelectorAll("[role=option]")].find(o=>o.textContent.trim()==="Manual").click()'
ab wait --fn '[...document.querySelectorAll("[role=dialog] button")].some(b=>b.textContent.trim()==="Upgrade")'
ab eval '[...document.querySelectorAll("[role=dialog] button")].find(b=>b.textContent.trim()==="Upgrade fleet").click()'
ab wait --fn 'document.querySelector("[role=dialog]")?.textContent.includes("Queued")'
ab press Escape
ab wait --fn '!document.querySelector("[role=dialog]")'
ab eval 'document.querySelector("#cell-build-server--codex").scrollIntoView({block:"center",inline:"nearest"})'
ab click '#cell-build-server--codex'
ab wait --fn '!!document.querySelector("#card-build-server--codex") && !document.querySelector("#ssh-summary")'
ab wait 300
shot hub-details-dark
ab click '#machine-build-server .host-pick'
ab wait --fn 'document.querySelector("#ssh-summary")?.textContent.includes("1/1 loaded") && !document.querySelector("#inspector-pane .card") && document.querySelector("#machine-build-server .host-pick").ariaPressed === "true"'
ab wait 300
shot hub-host-dark
ab click '#cell-build-server--gh'
ab wait --fn '!!document.querySelector("#card-build-server--gh") && !document.querySelector("#ssh-summary")'
ab eval 'if (document.querySelectorAll("#fleet-matrix tbody tr.healthy").length !== 8 || document.querySelectorAll("#fleet-matrix tbody tr.needs-attention").length !== 2) throw new Error("incorrect host grouping"); if (document.querySelector("#machine-laptop .host-dot.ok")) throw new Error("offline host shows green state");'
open_page "$hub_url" light 390 844 'document.querySelector("#machine-laptop")?.textContent.includes("Offline") && !document.querySelector(".badge.busy")'
ab wait --fn 'document.querySelector("#matrix-pane > [aria-hidden=true]")?.textContent.includes("Not available")'
ab eval 'for (const [id, label] of [["check-all", "Check all"], ["theme-toggle", "Theme"]]) { const button = document.getElementById(id); if (button?.innerText.trim() !== label || button.getBoundingClientRect().right > innerWidth) throw new Error("Missing phone toolbar label: " + label); }'
shot hub-phone
ab eval 'const scroll = document.querySelector(".matrix-scroll"); if (document.querySelector(".matrix-hint").hidden) throw new Error("Missing scroll cue"); scroll.scrollLeft = scroll.scrollWidth; if (!scroll.scrollLeft) throw new Error("Expected horizontal scrolling"); scroll.scrollLeft = 0;'
ab click "#upgrades"
ab wait --fn 'document.querySelector("[role=dialog]")?.textContent.includes("Queued")'
ab wait --fn 'document.querySelector("[role=dialog]")?.textContent.includes("Scroll for more machines")'
ab wait 300
shot_viewport upgrades-phone
ab press Escape
ab wait --fn '!document.querySelector("[role=dialog]")'
ab click '#cell-laptop--codex'
ab click '#card-laptop--codex .disclosure'
ab wait --fn '!!document.querySelector("#card-laptop--codex .facts")'
ab eval 'if (document.querySelector("#card-laptop--codex .slot-check button:not(:disabled)")) throw new Error("offline action enabled");'

# Exercise matrix ordering and live status movement without losing inspector selection.
ab eval 'const rows = [...document.querySelectorAll("#fleet-matrix tbody tr .host-name-text")].map(n => n.textContent); if (JSON.stringify(rows) !== JSON.stringify([...rows].sort((a,b) => a.localeCompare(b, undefined, { numeric: true, sensitivity: "base" })))) throw new Error("hosts not alphabetical"); const cols = [...document.querySelectorAll("#fleet-matrix thead th .th-id")].map(n => n.textContent.trim()); if (JSON.stringify(cols) !== JSON.stringify([...cols].sort((a,b) => a.localeCompare(b, undefined, { numeric: true, sensitivity: "base" })))) throw new Error("providers not alphabetical");'
ab eval 'document.querySelector("#cell-workstation--codex").scrollIntoView({block:"center",inline:"nearest"})'
ab click '#cell-workstation--codex'
ab click '#card-workstation--codex button[data-focus="logout"]'
ab wait --fn '[...document.querySelectorAll("#card-workstation--codex .confirm button")].some(b=>b.textContent.trim()==="Sign out")'
ab eval '[...document.querySelectorAll("#card-workstation--codex .confirm button")].find(b=>b.textContent.trim()==="Sign out").click()'
ab wait --fn 'document.querySelector("#machine-workstation.needs-attention") && !!document.querySelector("#cell-workstation--codex.warn") && !!document.querySelector("#card-workstation--codex")'
ab eval 'if (document.querySelectorAll("#fleet-matrix tbody tr.healthy").length !== 7) throw new Error("healthy count not updated"); if (document.documentElement.scrollWidth > innerWidth) throw new Error("horizontal overflow");'

# Select two different targets, including individual and fleet-wide opt-out.
ab eval 'document.querySelector("#cell-build-server--codex").scrollIntoView({block:"center",inline:"nearest"})'
ab click '#cell-build-server--codex'
ab click '#card-build-server--codex button[data-focus="logout"]'
ab wait --fn '[...document.querySelectorAll("#card-build-server--codex .confirm button")].some(b=>b.textContent.trim()==="Sign out")'
ab eval '[...document.querySelectorAll("#card-build-server--codex .confirm button")].find(b=>b.textContent.trim()==="Sign out").click()'
ab wait --fn '!!document.querySelector("#card-build-server--codex .slot-signin button:not(:disabled)")'
open_page "$hub_url" dark 1280 880 '!!document.querySelector("#fleet-matrix")'
ab click '#cell-workstation--codex'
ab wait --fn '!!document.querySelector("#card-workstation--codex .slot-signin button:not(:disabled)")'
ab eval 'const refs = [...document.querySelectorAll(".mark svg [id]")].map(el => el.id); if (!refs.length || new Set(refs).size !== refs.length) throw new Error("provider marks share SVG IDs");'
ab click '#card-workstation--codex .slot-signin button'
ab wait --fn 'document.querySelector("[role=dialog]")?.textContent.includes("Will sign in on 2 machines")'
ab eval "window.scrollTo(0, 0)"
ab wait 300
shot_viewport fleet-dark
ab click '[role=dialog] .targets label:first-child'
ab wait --fn 'document.querySelector("[role=dialog]")?.textContent.includes("Will sign in on 1 machine")'
ab click '#fleet-all'
ab wait --fn '!document.querySelector("[role=dialog] .targets")'
ab click '[role=dialog] button[aria-label="Sign-in method"]'
ab wait --fn '[...document.querySelectorAll("[role=option]")].some(o=>o.textContent.includes("Browser"))'
ab eval '[...document.querySelectorAll("[role=option]")].find(o=>o.textContent.includes("Browser")).click()'
ab click '#fleet-all'
ab click '#fleet-start'
ab wait --fn 'document.querySelector("[role=dialog] .code")?.textContent === "K7QF-2MXR"'
ab press Escape
ab wait --fn '!document.querySelector("[role=dialog]")'
ab click '#tokens'
ab wait --fn '!!document.querySelector("#token-name") && document.querySelector("#token-example")?.textContent.includes("agent-auth remote")'
ab fill '#token-name' 'Build runner'
shot_viewport tokens-dark
ab click '#tokens-page button[type=submit]'
ab wait --fn '!!document.querySelector("#tokens-page .token")'
ab click '#tokens-page .token button'
ab wait --fn '[...document.querySelectorAll("[role=alertdialog] button")].some(b=>b.textContent.trim()==="Delete token")'
ab eval '[...document.querySelectorAll("[role=alertdialog] button")].find(b=>b.textContent.trim()==="Delete token").click()'
ab wait --fn '!document.querySelector("#tokens-page .token")'

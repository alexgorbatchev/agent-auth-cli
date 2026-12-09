#!/usr/bin/env bash
# Retake the README screenshots of the web dashboard.
#
# Runs `agent-auth dashboard serve` against the offline stand-in providers in this directory, in
# an isolated temporary home and runtime directory, and captures pages with agent-browser.
# Requires: cargo, python3, curl, agent-browser.
#
# Usage: scripts/screenshots/take.sh [output-dir]   (default: docs/screenshots)
set -euo pipefail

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
session="agent-auth-shots-$$"
server_pid=""

stop_server() {
  if [ -n "$server_pid" ]; then
    # Cancel any sign-in the scenario started so its worker and provider child exit.
    "$bin" --runtime-dir "$work/rt" --json session list 2>/dev/null \
      | python3 -I -c 'import json,sys; [print(s["session_id"]) for s in json.load(sys.stdin)["sessions"]]' 2>/dev/null \
      | while read -r sid; do "$bin" --runtime-dir "$work/rt" session cancel "$sid" >/dev/null 2>&1 || true; done
    kill -TERM "$server_pid" 2>/dev/null || true
    wait "$server_pid" 2>/dev/null || true
    server_pid=""
  fi
}
cleanup() {
  agent-browser --session "$session" close >/dev/null 2>&1 || true
  stop_server
  rm -rf "$work"
}
trap cleanup EXIT

ab() { agent-browser --session "$session" "$@" >/dev/null; }

# Start a fresh dashboard whose providers are in the state the setup function writes.
start_dashboard() {
  local setup="$1"
  stop_server
  rm -rf "$work/home" "$work/rt"
  mkdir -p "$work/home/.codex" "$work/rt"
  "$setup" "$work/home"
  local port
  port="$(python3 -I -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
  AGENT= "$bin" --runtime-dir "$work/rt" dashboard serve --listen "127.0.0.1:$port" --home "$work/home" \
    --provider-bin "codex=$here/fake-codex" --provider-bin "claude=$here/fake-claude" \
    --provider-bin "agy=$here/fake-agy" >"$work/serve.log" 2>&1 &
  server_pid=$!
  for _ in $(seq 1 80); do
    curl -fs -o /dev/null "http://127.0.0.1:$port/" && break
    kill -0 "$server_pid" 2>/dev/null || { cat "$work/serve.log" >&2; exit 1; }
    sleep 0.25
  done
  dashboard_url="$(AGENT= "$bin" --runtime-dir "$work/rt" --json dashboard url \
    | python3 -I -c 'import json,sys; d=json.load(sys.stdin); print(d.get("url") or d["dashboard"]["url"])')"
}

# Open the dashboard at the given size and colour scheme and wait for its startup checks.
open_page() {
  local scheme="$1" width="$2" height="$3"
  agent-browser --session "$session" close >/dev/null 2>&1 || true
  ab --color-scheme "$scheme" open "about:blank"
  ab set viewport "$width" "$height"
  ab open "$dashboard_url"
  ab wait --fn '[...document.querySelectorAll(".card")].length === 3 && !document.querySelector(".badge.busy")'
  ab wait 500
}

shot() { ab screenshot --full "$out/$1.png"; echo "wrote $out/$1.png"; }

signed_in_mix() {
  local home="$1"
  printf '%s' '{"type":"chatgpt","email":"dana@example.com","planType":"pro","workspaceName":"Acme"}' >"$home/.codex/auth.json"
  printf '%s' '{"loggedIn":true,"authMethod":"claudeai","email":"dana@example.com","subscriptionType":"max","orgName":"Acme"}' >"$home/.claude-auth.json"
}
all_signed_out() { :; }

start_dashboard signed_in_mix
open_page dark 960 720
shot dashboard-dark
open_page light 390 844
shot dashboard-phone

start_dashboard all_signed_out
open_page dark 960 720
ab select '#card-codex select.menu' device
ab wait --fn '!!document.querySelector("#card-codex .code")'
ab wait 300
shot sign-in-dark

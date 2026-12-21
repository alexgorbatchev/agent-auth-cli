# Two disposable agents share a public identity but use different names and passphrases.
set -o pipefail
umask 077
pids=()
cleanup() {
    for pid in "${pids[@]}"; do kill "$pid" 2>/dev/null || true; done
    for pid in "${pids[@]}"; do wait "$pid" || true; done
}
trap cleanup EXIT
printf '[dashboard]\nproviders=[]\n' >config.toml
ssh-keygen -q -t ed25519 -N fixture-passphrase -C test -f original
fp=$(ssh-keygen -lf original.pub | cut -d' ' -f2)
for host in alpha beta; do
    AGENT=1 "$bin" dashboard enroll "$host" --token-file "$host.token" | sed -n 's/^machines_line://p' >>machines
done
AGENT=1 "$bin" --runtime-dir hub-rt dashboard hub --machines machines --listen 127.0.0.1:0 \
    --connect-listen 127.0.0.1:0 --token-file admin >hub.out 2>hub.log &
pids+=("$!")
for _ in {1..100}; do
    grep -q '^connect_listen:' hub.out && break
    sleep .05
done
connect="http://$(sed -n 's/^connect_listen://p' hub.out)"
export AGENT_AUTH_URL="http://$(sed -n 's/^listen://p' hub.out)"
export AGENT_AUTH_TOKEN_FILE="$HOME/cli"
"$bin" token --dashboard-token-file admin create test --output cli
"$bin" token --dashboard-token-file admin create update --upgrades --output upgrade
for host in alpha beta; do
    root="$HOME/$host"
    mkdir -p "$root/.ssh"
    cp original "$root/.ssh/key-$host"
    cp original.pub "$root/.ssh/key-$host.pub"
    if [ "$host" = beta ]; then
        ssh-keygen -q -p -P fixture-passphrase -N different -f "$root/.ssh/key-beta" >/dev/null
    fi
    ssh-agent -D -a "$root/agent" >/dev/null &
    pids+=("$!")
    HOME="$root" "$bin" ssh identity >"$host.pin"
    HOME="$root" AGENT_AUTH_SSH_SOCKET="$root/agent" "$bin" --runtime-dir "$root/rt" dashboard serve \
        --config "$HOME/config.toml" --listen 127.0.0.1:0 --hub "$connect" --hub-token-file "$HOME/$host.token" >"$host.out" 2>"$host.log" &
    pids+=("$!")
done
for _ in {1..100}; do
    "$bin" --json remote ssh list >inventory && break
    sleep .05
done
python3 -Ic '
import json, sys
data = json.load(open("inventory"))
assert not data["errors"] and list(data["groups"]) == [sys.argv[1]], data
assert [r["key"]["file"] for r in data["groups"][sys.argv[1]]] == ["key-alpha","key-beta"]
' "$fp"
if AGENT_AUTH_TOKEN_FILE="$HOME/upgrade" "$bin" remote ssh list --machine alpha; then exit 1; fi
if "$bin" remote ssh add "$fp"; then exit 1; fi
if "$bin" remote ssh add "$fp" --all-machines --passphrase-stdin </dev/null; then exit 1; fi
"$bin" remote ssh trust alpha "$(cat alpha.pin)"
"$bin" remote ssh trust alpha "$(cat alpha.pin)"
"$bin" remote ssh trust beta "$(cat alpha.pin)"
if "$bin" remote ssh trust beta "$(cat beta.pin)"; then exit 1; fi
if echo different | "$bin" remote ssh add "$fp" --machine beta --passphrase-stdin; then exit 1; fi
"$bin" remote ssh trust beta "$(cat beta.pin)" --replace
"$bin" remote --machine alpha ssh name "${fp:7:12}" shared
"$bin" remote ssh list --machine beta | grep -F shared
AGENT=1 "$bin" remote ssh request shared --machine alpha --machine beta | grep -F awaiting_user
"$bin" remote ssh list | grep -F 'unlock requested'
printf '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"remote_ssh_list","arguments":{}}}\n' |
    "$bin" mcp serve | python3 -Ic '
import json, sys
result = json.load(sys.stdin)["result"]["structuredContent"]
assert len(result["agents"]) == 2
rows = result["groups"][sys.argv[1]]
assert len(rows) == 2 and all(r["key"]["requested"] for r in rows)
' "$fp"
if echo fixture-passphrase | "$bin" --json remote ssh add shared --machine alpha --machine beta --passphrase-stdin --lifetime 8h >partial; then exit 1; fi
python3 -Ic '
import json
data = json.load(open("partial"))
assert data["results"] == {"alpha":"ok"} and list(data["errors"]) == ["beta"], data
'
SSH_AUTH_SOCK="$HOME/alpha/agent" ssh-add -l | grep -F "$fp"
if SSH_AUTH_SOCK="$HOME/beta/agent" ssh-add -l | grep -F "$fp"; then exit 1; fi
echo different | "$bin" remote ssh add shared --all-machines --passphrase-stdin | grep -F unchanged
SSH_AUTH_SOCK="$HOME/beta/agent" ssh-add -l | grep -F "$fp"
"$bin" remote ssh remove shared --machine alpha
SSH_AUTH_SOCK="$HOME/beta/agent" ssh-add -l | grep -F "$fp"
"$bin" remote ssh remove shared --all-machines | grep -F unchanged
if grep -F 'fixture-passphrase' ./*.log ./*.out partial; then exit 1; fi

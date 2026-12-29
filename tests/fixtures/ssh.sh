# Run by tests/ssh.rs with an empty environment and disposable HOME.
set -o pipefail
umask 077
mkdir .ssh
export SSH_AUTH_SOCK="$HOME/socket"
export AGENT_AUTH_SSH_SOCKET="$SSH_AUTH_SOCK"
ssh-agent -D -a "$SSH_AUTH_SOCK" >/dev/null &
agent=$!
outside=$(mktemp -d /tmp/aa-out-XXXXXX)
cleanup() {
    if [ -n "${server:-}" ]; then
        kill "$server" 2>/dev/null || true
        wait "$server" || true
    fi
    kill "$agent" 2>/dev/null || true
    wait "$agent" || true
    rm -rf "$outside"
}
trap cleanup EXIT
machine_pin=$(env -u AGENT_AUTH_SSH_SOCKET -u SSH_AUTH_SOCK "$bin" ssh identity)
test "$machine_pin" = "$("$bin" ssh identity)"
chmod 0644 .local/state/agent-auth/ssh/identity
if "$bin" ssh identity; then exit 1; fi
chmod 0600 .local/state/agent-auth/ssh/identity
ssh-keygen -q -t ed25519 -N fixture-passphrase -C test -f .ssh/work
fp=$(ssh-keygen -lf .ssh/work.pub | cut -d' ' -f2)
unset AGENT_AUTH_SSH_SOCKET
"$bin" ssh list | grep -F "$fp"
if SSH_CONNECTION=remote "$bin" ssh list; then exit 1; fi
if SSH_CLIENT=remote AGENT_AUTH_SSH_SOCKET="$SSH_AUTH_SOCK" "$bin" ssh list; then exit 1; fi
ln -s "$SSH_AUTH_SOCK" alias
if SSH_CONNECTION=remote AGENT_AUTH_SSH_SOCKET="$HOME/alias" "$bin" ssh list; then exit 1; fi
if AGENT_AUTH_SSH_SOCKET=relative "$bin" ssh list; then exit 1; fi
AGENT_AUTH_SSH_SOCKET="$HOME/missing" "$bin" ssh list | grep -F unavailable
export AGENT_AUTH_SSH_SOCKET="$SSH_AUTH_SOCK"
chmod 0644 .ssh/work
if "$bin" ssh list | grep -F "$fp"; then exit 1; fi
chmod 0600 .ssh/work
# Valid home-scoped symlinks follow alphabetical tie-breaking and can be unlocked.
mkdir -p .dotfiles/tools/ssh
ssh-keygen -q -t rsa -b 2048 -N fixture-passphrase -C linked -f .dotfiles/tools/ssh/id_rsa
chmod 0600 .dotfiles/tools/ssh/id_rsa
linked_fp=$(ssh-keygen -lf .dotfiles/tools/ssh/id_rsa.pub | cut -d' ' -f2)
ln -s "$HOME/.dotfiles/tools/ssh/id_rsa" .ssh/id_rsa
ln -s "$HOME/.dotfiles/tools/ssh/id_rsa.pub" .ssh/id_rsa.pub
"$bin" ssh list | grep -F "$linked_fp"
"$bin" ssh list | grep -F '~/.ssh/id_rsa'
"$bin" --json ssh list | grep -F '"file":"id_rsa"'
printf 'fixture-passphrase\n' | "$bin" ssh add "$linked_fp" --lifetime 30m --passphrase-stdin
ssh-add -l | grep -F "$linked_fp"
"$bin" ssh remove "$linked_fp"
rm .ssh/id_rsa .ssh/id_rsa.pub
# Unsafe symlinks (escaping $HOME, broken, or loose target permissions) are rejected.
ssh-keygen -q -t ed25519 -N '' -C outside -f "$outside/ext"
chmod 0600 "$outside/ext"
ext_fp=$(ssh-keygen -lf "$outside/ext.pub" | cut -d' ' -f2)
ln -s "$outside/ext" .ssh/ext
ln -s "$outside/ext.pub" .ssh/ext.pub
if "$bin" ssh list | grep -F "$ext_fp"; then exit 1; fi
rm .ssh/ext .ssh/ext.pub
ln -s "$HOME/.dotfiles/tools/ssh/missing" .ssh/broken
ln -s "$HOME/.dotfiles/tools/ssh/missing.pub" .ssh/broken.pub
chmod 0644 .dotfiles/tools/ssh/id_rsa
ln -s "$HOME/.dotfiles/tools/ssh/id_rsa" .ssh/loose
ln -s "$HOME/.dotfiles/tools/ssh/id_rsa.pub" .ssh/loose.pub
if "$bin" ssh list | grep -F "$linked_fp"; then exit 1; fi
rm .ssh/broken .ssh/broken.pub .ssh/loose .ssh/loose.pub
# Alphabetical tie-breaking across regular and valid symlinked copies.
ln -s work .ssh/alt
ln -s work.pub .ssh/alt.pub
cp .ssh/work .ssh/duplicate
ln -s work.pub .ssh/duplicate.pub
"$bin" ssh list | grep -F '~/.ssh/alt'
rm .ssh/alt .ssh/alt.pub .ssh/duplicate .ssh/duplicate.pub
cp .ssh/work .ssh/aaa
cp .ssh/work.pub .ssh/aaa.pub
"$bin" ssh list | grep -F '~/.ssh/aaa'
printf 'invalid\n' >.ssh/aaa
if "$bin" ssh add "$fp" --passphrase-stdin </dev/null; then exit 1; fi
rm .ssh/aaa .ssh/aaa.pub
if AGENT_AUTH_SSH_SOCKET="$HOME/missing" "$bin" ssh add "$fp" --passphrase-stdin </dev/null; then exit 1; fi
ssh-keygen -q -t rsa -b 2048 -N '' -C test -f .ssh/rsa
rsa=$(ssh-keygen -lf .ssh/rsa.pub | cut -d' ' -f2)
"$bin" ssh add "$rsa" --lifetime 1d --passphrase-stdin </dev/null
ssh-add -l | grep -F "$rsa"
"$bin" ssh remove "$rsa"
ssh-keygen -q -t ed25519 -N '' -C test -f .ssh/other
cp .ssh/work.pub saved
cp .ssh/other.pub .ssh/work.pub
mv .ssh/other.pub other
if "$bin" ssh add "$(ssh-keygen -lf other | cut -d' ' -f2)" --passphrase-stdin </dev/null; then exit 1; fi
mv saved .ssh/work.pub
mv other .ssh/other.pub
"$bin" ssh name "$(ssh-keygen -lf .ssh/other.pub | cut -d' ' -f2)" work
"$bin" ssh name "$fp" work
if "$bin" ssh remove work; then exit 1; fi
if "$bin" ssh name "$fp" ' bad'; then exit 1; fi
if "$bin" ssh name "$fp" 'SHA256:test'; then exit 1; fi
if "$bin" ssh name "$fp" "$(printf 'one\ntwo')"; then exit 1; fi
rm .ssh/other.pub
ssh-add .ssh/other
"$bin" ssh list | grep -F 'agent only'
"$bin" ssh remove "$(ssh-keygen -lf .ssh/other | cut -d' ' -f2)"
if printf 'first\nsecond\n' | "$bin" ssh add work --passphrase-stdin; then exit 1; fi
if "$bin" ssh add work </dev/null; then exit 1; fi
if "$bin" ssh add work --lifetime 99999999d --passphrase-stdin </dev/null; then exit 1; fi
if printf '%1024s' x | "$bin" ssh add work --passphrase-stdin; then exit 1; fi
"$bin" ssh list | grep -F 'not loaded'
if echo wrong | "$bin" ssh add work --passphrase-stdin; then exit 1; fi
if echo wrong | "$bin" ssh add work --lifetime 2x --passphrase-stdin; then exit 1; fi
if "$bin" ssh remove missing; then exit 1; fi
printf 'fixture-passphrase\r\n' | "$bin" ssh add work --lifetime 30m --passphrase-stdin
ssh-add -l | grep -F "$fp"
"$bin" ssh add work | grep unchanged
"$bin" ssh remove work
test -f .ssh/work
python3 -I - <<'PY'
import os, pty, select, subprocess, termios, time
master, slave = pty.openpty()
with subprocess.Popen([os.environ["bin"], "ssh", "add", "work"], stdin=slave, stdout=slave, stderr=slave) as child:
    try:
        assert select.select([master], [], [], 5)[0]
        assert b"passphrase" in os.read(master, 1024)
        deadline = time.monotonic() + 5
        while termios.tcgetattr(slave)[3] & termios.ECHO:
            assert time.monotonic() < deadline, "terminal echo remained enabled"
            time.sleep(.01)
        os.write(master, b"fixture-passphrase\n")
        assert child.wait(timeout=10) == 0
        assert termios.tcgetattr(slave)[3] & termios.ECHO
        assert b"fixture-passphrase" not in os.read(master, 4096)
    finally:
        if child.poll() is None:
            child.kill()
        os.close(slave)
        os.close(master)
PY
ssh-add -l | grep -F "$fp"
"$bin" ssh remove work
printf '[dashboard]\nproviders=[]\n' >config.toml
"$bin" --runtime-dir "$HOME/rt" dashboard serve --listen 127.0.0.1:0 --config config.toml --token-file "$HOME/admin" >server.log &
server=$!
for _ in {1..100}; do
    if "$bin" --runtime-dir "$HOME/rt" --json dashboard url >url 2>/dev/null; then break; fi
    sleep .05
done
AGENT_AUTH_URL=$(python3 -Ic 'import json; print(json.load(open("url"))["url"].split("#")[0])')
export AGENT_AUTH_URL
export AGENT_AUTH_TOKEN_FILE="$HOME/cli"
"$bin" token --dashboard-token-file "$HOME/admin" create test --output "$HOME/cli"
pin=$("$bin" ssh identity)
if "$bin" remote ssh trust local not-a-pin; then exit 1; fi
if "$bin" remote --machine local ssh list --standalone; then exit 1; fi
"$bin" remote ssh trust local "$pin"
"$bin" remote ssh list --standalone | grep -F "$fp"
mcp() {
    printf '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"%s","arguments":%s}}\n' "$1" "$2" |
        "$bin" mcp serve --url "$AGENT_AUTH_URL" --token-file "$HOME/cli"
}
args="{\"fingerprint\":\"$fp\"}"
mcp remote_ssh_request '{"fingerprint":"SHA256:none"}' | grep '"isError":true'
mcp remote_ssh_remove "$args" | grep '"isError":true'
# A repeated request renews the marker without creating another entry.
mcp remote_ssh_request "$args" | grep awaiting_user
mcp remote_ssh_request "$args" | grep awaiting_user
mcp remote_ssh_list '{}' | grep '"requested":true'
mcp remote_ssh_name "{\"fingerprint\":\"$fp\",\"name\":\"office\"}" | grep '"status":"ok"'
echo fixture-passphrase | "$bin" remote ssh add office --standalone --passphrase-stdin --lifetime 1h
ssh-add -l | grep -F "$fp"
mcp ssh_list '{}' | grep '"loaded":true'
mcp remote_ssh_request "$args" | grep '"isError":true'
mcp remote_ssh_remove "$args" | grep '"status":"ok"'
"$bin" remote ssh name "$fp" laptop --standalone
"$bin" --json ssh list | grep 'laptop'
if ssh-add -l | grep -F "$fp"; then exit 1; fi

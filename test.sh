#!/bin/sh
# Unit tests, plus integration tests against throwaway SSH servers in Docker:
# "outer" is reachable from here, "inner" runs systemd behind it.
set -eu
cd "$(dirname "$0")"
[ -d /opt/homebrew/opt/rustup/bin ] && PATH="/opt/homebrew/opt/rustup/bin:$PATH"
keys=$(mktemp -d)
net="cssh-test-$$"
cleanup() {
    docker rm -f "$net-outer" "$net-inner" >/dev/null 2>&1 || true
    docker network rm "$net" >/dev/null 2>&1 || true
    [ -z "${SSH_AGENT_PID:-}" ] || ssh-agent -k >/dev/null
    rm -r "$keys"
}
unset SSH_AGENT_PID
trap cleanup EXIT

# Compile while the servers build and start.
cargo test -q -p cssh-protocol -p cssh-gateway --no-run &
build=$!
docker build -q -t cssh-test-sshd tests/sshd >/dev/null &
outer=$!
docker build -q -t cssh-test-systemd tests/systemd >/dev/null
wait "$outer"
docker network create "$net" >/dev/null
docker run -d --privileged --tmpfs /run --tmpfs /tmp --name "$net-inner" \
    --network "$net" --network-alias inner cssh-test-systemd >/dev/null
docker run -d --name "$net-outer" --network "$net" -p 127.0.0.1::22 cssh-test-sshd >/dev/null

# A private agent and key, so the tests never use yours.
eval "$(ssh-agent -s)" >/dev/null
ssh-keygen -q -t ed25519 -N '' -f "$keys/id"
ssh-add -q "$keys/id"
docker exec -i -u tester "$net-outer" sh -c \
    'umask 077; mkdir ~/.ssh; cat > ~/.ssh/authorized_keys' < "$keys/id.pub"
CSSH_TEST_KEY="$keys/id"
CSSH_TEST_PORT=$(docker port "$net-outer" 22 | head -n1 | sed 's/.*://')
export CSSH_TEST_KEY CSSH_TEST_PORT

tries=0
until docker exec "$net-inner" systemctl is-active -q ssh 2>/dev/null; do
    tries=$((tries + 1))
    [ "$tries" -lt 100 ] || { echo "The systemd test server did not start" >&2; exit 1; }
    sleep 0.2
done
wait "$build"
cargo test -p cssh-protocol -p cssh-gateway -- --include-ignored

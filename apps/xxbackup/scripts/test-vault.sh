#!/bin/sh
# Test a service that gets the password of its repository from a key service (SEC-8): OpenBao, which speaks
# as HashiCorp Vault does, wraps it. Once the policy is taken away, backups stop and say why, and the
# password of a person still opens the repository. XXBACKUP_LINUX is a folder with Linux builds of xxbackup
# and xxbackupd. Linux can do without it and builds them.
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
if [ "${1:-}" != inside ]; then
    programs=${XXBACKUP_LINUX:-}
    if [ -z "$programs" ]; then
        [ "$(uname -s)" = Linux ] || { echo "set XXBACKUP_LINUX to a folder with Linux builds" >&2; exit 1; }
        (cd "$root" && cargo build --locked -p xxbackup -p xxbackupd)
        programs=${CARGO_TARGET_DIR:-$root/../../target}/debug
    fi
    programs=$(CDPATH='' cd -- "$programs" && pwd)
    docker build -q -t xxbackup-vault - >/dev/null <<'DOCKER'
FROM alpine:3.23 AS alpine
RUN apk add --no-cache openbao && mkdir /take && cp /usr/bin/bao /lib/ld-musl-*.so.1 /take/
FROM debian:trixie-slim
COPY --from=alpine /take/ /lib/
RUN ln -s /lib/bao /usr/local/bin/bao
DOCKER
    # Its memory cannot be locked without a right that a test does not need.
    exec docker run --rm --name "xxbackup-vault-$$" -e BAO_DISABLE_MLOCK=true \
        -v "$programs/xxbackup:/usr/local/bin/xxbackup:ro" -v "$programs/xxbackupd:/usr/local/bin/xxbackupd:ro" \
        -v "$root/scripts/test-vault.sh:/test.sh:ro" xxbackup-vault sh /test.sh inside
fi

[ -f /.dockerenv ] || { echo "this part belongs in the container" >&2; exit 1; }
umask 077
mkdir /work && cd /work
fail() {
    echo "FAILED: $*" >&2
    tail -n 20 bao.log service.log >&2 || true
    exit 1
}
within() { # COMMAND...
    tries=0
    until "$@" >/dev/null 2>&1; do
        tries=$((tries + 1))
        [ "$tries" -lt 100 ] || fail "waited too long for: $*"
        sleep 0.2
    done
}
export BAO_ADDR=http://127.0.0.1:8200
bao server -dev -dev-root-token-id=owner > bao.log 2>&1 &
bao=$!
service=
# shellcheck disable=SC2329 # the trap runs it
stop() { kill "$bao" "$service" 2>/dev/null || true; }
trap stop 0
within bao status

echo "The owner makes a key in the key service, and one right to use it"
as_owner() { BAO_TOKEN=owner bao "$@"; }
as_owner secrets enable transit >/dev/null
as_owner write -f transit/keys/xxbackup >/dev/null
echo 'path "transit/decrypt/xxbackup" { capabilities = ["update"] }' | as_owner policy write xxbackup - >/dev/null
as_owner token create -policy=xxbackup -no-default-policy -field=token > right

echo "The computer gets a password of its own, which only the key service can unwrap"
mkdir src && echo "a file" > src/a
echo "of a person" > person
export XXB_CACHE_DIR=/work/cache
xxbackup --repo repo --password-file person init -q
head -c 32 /dev/urandom | base64 > computer
xxbackup --repo repo --password-file person key add --new-password-file computer >/dev/null
as_owner write -field=ciphertext transit/encrypt/xxbackup plaintext=- < computer > wrapped
grep -q '^vault:v1:' wrapped || fail "nothing is wrapped"
cp computer /tmp/canary && rm computer

echo "The service unwraps it when it needs it"
export XXB_DAEMON_SOCKET=/work/run/daemon.sock
BAO_TOKEN=$(cat right) xxbackupd --config config --socket "$XXB_DAEMON_SOCKET" --state state 2> service.log &
service=$!
within xxbackup daemon status
xxbackup --repo /work/repo \
    --password-command "bao write -field=plaintext transit/decrypt/xxbackup ciphertext=@/work/wrapped" daemon add nas
xxbackup daemon backup nas /work/src --follow || fail "no backup"

echo "Without the right there is no new backup, and the reason is told"
as_owner policy delete xxbackup >/dev/null
echo more > src/b
if xxbackup daemon backup nas /work/src --follow > out 2>&1; then cat out; fail "it still has the key"; fi
cat out
grep -q "permission denied" out || fail "the reason is missing"
[ "$(xxbackup --repo repo --password-file person snapshots --json | grep -o '"id"' | wc -l)" = 1 ] || fail "another snapshot"

echo "The password was written nowhere"
if grep -rqF "$(cat /tmp/canary)" /work; then fail "it is in a file"; fi

echo "In an emergency a person gets everything back without the key service"
kill "$bao"
xxbackup --repo repo --password-file person restore latest:/work/src --target back -q
[ "$(cat back/a)" = "a file" ] || fail "the restore differs"
xxbackup --repo repo --password-file person check --read-data -q
echo "Keys from a key service passed."

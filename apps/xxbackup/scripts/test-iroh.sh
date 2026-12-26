#!/bin/sh
# Test a server that is reached by its ID, between two networks that cannot see each other, each behind its
# own address translation (XS-3). It needs the internet: the lookup and the relays are those of number 0,
# the makers of iroh. They see the made-up IDs and the addresses, but not what goes through.
# XXBACKUP_LINUX is the program to test. Linux can do without it and builds one.
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
program=${XXBACKUP_LINUX:-}
if [ -z "$program" ]; then
    [ "$(uname -s)" = Linux ] || { echo "set XXBACKUP_LINUX to a Linux build of xxbackup" >&2; exit 1; }
    (cd "$root" && cargo build --locked -p xxbackup)
    program=${CARGO_TARGET_DIR:-$root/../../target}/debug/xxbackup
fi
program=$(CDPATH='' cd -- "$(dirname -- "$program")" && pwd)/$(basename -- "$program")
fail() {
    echo "FAILED: $*" >&2
    mkdir -p "$root/debug-logs"; docker cp "$home:/tmp/log" "$root/debug-logs/server-$mode.log" || true; docker cp "$away:/tmp/log" "$root/debug-logs/client-$mode.log" || true
    # Whether something still goes through tells slow from stuck.
    for name in "$home" "$away"; do
        docker exec "$name" sh -c 'grep eth0 /proc/net/dev; sleep 5; grep eth0 /proc/net/dev' >&2 || true
    done
    docker exec "$home" du -s /backups >&2 || true
    docker logs -t "$home" 2>&1 | tail -n 60 >&2 || true
    exit 1
}
docker build -q -t xxbackup-iroh - >/dev/null <<'DOCKER'
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates iproute2 iputils-ping
DOCKER
mode=${DEBUG_NO_DIRECT:+relay}; mode=${mode:-normal}
home=xxbackup-iroh-home-$$
away=xxbackup-iroh-away-$$
# shellcheck disable=SC2329 # the trap runs it
clean() {
    docker stop -t 1 "$home" "$away" >/dev/null 2>&1 || true
    docker network rm "$home" "$away" >/dev/null 2>&1 || true
}
trap clean 0
trap 'exit 1' HUP INT TERM
for name in "$home" "$away"; do docker network create "$name" >/dev/null; done
begin() { # NAME SCRIPT
    docker run -d --rm --init -e DEBUG_LOG=/tmp/log ${DEBUG_NO_DIRECT:+-e DEBUG_NO_DIRECT=1} --name "$1" --network "$1" -v "$program:/usr/local/bin/xxbackup:ro" \
        xxbackup-iroh sh -c "$2" >/dev/null
}
begin "$away" 'exec sleep 3000'
on_laptop() { docker exec "$away" "$@"; }
laptop=$(on_laptop xxbackup serve --id)
begin "$home" "mkdir -p /backups && exec xxbackup serve --listen --append-only --restrict-to-path /backups --allow $laptop"
server=$(docker exec "$home" xxbackup serve --id)

address=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$home")
if on_laptop ping -c 1 -W 2 "$address" >/dev/null 2>&1; then fail "the two networks see each other"; fi
echo "The laptop cannot reach $address"

on_laptop sh -c "umask 077; echo 'correct horse' > /root/password; mkdir /data
    head -c 50000000 /dev/urandom > /data/large; echo small > /data/small"
backup() {
    on_laptop timeout 90 xxbackup --repo "iroh://$server/backups/laptop$round" --password-file /root/password "$@"
}
round=1
# The lookup needs a moment to know a new server.
tries=0
until backup init -q; do
    tries=$((tries + 1))
    [ "$tries" -lt 6 ] || fail "the server cannot be reached"
    sleep 5
done
# Which way the data takes differs from one time to the next.
while :; do
    begun=$(date +%s)
    backup backup /data || fail "no backup in round $round"
    echo "50 MB went over within $(($(date +%s) - begun)) s"
    backup restore latest:/data --target "/back$round" -q || fail "no restore in round $round"
    on_laptop sh -c "cmp /data/large /back$round/large && cmp /data/small /back$round/small" || fail "the files differ"
    backup check -q || fail "the repository is damaged"
    [ "$round" -lt 5 ] || break
    round=$((round + 1))
    backup init -q || fail "no repository in round $round"
done
docker logs -t "$home" 2>&1 | tail -n 60
mkdir -p "$root/debug-logs"; docker cp "$home:/tmp/log" "$root/debug-logs/server-$mode.log"; docker cp "$away:/tmp/log" "$root/debug-logs/client-$mode.log"
echo "A server behind another router passed."

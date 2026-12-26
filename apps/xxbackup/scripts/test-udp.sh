#!/bin/sh
# Compare a copy over UDP (XS-5) with one over TCP through ssh, on a line with 100 ms there and back that
# loses 0.5 % of all packets. Then with a firewall, and with one that closes in the middle of a copy.
# It needs Linux with root for the line: two network namespaces, each with an end of it. Nothing
# outside of them changes. XXBACKUP_LINUX is the program to test, or this builds one with --release.
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
[ "$(uname -s)" = Linux ] || { echo "this needs Linux" >&2; exit 1; }
program=${XXBACKUP_LINUX:-}
if [ -z "$program" ]; then
    (cd "$root" && cargo build --locked --release -p xxbackup)
    program=${CARGO_TARGET_DIR:-$root/../../target}/release/xxbackup
fi
program=$(CDPATH='' cd -- "$(dirname -- "$program")" && pwd)/$(basename -- "$program")
size=${SIZE_MB:-200}
as_root() { if [ "$(id -u)" = 0 ]; then "$@"; else sudo "$@"; fi; }
lab=$(mktemp -d)
near=xxb-near-$$
far=xxb-far-$$
# shellcheck disable=SC2329 # the trap runs it
clean() {
    [ ! -f "$lab/sshd.pid" ] || as_root kill "$(cat "$lab/sshd.pid")" 2>/dev/null || true
    as_root ip netns del "$near" 2>/dev/null || true
    as_root ip netns del "$far" 2>/dev/null || true
    as_root rm -rf "$lab"
}
trap clean 0
trap 'exit 1' HUP INT TERM
fail() { echo "FAILED: $*" >&2; tail -n 40 "$lab"/*.log >&2 || true; exit 1; }
in_near() { as_root ip netns exec "$near" "$@"; }
in_far() { as_root ip netns exec "$far" "$@"; }

as_root ip netns add "$near"
as_root ip netns add "$far"
as_root ip link add xxb0 netns "$near" type veth peer name xxb1 netns "$far"
in_near ip addr add 10.77.0.1/24 dev xxb0
in_far ip addr add 10.77.0.2/24 dev xxb1
for end in "in_near xxb0" "in_far xxb1"; do
    # shellcheck disable=SC2086 # two words
    set -- $end
    "$1" ip link set lo up
    "$1" ip link set "$2" up
    # Half of the way in each direction. The queue holds what is on its way at 1 Gbit/s.
    "$1" tc qdisc add dev "$2" root netem delay 50ms loss 0.5% rate 1gbit limit 20000
done
in_near ping -c 5 -i 0.2 10.77.0.2 | tail -n 1

mkdir "$lab/ssh" "$lab/data" "$lab/copies"
ssh-keygen -q -t ed25519 -N '' -f "$lab/ssh/host"
ssh-keygen -q -t ed25519 -N '' -f "$lab/ssh/key"
echo "command=\"$program serve --restrict-to-path $lab/copies --udp-ports 47100-47109\" $(cat "$lab/ssh/key.pub")" \
    > "$lab/ssh/authorized_keys"
as_root chown -R root "$lab/ssh"
as_root chmod 700 "$lab/ssh"
as_root mkdir -p /run/sshd
in_far "$(command -v sshd || echo /usr/sbin/sshd)" -f /dev/null -h "$lab/ssh/host" -E "$lab/sshd.log" \
    -o PidFile="$lab/sshd.pid" -o AuthorizedKeysFile="$lab/ssh/authorized_keys" -o StrictModes=no \
    -o PermitRootLogin=yes -o ListenAddress=10.77.0.2
cat > "$lab/config" <<CONFIG
Host copy
    HostName 10.77.0.2
    User root
    IdentityFile $lab/ssh/key
    IdentitiesOnly yes
    BatchMode yes
    StrictHostKeyChecking accept-new
    UserKnownHostsFile $lab/known
CONFIG
printf '#!/bin/sh\nexec ssh -F %s "$@"\n' "$lab/config" > "$lab/ssh-near"
chmod +x "$lab/ssh-near"

echo "correct horse" > "$lab/password"
head -c "$((size * 1000000))" /dev/urandom > "$lab/data/large"
xxbackup() {
    in_near env XXB_SSH="$lab/ssh-near" XXB_CACHE_DIR="$lab/cache" XXB_PASSWORD_FILE="$lab/password" \
        XXB_REPO="$lab/repo" "$program" "$@"
}
xxbackup init -q
xxbackup backup -q "$lab/data"

took=0
copy() { # NAME ADDRESS
    begun=$(date +%s%N)
    xxbackup replicate -q "$2/$1" 2> "$lab/$1.log" || fail "$1: no copy"
    took=$((($(date +%s%N) - begun) / 1000000))
    cat "$lab/$1.log"
    echo "$1: $size MB in $took ms, $((size * 1000 * 1000 / took)) KB/s"
}
check() { # NAME: every part is held against its BLAKE3
    as_root env XXB_CACHE_DIR="$lab/cache-far" XXB_PASSWORD_FILE="$lab/password" \
        "$program" --repo "$lab/copies/$1" check --read-data -q || fail "$1 is damaged"
}
udp_in() { in_far cat /proc/net/snmp | awk '/^Udp:/ {n = $2} END {print n}'; }

# TCP with what the system uses, and with BBR where there is one, which minds losses less.
echo "TCP uses $(in_near sysctl -n net.ipv4.tcp_congestion_control)"
copy tcp "ssh://copy$lab/copies"
tcp=$took
check tcp
before=$(udp_in)
copy udp "ssh+udp://copy$lab/copies"
udp=$took
[ "$(($(udp_in) - before))" -gt "$((size * 700))" ] || fail "the data did not go over UDP"
check udp
echo "UDP is $((tcp * 10 / udp)) tenths as fast as TCP"
as_root modprobe tcp_bbr 2>/dev/null || true
if in_near sysctl -q -w net.ipv4.tcp_congestion_control=bbr 2>/dev/null &&
    in_far sysctl -q -w net.ipv4.tcp_congestion_control=bbr 2>/dev/null; then
    copy bbr "ssh://copy$lab/copies"
fi

# It closes when a part of the data is through.
in_far iptables -A INPUT -p udp -m connbytes --connbytes 20000000: --connbytes-dir original \
    --connbytes-mode bytes -j DROP
copy closing "ssh+udp://copy$lab/copies"
check closing
in_far iptables -F INPUT
in_far iptables -A INPUT -p udp -j DROP
copy closed "ssh+udp://copy$lab/copies"
grep -q "without UDP" "$lab/closed.log" || fail "nobody was told that UDP does not work"
check closed

[ "$tcp" -ge "$((udp * 3))" ] || fail "UDP is not three times as fast as TCP"
echo "Copies over UDP passed."

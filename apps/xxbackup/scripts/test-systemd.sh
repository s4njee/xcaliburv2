#!/bin/sh
# Test the backup service under a real systemd with polkit, in a privileged container (DMN-1).
# XXBACKUP_LINUX is a folder with Linux builds of xxbackup and xxbackupd. Linux can do without it
# and builds them.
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
    docker build -q -t xxbackup-systemd - >/dev/null <<'DOCKER'
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends systemd systemd-sysv dbus polkitd pkexec
RUN useradd -m ann && useradd -m bob
DOCKER
    name=xxbackup-systemd-$$
    trap 'docker rm -f "$name" >/dev/null 2>&1 || true' 0
    trap 'exit 1' HUP INT TERM
    # Shared as on a computer, or passwords from systemd do not reach the service.
    docker run -d --privileged --cgroupns=private --tmpfs /run --name "$name" \
        -v "$programs/xxbackup:/usr/bin/xxbackup:ro" -v "$programs/xxbackupd:/usr/bin/xxbackupd:ro" \
        -v "$root/assets:/assets:ro" -v "$root/scripts/test-systemd.sh:/test.sh:ro" \
        xxbackup-systemd sh -c "mount --make-rshared / && exec /sbin/init" >/dev/null
    docker exec "$name" sh /test.sh inside
    exit
fi

[ -f /.dockerenv ] || { echo "this part belongs in the container" >&2; exit 1; }
fail() {
    echo "FAILED: $*" >&2
    journalctl -u xxbackupd --no-pager 2>/dev/null | tail -40 >&2
    exit 1
}
within() { # SECONDS COMMAND...
    left=$(($1 * 5))
    shift
    until "$@"; do
        left=$((left - 1))
        [ "$left" -gt 0 ] || return 1
        sleep 0.2
    done
}
within 60 systemctl is-active -q dbus 2>/dev/null || fail "the system does not start"

cp /assets/systemd/xxbackupd.service /etc/systemd/system/
mkdir -p /etc/systemd/user /etc/systemd/system/xxbackupd.service.d /mnt/backup /data
cp /assets/systemd/xxbackupd-user.service /etc/systemd/user/xxbackupd.service
cp /assets/polkit/dev.xxbackup.daemon.policy /usr/share/polkit-1/actions/
(umask 077; echo "correct horse" > /root/password)
cat > /etc/systemd/system/xxbackupd.service.d/local.conf <<'CONF'
[Service]
ReadWritePaths=/mnt/backup
LoadCredential=xxbackup.disk:/root/password
WatchdogSec=6
RestartSec=1
CONF
systemd-analyze verify --man=no /etc/systemd/system/xxbackupd.service || fail "the unit has mistakes"
systemctl daemon-reload
systemctl start xxbackupd || fail "the service does not start"

score=$(systemd-analyze security --no-pager xxbackupd | sed -n 's/.*exposure level for xxbackupd.service: \([0-9.]*\).*/\1/p')
echo "Exposure: $score"
awk "BEGIN { exit !(\"$score\" != \"\" && $score <= 3.0) }" || fail "the service may do too much"

echo "Backups with a password from systemd, of files that only their owner can read"
head -c 700000000 /dev/urandom > /data/large
echo mine > /home/ann/private
chown ann: /home/ann/private
chmod 600 /home/ann/private
export XXB_CACHE_DIR=/root/cache
xxbackup --repo /mnt/backup/repo --password-file /root/password init -q
xxbackup --repo /mnt/backup/repo daemon --system add disk
xxbackup daemon --system backup disk /home/ann --follow || fail "no backup"

echo "Others need permission"
ask() { su "$1" -c "xxbackup daemon --system $2" 2>&1; }
ask bob status && fail "bob sees the jobs"
ask bob status | grep -q "may not" || fail "bob gets another reason"
cat > /etc/polkit-1/rules.d/50-test.rules <<'RULES'
polkit.addRule(function(action, subject) {
    if (subject.user == "ann" && action.id == "dev.xxbackup.daemon.read") return polkit.Result.YES;
    if (subject.user == "bob" && action.id.indexOf("dev.xxbackup.daemon.") == 0) return polkit.Result.YES;
});
RULES
within 10 ask ann status || fail "ann may not read"
ask ann "remove disk" && fail "ann may change settings"
ask bob "backup disk /home/ann --follow" || fail "bob may not back up"

echo "Stopped in the middle, it goes on from there"
sed -i '$a limit-upload = 100000000' /etc/xxbackup/repositories/disk.toml
xxbackup daemon --system backup disk /data
# shellcheck disable=SC2329 # within runs it
uploaded() { [ "$(find /mnt/backup/repo/parts -name '*.tar*' -size +1M | wc -l)" -ge 2 ]; }
within 60 uploaded || fail "nothing is uploaded"
if systemctl is-active -q systemd-logind; then
    systemd-inhibit --list --no-pager | grep -q "xxbackup.*sleep" || fail "the computer may sleep"
    echo "The computer stays awake"
fi
begun=$(date +%s)
systemctl stop xxbackupd
echo "Stopped within $(($(date +%s) - begun)) s"
[ "$(systemctl show -P Result xxbackupd)" = success ] || fail "the stop was not in order"
find /mnt/backup/repo/snapshots -name '*.checkpoint*' | grep -q . || fail "no checkpoint"
# Records stay until prune. Each lock that was held has one that says it was released.
leases() {
    grep -rlE "\"state\": *\"$1\"" /mnt/backup/repo/locks | xargs grep -hoE '"lease_id": *"[0-9a-f]+"' | sort -u
}
[ -n "$(leases held)" ] && [ "$(leases held)" = "$(leases released)" ] || fail "a lock is left"
systemctl start xxbackupd
xxbackup daemon --system backup disk /data --follow > /tmp/second || fail "the second backup"
tail -1 /tmp/second
xxbackup --repo /mnt/backup/repo --password-file /root/password check --read-data -q || fail "the repository is damaged"

echo "A plan runs when its time comes"
mkdir -p /etc/xxbackup/plans
cat > /etc/xxbackup/plans/ann.toml <<'PLAN'
sources = ["/home/ann"]
[schedule]
cron = "* * * * *"
[conditions]
ac-power = true
unmetered = true
[retention]
last = 1
prune = true
[[destination]]
repository = "disk"
PLAN
# shellcheck disable=SC2329 # within runs it
planned() { xxbackup daemon --system history ann | grep -q "retain with disk: succeeded"; }
within 150 planned || { xxbackup daemon --system plans; fail "the plan did not run"; }
journalctl -u xxbackupd XXBACKUP_PLAN=ann XXBACKUP_KIND=backup XXBACKUP_STATE=succeeded -o cat --no-pager |
    grep -q "Succeeded" || fail "the journal has no fields"
xxbackup daemon --system plans
rm /etc/xxbackup/plans/ann.toml

echo "A service that hangs is started again"
old=$(systemctl show -P MainPID xxbackupd)
kill -STOP "$old"
# shellcheck disable=SC2329 # within runs it
again() { new=$(systemctl show -P MainPID xxbackupd); [ "$new" != "$old" ] && [ "$new" != 0 ]; }
within 60 again || fail "it hangs"
within 10 xxbackup daemon --system status || fail "it does not answer"
echo "The service under systemd passed."

#!/usr/bin/env bash
# Run on a desktop with OpenSSH, Samba, GVfs SMB/FUSE, gnome-keyring and /dev/fuse available.
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$root"
if [[ ${1:-} == --kwin ]]; then
    export XXPLORER_KWIN_BUS="$DBUS_SESSION_BUS_ADDRESS"
    if [[ $WAYLAND_DISPLAY != /* ]]; then
        export WAYLAND_DISPLAY="$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY"
    fi
    export XXPLORER_TEST_CONNECT_UI=1
fi
: "${GVFSD:=/usr/lib/gvfsd}"
work=$(mktemp -d "${TMPDIR:-/tmp}/xxplorer-m6-network.XXXXXXXX")
echo "Loopback fixture logs: $work"
umask 077
mkdir -p "$work/share" "$work/runtime" "$work/samba/"{private,state,lock,cache,pid,rpc,log}
printf 'M6 server fixture payload\n' > "$work/share/readme.txt"
ln -s readme.txt "$work/share/link"
ln -s /etc/passwd "$work/share/outside"
read -r ssh_port smb_port < <(python3 - <<'PY'
import socket
with socket.socket() as ssh, socket.socket() as smb:
    ssh.bind(('127.0.0.1', 0))
    smb.bind(('127.0.0.1', 0))
    print(ssh.getsockname()[1], smb.getsockname()[1])
PY
)
ssh-keygen -q -t ed25519 -N '' -f "$work/host"
ssh-keygen -q -t ed25519 -N '' -f "$work/client"
cat > "$work/ssh.conf" <<CONFIG
HostKey $work/host
ListenAddress 127.0.0.1
Port $ssh_port
PidFile $work/sshd.pid
AuthorizedKeysFile $work/client.pub
StrictModes no
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
Subsystem sftp internal-sftp
CONFIG
cat > "$work/smb.conf" <<CONFIG
[global]
    interfaces = 127.0.0.1
    bind interfaces only = yes
    smb ports = $smb_port
    workgroup = WORKGROUP
    security = user
    map to guest = Bad User
    guest account = $(id -un)
    private dir = $work/samba/private
    state directory = $work/samba/state
    lock directory = $work/samba/lock
    cache directory = $work/samba/cache
    pid directory = $work/samba/pid
    ncalrpc dir = $work/samba/rpc
    passdb backend = tdbsam:$work/samba/private/passdb.tdb
    log file = $work/samba/log/smb.log
    load printers = no
    printcap name = /dev/null
    server min protocol = SMB2
[fixture]
    path = $work/share
    read only = yes
    guest ok = yes
    guest only = yes
[authenticated]
    path = $work/share
    read only = yes
    guest ok = no
CONFIG
printf 'xxplorer-fixture-password\nxxplorer-fixture-password\n' |
    pdbedit -s "$work/smb.conf" -a -u "$(id -un)" -t > "$work/samba-account.log" 2>&1
"$(command -v sshd)" -D -e -f "$work/ssh.conf" > "$work/sshd.log" 2>&1 &
ssh_pid=$!
setsid smbd --foreground --no-process-group --debug-stdout -s "$work/smb.conf" > "$work/smbd.log" 2>&1 &
smb_pid=$!
cleanup() {
    kill "$ssh_pid" "$smb_pid" 2>/dev/null || true
    wait "$ssh_pid" "$smb_pid" 2>/dev/null || true
    unlink "$work/host"
    unlink "$work/client"
}
trap cleanup EXIT
for _ in {1..30}; do
    if rg -q 'Server listening' "$work/sshd.log" &&
        smbclient //127.0.0.1/fixture -p "$smb_port" -U 'xxplorer-fixture-guest%' -c ls > "$work/smb-client.log" 2>&1; then
        break
    fi
    sleep .1
done
kill -0 "$ssh_pid" "$smb_pid"
export XXPLORER_SFTP_FIXTURE="$work" XXPLORER_SFTP_ADDRESS="sftp://127.0.0.1:$ssh_port$work/share"
export XXPLORER_SMB_ADDRESS="smb://127.0.0.1:$smb_port/fixture"
export XXPLORER_SMB_AUTH_ADDRESS="smb://$(id -un)@127.0.0.1:$smb_port/authenticated"
XXPLORER_SFTP_FINGERPRINT=$(ssh-keygen -lf "$work/host.pub" | awk '{print $2}')
# A private keyring for "Remember this password" (share backlog N4): its files live under
# $work, never in the owner's keyrings.
mkdir -p "$work/data"
export XXPLORER_SFTP_FINGERPRINT GVFSD XDG_RUNTIME_DIR="$work/runtime" XDG_DATA_HOME="$work/data"
dbus-run-session --config-file=scripts/e2e/session.conf -- bash -ec '
    printf xxplorer-fixture-keyring |
        gnome-keyring-daemon --foreground --unlock --components=secrets \
            > "$XXPLORER_SFTP_FIXTURE/keyring.log" 2>&1 &
    keyring_pid=$!
    for _ in $(seq 50); do
        busctl --user list 2>/dev/null | grep -q org.freedesktop.secrets && break
        sleep .1
    done
    "$GVFSD" > "$XXPLORER_SFTP_FIXTURE/gvfsd.log" 2>&1 &
    gvfs_pid=$!
    trap "kill $gvfs_pid $keyring_pid 2>/dev/null || true; wait $gvfs_pid $keyring_pid 2>/dev/null || true" EXIT
    sleep .5
    ssh-agent sh -ec '\''
        ssh-add "$XXPLORER_SFTP_FIXTURE/client"
        cargo test -p xx-sys --test network_mounts -- --ignored --nocapture --test-threads=1
        if [ "${XXPLORER_TEST_CONNECT_UI:-}" = 1 ]; then
            scripts/e2e/m6-network.sh
        fi
    '\''
'

#!/usr/bin/env bash
# Share backlog N0, kernel clients: run the share probe on a kernel NFS mount of the owner's
# ZFS export and a kernel CIFS mount of a loopback Samba share. Mounting needs root, so the
# owner runs this; only `mount` and `umount` go through sudo, the probe runs as the user.
#
#   spikes/shares/kernel.sh OUT_DIR
#
# NFS: 192.168.1.99:/mnt/raid6/temp (owner-approved), probe folder xxplorer-share-test, removed
# afterwards. CIFS: a guest share served by smbd as the user on a high port.
set -euo pipefail
out=$(mkdir -p "$1" && cd "$1" && pwd)
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
probe="$root/target/release/examples/share-probe"
: "${BIG_MIB:=256}" "${SMALL_FILES:=2000}"
: "${NFS_EXPORT:=192.168.1.99:/mnt/raid6/temp}" "${NFS_DIR:=/mnt/raid6/temp}"
[[ -x $probe ]] || (cd "$root" && cargo build --release -p xx-ops --example share-probe)
work=$(mktemp -d "${TMPDIR:-/tmp}/xxplorer-kernel.XXXXXX")
mkdir -p "$work/nfs" "$work/cifs" "$work/share" "$work/scratch"
smb_pid=
cleanup() {
    sudo umount "$work/nfs" 2>/dev/null || true
    sudo umount "$work/cifs" 2>/dev/null || true
    [[ -n $smb_pid ]] && kill "$smb_pid" 2>/dev/null || true
    rm -rf "$NFS_DIR/xxplorer-share-test"
}
trap cleanup EXIT
[[ -e $NFS_DIR/xxplorer-share-test ]] && { echo "$NFS_DIR/xxplorer-share-test exists; remove it first" >&2; exit 1; }

echo "== kernel NFS ($NFS_EXPORT)" >&2
sudo mount -t nfs -o vers=4.2,soft,timeo=100,retrans=2 "$NFS_EXPORT" "$work/nfs"
grep " $work/nfs " /proc/mounts | awk '{print "mount\tok\t" $3 " " $4}' > "$out/kernel-nfs.tsv"
"$probe" "$work/nfs/xxplorer-share-test" "$work/scratch" "$BIG_MIB" "$SMALL_FILES" >> "$out/kernel-nfs.tsv"
sudo umount "$work/nfs"

echo "== kernel CIFS (loopback Samba)" >&2
port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
mkdir -p "$work/samba/"{private,state,lock,cache,pid,rpc,log}
cat > "$work/smb.conf" <<CONFIG
[global]
    interfaces = 127.0.0.1
    bind interfaces only = yes
    smb ports = $port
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
[rw]
    path = $work/share
    read only = no
    guest ok = yes
    guest only = yes
CONFIG
setsid smbd --foreground --no-process-group -s "$work/smb.conf" > "$work/smbd.log" 2>&1 &
smb_pid=$!
for _ in {1..50}; do smbclient //127.0.0.1/rw -p "$port" -N -c ls > /dev/null 2>&1 && break; sleep .1; done
sudo mount -t cifs "//127.0.0.1/rw" "$work/cifs" \
    -o "port=$port,guest,uid=$(id -u),gid=$(id -g),vers=3.1.1,soft"
grep " $work/cifs " /proc/mounts | awk '{print "mount\tok\t" $3 " " $4}' > "$out/kernel-cifs.tsv"
"$probe" "$work/cifs/probe" "$work/scratch" "$BIG_MIB" "$SMALL_FILES" >> "$out/kernel-cifs.tsv"
echo "wrote $out/kernel-nfs.tsv and $out/kernel-cifs.tsv" >&2

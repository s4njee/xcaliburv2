#!/usr/bin/env bash
# Share backlog N0: run the share probe (crates/xx-ops/examples/share-probe.rs) through each
# backend on loopback servers, with GVfs on a private D-Bus and XDG_RUNTIME_DIR.
#
#   spikes/shares/fixture.sh smb OUT_DIR    writable Samba on a high port, host network
#   spikes/shares/fixture.sh nfs OUT_DIR    xx-spike-nfs-server on port 111 inside a private
#                                           user + network namespace (the host's portmapper and
#                                           NFS server are never touched)
#   spikes/shares/fixture.sh url OUT_DIR    a real server: SHARE_URL (e.g. nfs://192.168.1.99/mnt/raid6/temp)
#                                           and PROBE_IN, the probe's scratch folder relative to the
#                                           FUSE mount (it must not exist yet and is the only thing
#                                           written); set PROBE_IN empty to only mount and list
#   spikes/shares/fixture.sh drop-smb OUT_DIR / drop-nfs OUT_DIR
#                                           stop the server (SIGSTOP) during a listing and a
#                                           copy, then kill it, and record what the client sees
#
# Output: OUT_DIR/<mode>.tsv (probe lines) and logs. BIG_MIB and SMALL_FILES size the
# throughput part (defaults 256 and 2000).
set -euo pipefail
mode=$1
out=$(mkdir -p "$2" && cd "$2" && pwd)
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
probe="$root/target/release/examples/share-probe"
nfsd="$root/spikes/shares/nfs-server/target/release/xx-spike-nfs-server"
: "${BIG_MIB:=256}" "${SMALL_FILES:=2000}" "${GVFSD:=/usr/lib/gvfsd}"
[[ -x $probe ]] || (cd "$root" && cargo build --release -p xx-ops --example share-probe)
[[ -x $nfsd ]] || (cd "$root/spikes/shares/nfs-server" && cargo build --release)

# Short path: smbd and dbus put Unix sockets under it (108-byte limit).
work=$(mktemp -d /tmp/xxsh.XXXXXX)
echo "fixture work dir: $work" >&2
mkdir -p "$work/share" "$work/scratch"
# The runtime folder holds the bus socket, whose path must stay under 108 bytes.
ln -s "$(mktemp -d /tmp/xxrt.XXXXXX)" "$work/runtime"
trap 'rm -rf "$(readlink "$work/runtime")"' EXIT

# Runs inside a private D-Bus session with its own gvfsd: mount $1, run $2 against the FUSE
# path, unmount.
inside_gvfs() {
    local uri=$1 action=$2
    XDG_RUNTIME_DIR=$(readlink "$work/runtime")
    export XDG_RUNTIME_DIR uri action work probe out mode BIG_MIB SMALL_FILES GVFSD
    # gvfsd-nfs has cap_net_bind_service (privileged source ports), so GLib runs it in secure
    # mode: it ignores DBUS_SESSION_BUS_ADDRESS and only finds $XDG_RUNTIME_DIR/bus. Listen
    # there.
    sed "s|<listen>.*</listen>|<listen>unix:path=$XDG_RUNTIME_DIR/bus</listen>|" \
        "$root/scripts/e2e/session.conf" > "$work/session.conf"
    dbus-run-session --config-file="$work/session.conf" -- bash -c '
        set -u
        "$GVFSD" > "$work/gvfsd.log" 2>&1 &
        gvfsd_pid=$!
        trap "gio mount -u \"\$uri\" >/dev/null 2>&1; kill \$gvfsd_pid 2>/dev/null; wait \$gvfsd_pid 2>/dev/null" EXIT
        sleep 1
        start=$(date +%s.%N)
        if ! timeout 60 gio mount "$uri" < /dev/null > "$work/mount.log" 2>&1; then
            echo "mount	err	$(grep -v VolumeMonitor "$work/mount.log" | tr "\n" " ")" > "$out/$mode.tsv"
            exit 0
        fi
        echo "mount	ok	$(awk "BEGIN{printf \"%.2f\", $(date +%s.%N) - $start}") s" > "$out/$mode.tsv"
        fuse=$(find "$XDG_RUNTIME_DIR/gvfs" -mindepth 1 -maxdepth 1 | head -1)
        echo "fuse path	ok	${fuse#$XDG_RUNTIME_DIR/}" >> "$out/$mode.tsv"
        eval "$action"
    '
}

samba() {
    local port
    port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
    mkdir -p "$work/samba/"{private,state,lock,cache,pid,rpc,log}
    cat > "$work/smb.conf" <<CONFIG
[global]
    interfaces = 127.0.0.1
    bind interfaces only = yes
    smb ports = $port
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
[rw]
    path = $work/share
    read only = no
    guest ok = yes
    guest only = yes
CONFIG
    setsid smbd --foreground --no-process-group --debug-stdout -s "$work/smb.conf" > "$work/smbd.log" 2>&1 &
    server_pid=$!
    trap 'kill -CONT $server_pid 2>/dev/null; kill $server_pid 2>/dev/null; wait $server_pid 2>/dev/null; rm -rf "$(readlink "$work/runtime")"' EXIT
    for _ in {1..50}; do
        smbclient "//127.0.0.1/rw" -p "$port" -N -c ls > /dev/null 2>&1 && break
        sleep .1
    done
    # smbd serves each client from a forked child: signal the whole process group.
    server_group=-$server_pid
    export server_pid server_group
    uri="smb://127.0.0.1:$port/rw"
}

probe_action='"$probe" "$fuse/probe" "$work/scratch" "$BIG_MIB" "$SMALL_FILES" >> "$out/$mode.tsv" 2> "$out/$mode.stderr"'

# Stop the server mid-listing and mid-copy; record how long each call takes to return and how.
drop_action='
    mkdir -p "$fuse/drop"
    for i in $(seq 1 200); do echo x > "$fuse/drop/f$i"; done
    timed() { local s=$(date +%s.%N); timeout 300 "$@" > /dev/null 2> "$work/timed.err"; local rc=$?
              printf "%s s, exit %s: %s" "$(awk "BEGIN{printf \"%.2f\", $(date +%s.%N) - $s}")" "$rc" "$(head -c 200 "$work/timed.err" | tr "\n" " ")"; }
    kill -STOP -- $server_group
    echo "list while stopped	-	$(timed ls -l "$fuse/drop")" >> "$out/$mode.tsv"
    echo "stat while stopped	-	$(timed stat "$fuse/drop/f1")" >> "$out/$mode.tsv"
    head -c $((64 << 20)) /dev/zero > "$work/scratch/payload"
    echo "copy while stopped	-	$(timed cp "$work/scratch/payload" "$fuse/drop/payload")" >> "$out/$mode.tsv"
    kill -CONT -- $server_group
    echo "list after resume	-	$(timed ls "$fuse/drop")" >> "$out/$mode.tsv"
    kill -KILL -- $server_group
    echo "list after kill	-	$(timed ls "$fuse/drop")" >> "$out/$mode.tsv"
    echo "stat root after kill	-	$(timed stat "$fuse")" >> "$out/$mode.tsv"
    echo "gio info after kill	-	$(timed gio info "$uri")" >> "$out/$mode.tsv"
'

case $mode in
    url)
        export PROBE_IN
        if [[ -n ${PROBE_IN:-} ]]; then
            inside_gvfs "$SHARE_URL" '"$probe" "$fuse/$PROBE_IN" "$work/scratch" "$BIG_MIB" "$SMALL_FILES" >> "$out/$mode.tsv" 2> "$out/$mode.stderr"'
        else
            inside_gvfs "$SHARE_URL" 'echo "list	ok	$(ls "$fuse" | head -5 | tr "\n" " ")" >> "$out/$mode.tsv"'
        fi
        ;;
    smb)
        samba
        inside_gvfs "$uri" "$probe_action"
        ;;
    drop-smb)
        samba
        inside_gvfs "$uri" "$drop_action"
        ;;
    nfs | drop-nfs)
        action=$probe_action
        [[ $mode == drop-nfs ]] && action=$drop_action
        export root work probe nfsd out mode BIG_MIB SMALL_FILES GVFSD action
        export -f inside_gvfs
        unshare -rnm bash -c '
            set -euo pipefail
            ip link set lo up
            "$nfsd" "$work/share" 127.0.0.1:111 > "$work/nfsd.log" 2>&1 &
            server_pid=$!
            server_group=$server_pid
            export server_pid server_group
            trap "kill -CONT \$server_pid 2>/dev/null; kill \$server_pid 2>/dev/null" EXIT
            sleep .5
            inside_gvfs nfs://127.0.0.1/ "$action"
        '
        ;;
    *)
        echo "unknown mode $mode" >&2
        exit 2
        ;;
esac
echo "wrote $out/$mode.tsv" >&2

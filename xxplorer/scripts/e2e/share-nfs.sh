#!/usr/bin/env bash
# Share backlog N6, N7, N9 and N10 against a loopback NFS server, on a private headless labwc,
# private bus and private GVfs, all inside a private user and network namespace (the host's
# portmapper, NFS server and session are never touched):
#   - N10: a second `xxplorer nfs://127.0.0.1` hands the address to the running instance, which
#     runs Connect to Server;
#   - N6: without an export the picker lists the server's exports (/media); Connect mounts it
#     through GVfs; the status bar says Read-only; New Folder is refused and nothing is
#     written; copying a file off the share works; `nfs://127.0.0.1/media/sub` opens the folder;
#     an address the server doesn't export is refused in words;
#   - N7: the path bar starts at "media on 127.0.0.1";
#   - N9: with the server paused, a folder that isn't cached keeps loading; after 15 s the bar
#     says the server isn't responding, and the window still goes Home on Alt+Home.
# Captures OUT_DIR/nfs-*.png. Needs unshare (user namespaces), labwc, grim, magick, tesseract,
# gvfs-nfs, wayland-scanner, cc, qdbus6, target/debug/{xxplorer,spike-set-scale} and
# spikes/shares/nfs-server (built here if missing).
#   scripts/e2e/share-nfs.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    h="$W/home"
    keys() { "$W/keyboard" "$@"; sleep 0.4; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.4; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/nfs-failed.png" || :
        cp "$W"/app*.log "$W"/gvfsd.log "$W"/nfsd.log "$out/" 2>/dev/null
        kill -CONT "$NFSD" 2>/dev/null
        exit 1
    }
    locations() {
        timeout 5 qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer \
            dev.xxplorer.Xxplorer1.Locations 2>/dev/null | head -1 || :
    }
    wait_location() { # PATTERN
        for _ in {1..150}; do locations | grep -q -- "$1" && return; sleep 0.1; done
        return 1
    }
    shot() {
        grim "$out/$1.png"
        magick "$out/$1.png" -negate "$W/$1-neg.png"
        magick "$out/$1.png" -resize 200% "$W/$1-big.png"
        for img in "$out/$1.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }'
        done > "$W/$1.words"
        tesseract "$W/$1-big.png" stdout --psm 11 tsv 2>/dev/null |
            awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int(($7 + $9 / 2) / 2) "\t" int(($8 + $10 / 2) / 2) }' \
            >> "$W/$1.words"
    }
    at() {
        local r
        r=$(grep -m1 -E "^$2[|.,:;!]*"$'\t' "$W/$1.words" | cut -f2,3 | tr '\t' ' ')
        [[ -n "$r" ]] && echo "$r"
    }
    words() { cut -f1 "$W/$1.words" | tr '\n' ' '; }
    xx() { "$cargo_target/debug/xxplorer" "$@" >>"$W/app-handoff.log" 2>&1; }

    /usr/lib/gvfsd >"$W/gvfsd.log" 2>&1 &
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h" >"$W/app.log" 2>&1 &
    app=$!
    wait_location "^$h	" || fail "the window opens at home ($(locations))"
    sleep 1.5

    # N10: a second launch with an address hands it over; with no export, the picker.
    xx nfs://127.0.0.1
    sleep 2.5
    shot nfs-picker
    grep -qi "media" "$W/nfs-picker.words" || fail "the picker lists /media ($(words nfs-picker))"
    grep -qi "read-only" "$W/nfs-picker.words" || fail "the picker says NFS opens read-only"
    pass "xxplorer nfs://127.0.0.1 hands off to Connect, and the picker lists /media"

    if ! pos=$(at nfs-picker Connect); then
        read -r cx cy < <(at nfs-picker Cancel) || fail "the picker has Cancel and Connect"
        pos="$((cx + 94)) $cy"
    fi
    ptr move $pos click
    share=$XDG_RUNTIME_DIR/gvfs/nfs:host=127.0.0.1,prefix=%2Fmedia
    wait_location "^$share	" || fail "Connect opens the export ($(locations))"
    sleep 1
    shot nfs-opened
    grep -q "^readme" "$W/nfs-opened.words" || fail "the export's file shows ($(words nfs-opened))"
    grep -qi "read-only" "$W/nfs-opened.words" || fail "the status bar says Read-only"
    grep -q "127.0.0.1" "$W/nfs-opened.words" || fail "the path bar names the server"
    grep -q "nfs:host" "$W/nfs-opened.words" && fail "the path shows the GVfs folder's name"
    pass "Connect mounts /media; Read-only, and the path bar reads media on 127.0.0.1"

    # Nothing is written to the share.
    before=$(ls -A "$W/share" | sort | tr '\n' ' ')
    keys ctrl-shift-n
    sleep 1
    keys enter
    sleep 1.5
    shot nfs-refused
    [[ "$(ls -A "$W/share" | sort | tr '\n' ' ')" == "$before" ]] || fail "New Folder wrote to the share ($(ls -A "$W/share"))"
    grep -qi "read-only" "$W/nfs-refused.words" || fail "the refusal says read-only ($(words nfs-refused))"
    pass "New Folder on the share is refused and writes nothing"

    # Copying off the share works.
    keys escape
    keys r
    sleep 0.6
    keys ctrl-c
    keys alt-home
    wait_location "^$h	" || fail "home again ($(locations))"
    sleep 0.8
    keys ctrl-v
    for _ in {1..100}; do [[ -f "$h/readme.txt" ]] && break; sleep 0.1; done
    [[ "$(cat "$h/readme.txt" 2>/dev/null)" == shared ]] || fail "readme.txt copied off the share"
    pass "a file copies off the share"

    # A folder inside the export, by address; and an address the server doesn't export.
    xx nfs://127.0.0.1/media/sub
    wait_location "^$share/sub	" || fail "nfs://127.0.0.1/media/sub opens sub ($(locations))"
    sleep 1
    shot nfs-sub
    xx nfs://127.0.0.1/elsewhere
    sleep 2
    shot nfs-not-exported
    grep -qi "export" "$W/nfs-not-exported.words" || fail "an unexported path is refused in words ($(words nfs-not-exported))"
    pass "a folder in the export opens by address; an unexported one is refused in words"

    # N9: pause the server and open a folder that isn't cached yet.
    kill -STOP "$NFSD"
    keys d
    sleep 0.5
    keys enter
    sleep 17
    shot nfs-silent
    grep -qi "responding" "$W/nfs-silent.words" || fail "the bar says the server isn't responding ($(words nfs-silent))"
    keys alt-home
    wait_location "^$h	" || fail "the window still goes home while the server is paused ($(locations))"
    pass "a paused server: the bar says it isn't responding, and the window stays usable"
    kill -CONT "$NFSD"

    kill -9 "$app" 2>/dev/null
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
nfsd="$root/spikes/shares/nfs-server/target/release/xx-spike-nfs-server"
[[ -x $nfsd ]] || (cd "$root/spikes/shares/nfs-server" && cargo build --release)
# A short path: the bus socket lives under it.
W=$(mktemp -d /tmp/xxsn.XXXXXX)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config} "$W/share/sub/deep"
chmod 700 "$W/runtime"
printf 'shared\n' > "$W/share/readme.txt"
printf 'deep\n' > "$W/share/sub/deep/inside.txt"
reg="${CARGO_HOME:-$HOME/.cargo}/registry/src"
build() { # NAME SOURCE PROTOCOL HEADER LIBS...
    local name=$1 source=$2 xml header=$4
    xml=$(find "$reg" -name "$3" -print -quit)
    wayland-scanner client-header "$xml" "$W/$header.h"
    wayland-scanner private-code "$xml" "$W/$header.c"
    cc -I "$W" "$root/spikes/dnd/$source" "$W/$header.c" "${@:5}" -o "$W/$name"
}
build keyboard virtual-keyboard.c virtual-keyboard-unstable-v1.xml keyboard -lwayland-client -lxkbcommon
build pointer virtual-pointer.c wlr-virtual-pointer-unstable-v1.xml pointer -lwayland-client
cat > "$W/config/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="dev.xxplorer.Xxplorer"><action name="Maximize"/></windowRule>
  </windowRules>
</labwc_config>
XML
# gvfsd-nfs has cap_net_bind_service, so GLib runs it in secure mode: it only finds the session
# bus at $XDG_RUNTIME_DIR/bus (spikes/shares/RESULTS.md finding 9). The private bus listens there.
sed "s|<listen>.*</listen>|<listen>unix:path=$W/runtime/bus</listen>|" \
    "$root/scripts/e2e/session.conf" > "$W/session.conf"
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$W/xdg/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$h" W nfsd root out \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=shadcn-dark XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE DBUS_SESSION_BUS_ADDRESS
printf -v startup '%q --nested %q' "$0" "$out"
export startup
# A private user and network namespace: port 111 and the loopback server are this test's own.
timeout 240s unshare -rnm bash -c '
    set -euo pipefail
    ip link set lo up
    "$nfsd" "$W/share" 127.0.0.1:111 media > "$W/nfsd.log" 2>&1 &
    NFSD=$!
    export NFSD
    trap "kill -CONT \$NFSD 2>/dev/null; kill \$NFSD 2>/dev/null" EXIT
    sleep 0.5
    dbus-run-session --config-file="$W/session.conf" -- \
        labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
' || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS share NFS N6/N7/N9/N10 (captures in $out)"

#!/usr/bin/env bash
# Share backlog N2 on a private headless labwc, private bus, private GVfs and a loopback Samba
# with three guest shares (media, photos, hidden$):
#   - Connect to Server with smb://127.0.0.1:PORT (no share) opens the share picker,
#   - the picker lists media and photos, and hidden$ only after "Show hidden shares",
#   - ticking media and photos and pressing Connect mounts both and opens media.
# Captures OUT_DIR/share-*.png. Needs labwc, grim, magick, tesseract, smbd, wayland-scanner, cc,
# qdbus6, gvfs-smb and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/share-picker.sh OUT_DIR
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
        grim "$out/share-failed.png" || :
        cp "$W"/app*.log "$W"/gvfsd.log "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    shot() {
        grim "$out/$1.png"
        magick "$out/$1.png" -negate "$W/$1-neg.png"
        for img in "$out/$1.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }'
        done > "$W/$1.words"
    }
    at() {
        local r
        r=$(grep -m1 -E "^$2[|.,:;!]*"$'\t' "$W/$1.words" | cut -f2,3 | tr '\t' ' ')
        [[ -n "$r" ]] && echo "$r"
    }
    # Type an address with the keys the virtual keyboard knows.
    type_text() {
        local text=$1 i c args=()
        for ((i = 0; i < ${#text}; i++)); do
            c=${text:i:1}
            case $c in
                :) args+=(shift-semicolon) ;;
                /) args+=(slash) ;;
                .) args+=(dot) ;;
                *) args+=("$c") ;;
            esac
        done
        keys "${args[@]}"
    }
    /usr/lib/gvfsd >"$W/gvfsd.log" 2>&1 &
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h" >"$W/app.log" 2>&1 &
    app=$!
    sleep 2.5

    keys ctrl-shift-k
    sleep 0.6
    type_text "smb://127.0.0.1:$PORT"
    keys enter
    sleep 3
    shot share-picker
    # Guest servers may ask first: tick "Connect as guest" and go on.
    if pos=$(at share-picker guest); then
        ptr move $pos click
        keys enter
        sleep 3
        shot share-picker
    fi
    grep -q "^media" "$W/share-picker.words" || fail "the picker lists media ($(cut -f1 "$W/share-picker.words" | tr '\n' ' '))"
    grep -q "^photos" "$W/share-picker.words" || fail "the picker lists photos"
    # "hidden" is also in the "Show hidden shares" label: count it before and after.
    hidden_before=$(grep -c "^hidden" "$W/share-picker.words" || :)
    pass "smb://host with no share opens the picker with media and photos"

    # Before the toggle the only "hidden" is its own label.
    pos=$(at share-picker hidden) || fail "the picker offers Show hidden shares"
    ptr move $pos click
    sleep 0.6
    shot share-hidden
    hidden_after=$(grep -c "^hidden" "$W/share-hidden.words" || :)
    (( hidden_after > hidden_before )) || fail "Show hidden shares lists hidden\$ ($hidden_before → $hidden_after)"
    pass "hidden\$ appears only after Show hidden shares"

    pos=$(at share-hidden media) || fail "media is clickable"
    ptr move $pos click
    pos=$(at share-hidden photos) || fail "photos is clickable"
    ptr move $pos click
    sleep 0.3
    shot share-ticked
    # OCR often misses dark text on the light primary button: Connect sits right of Cancel.
    if ! pos=$(at share-ticked Connect); then
        read -r cx cy < <(at share-ticked Cancel) || fail "the picker has Cancel and Connect"
        pos="$((cx + 94)) $cy"
    fi
    ptr move $pos click
    for _ in {1..100}; do locations | head -1 | grep -q "share=media" && break; sleep 0.1; done
    locations | head -1 | grep -q "share=media" || fail "Connect opens media ($(locations | head -1))"
    ls "$XDG_RUNTIME_DIR/gvfs" | grep -q "share=photos" || fail "photos is mounted too ($(ls "$XDG_RUNTIME_DIR/gvfs"))"
    sleep 0.8
    shot share-opened
    grep -q "^readme" "$W/share-opened.words" || fail "the media share's file shows"
    pass "Connect mounts both chosen shares and opens media"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
# A short path: smbd and dbus put sockets under it.
W=$(mktemp -d /tmp/xxsp.XXXXXX)
smb_pid=
trap 'kill "$smb_pid" 2>/dev/null; rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config} "$W/share" \
    "$W/samba/"{private,state,lock,cache,pid,rpc,log}
chmod 700 "$W/runtime"
printf 'shared\n' > "$W/share/readme.txt"
PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
cat > "$W/smb.conf" <<CONFIG
[global]
    interfaces = 127.0.0.1
    bind interfaces only = yes
    smb ports = $PORT
    security = user
    map to guest = Bad User
    guest account = $(id -un)
    private dir = $W/samba/private
    state directory = $W/samba/state
    lock directory = $W/samba/lock
    cache directory = $W/samba/cache
    pid directory = $W/samba/pid
    ncalrpc dir = $W/samba/rpc
    passdb backend = tdbsam:$W/samba/private/passdb.tdb
    log file = $W/samba/log/smb.log
    load printers = no
    printcap name = /dev/null
    server min protocol = SMB2
[media]
    path = $W/share
    guest ok = yes
    guest only = yes
[photos]
    path = $W/share
    guest ok = yes
    guest only = yes
[hidden\$]
    path = $W/share
    guest ok = yes
    guest only = yes
CONFIG
setsid smbd --foreground --no-process-group --debug-stdout -s "$W/smb.conf" >"$W/smbd.log" 2>&1 &
smb_pid=$!
for _ in {1..50}; do smbclient //127.0.0.1/media -p "$PORT" -N -c ls >/dev/null 2>&1 && break; sleep 0.1; done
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
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$W/xdg/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$h" W PORT \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=shadcn-dark XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 180s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS N2 share picker (captures in $out)"

#!/usr/bin/env bash
# Share backlog N9, as near a real suspend as a check can get without suspending the machine: on
# a private headless labwc, private session bus, a private *system* bus standing in for logind's,
# private GVfs and keyring, and a loopback Samba with a password share:
#   1. The share is open in a pane (its password remembered).
#   2. The server goes away (smbd stopped, so GVfs's connection dies, as over a sleep), a file
#      is added on the server's side meanwhile, and the server comes back.
#   3. logind's PrepareForSleep(true) then (false) on the system bus: the pane checks the share
#      by itself, lists it again and shows the new file, without asking for a password.
# What it can't show is a real suspend's own timing (network up late, a DHCP change).
# Captures OUT_DIR/n9-*.png. Needs labwc, grim, magick, tesseract, smbd, pdbedit, gnome-keyring,
# wayland-scanner, cc, qdbus6, gdbus, gvfs-smb and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/net-n9-wake.sh OUT_DIR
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
        grim "$out/n9-failed.png" || :
        cp "$W"/app*.log "$W"/gvfsd.log "$W"/notices.log "$W"/login*.log "$out/" 2>/dev/null
        echo 1 > "$W/result"
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    shot() {
        grim "$out/n9-$1.png"
        magick "$out/n9-$1.png" -negate "$W/$1-neg.png"
        for img in "$out/n9-$1.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }'
        done > "$W/$1.words"
        # The middle, where sheets sit, at three times the size in black and white.
        magick "$out/n9-$1.png" -crop 640x560+320+100 +repage -resize 300% -colorspace Gray \
            -threshold 70% "$W/$1-mid.png"
        tesseract "$W/$1-mid.png" stdout --psm 11 tsv 2>/dev/null |
            awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int(($7 + $9 / 2) / 3 + 320) "\t" int(($8 + $10 / 2) / 3 + 100) }' \
            >> "$W/$1.words"
    }
    at() {
        local r
        r=$(grep -m1 -E "^$2[|.,:;!]*"$'\t' "$W/$1.words" | cut -f2,3 | tr '\t' ' ')
        [[ -n "$r" ]] && echo "$r"
    }
    has() { grep -qiE "^$2" "$W/$1.words"; }
    # Type text with the keys the virtual keyboard knows.
    type_text() {
        local text=$1 i c args=()
        for ((i = 0; i < ${#text}; i++)); do
            c=${text:i:1}
            case $c in
                :) args+=(shift-semicolon) ;;
                /) args+=(slash) ;;
                .) args+=(dot) ;;
                -) args+=(minus) ;;
                @) args+=(shift-2) ;;
                *) args+=("$c") ;;
            esac
        done
        keys "${args[@]}"
    }
    mounted() { ls "$XDG_RUNTIME_DIR/gvfs" 2>/dev/null | grep -q "share=private"; }
    wait_location() { # PATTERN
        for _ in {1..100}; do locations | head -1 | grep -q "$1" && return 0; sleep 0.1; done
        return 1
    }

    words() { cut -f1 "$W/$1.words" | tr '\n' ' '; }
    # A word right of the sidebar (dialogs, menus over the list).
    click() { # SHOT WORD
        local x y
        read -r x y < <(awk -F '\t' -v w="$2" '$1 ~ "^" w "[|.,:;!]*$" && $2 > 230 { print $2, $3; exit }' \
            "$W/$1.words" | grep .) || fail "$2 is on screen ($(words "$1"))"
        ptr move "$x" "$y" click
    }
    sidebar() {
        grim "$out/n9-$1.png"
        magick "$out/n9-$1.png" -crop 240x760+0+40 +repage -resize 300% -colorspace Gray \
            -threshold 60% "$W/$1-side.png"
        tesseract "$W/$1-side.png" stdout --psm 11 tsv 2>/dev/null |
            awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int(($7 + $9 / 2) / 3) "\t" int(($8 + $10 / 2) / 3 + 40) }' \
            > "$W/$1.words"
    }
    address="smb://$USER@127.0.0.1:$PORT/private"
    share="$XDG_RUNTIME_DIR/gvfs/smb-share:port=$PORT,server=127.0.0.1,share=private,user=$USER"
    unmount() {
        gio mount -u "$address" >/dev/null 2>&1 || :
        for _ in {1..60}; do mounted || break; sleep 0.1; done
        mounted && fail "the share unmounts for the next step"
        return 0
    }

    words() { cut -f1 "$W/$1.words" | tr '\n' ' '; }
    address="smb://$USER@127.0.0.1:$PORT/private"
    sleep_signal() { # true|false
        gdbus emit --system --object-path /org/freedesktop/login1 \
            --signal org.freedesktop.login1.Manager.PrepareForSleep "$1" >/dev/null
    }

    # The stand-in system bus, which the app watches for logind's signals.
    dbus-daemon --config-file="$root/scripts/e2e/session.conf" --address="unix:path=$W/system_bus" \
        --nofork >"$W/system-bus.log" 2>&1 &
    for _ in {1..50}; do [[ -S "$W/system_bus" ]] && break; sleep 0.1; done
    export DBUS_SYSTEM_BUS_ADDRESS="unix:path=$W/system_bus"
    printf xxplorer-e2e-keyring |
        gnome-keyring-daemon --foreground --unlock --components=secrets >"$W/keyring.log" 2>&1 &
    for _ in {1..50}; do busctl --user list 2>/dev/null | grep -q org.freedesktop.secrets && break; sleep 0.1; done
    /usr/lib/gvfsd >"$W/gvfsd.log" 2>&1 &
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h" >"$W/app.log" 2>&1 &
    app=$!
    for _ in {1..150}; do [[ -n "$(locations)" ]] && break; sleep 0.1; done
    sleep 1

    # 1. Open the share, remembering its password.
    for _ in 1 2; do
        keys ctrl-shift-k
        sleep 0.8
        shot form
        has form Server && break
    done
    has form Server || fail "Connect to Server opens ($(words form))"
    type_text "$address"
    keys enter
    sleep 3
    shot sheet
    has sheet Sign || fail "the sign-in sheet opens ($(words sheet))"
    type_text xxplorer-fixture-password
    keys enter
    wait_location "share=private" || fail "the share opens ($(locations | head -1))"
    sleep 1
    shot before
    has before 'readme' || fail "the share lists ($(words before))"
    has before 'during' && fail "a file not made yet is listed"

    # 2. The server goes away and comes back with a new file.
    pkill -f -- "-s $W/smb.conf" || :
    pkill -f -- "--configfile=$W/smb.conf" || :
    for _ in {1..50}; do pgrep -f -- "-s $W/smb.conf" >/dev/null || break; sleep 0.1; done
    sleep_signal true
    printf 'made while away\n' > "$W/share/during.txt"
    sleep 2
    setsid smbd --foreground --no-process-group --debug-stdout -s "$W/smb.conf" >>"$W/smbd.log" 2>&1 &
    for _ in {1..50}; do (exec 3<>"/dev/tcp/127.0.0.1/$PORT") 2>/dev/null && break; sleep 0.1; done

    # 3. Resumed: the pane lists the share again by itself.
    sleep_signal false
    for _ in {1..30}; do
        sleep 1
        shot after
        has after 'during' && break
    done
    has after 'during' || fail "after the wake the share lists again, with the new file ($(words after))"
    has after Sign && fail "it asked for a password"
    locations | head -1 | grep -q "share=private" || fail "the pane stays on the share ($(locations | head -1))"
    pass "N9 after a wake the share's pane lists it again by itself, with a file made meanwhile"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
# A short path: smbd and dbus put sockets under it.
W=$(mktemp -d /tmp/xxn9.XXXXXX)
smb_pid=
# smbd starts RPC helpers (samba-dcerpcd, rpcd_*) for share listings that outlive it: stop
# those serving this check's own config too.
# The check starts smbd again itself (-s), and a private system bus: stop those too.
# set +e: a step that finds nothing to stop mustn't skip the rest (set -e holds in traps).
trap 'set +e; kill "$smb_pid" 2>/dev/null; pkill -f -- "--configfile=$W/smb.conf" 2>/dev/null; pkill -f -- "-s $W/smb.conf" 2>/dev/null; pkill -f -- "--address=unix:path=$W/system_bus" 2>/dev/null; rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config} "$W/share" \
    "$W/samba/"{private,state,lock,cache,pid,rpc,log}
chmod 700 "$W/runtime"
printf 'private\n' > "$W/share/readme.txt"
mkdir -p "$W/share/docs"
printf 'notes\n' > "$W/share/docs/notes.txt"
PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
cat > "$W/smb.conf" <<CONFIG
[global]
    interfaces = 127.0.0.1
    bind interfaces only = yes
    smb ports = $PORT
    security = user
    map to guest = Never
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
[private]
    path = $W/share
    guest ok = no
CONFIG
printf 'xxplorer-fixture-password\nxxplorer-fixture-password\n' |
    pdbedit -s "$W/smb.conf" -a -u "$(id -un)" -t >"$W/samba-account.log" 2>&1
setsid smbd --foreground --no-process-group --debug-stdout -s "$W/smb.conf" >"$W/smbd.log" 2>&1 &
smb_pid=$!
for _ in {1..50}; do
    smbclient //127.0.0.1/private -p "$PORT" -U "$(id -un)%xxplorer-fixture-password" -c ls >/dev/null 2>&1 && break
    sleep 0.1
done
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
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$h" W PORT USER="$(id -un)" \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=light XXPLORER_SCALE=100 XXPLORER_LOG="${XXPLORER_LOG:-warn,xx_ui::shell::network=info}"
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 300s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS N9 shares come back after a wake (captures in $out)"

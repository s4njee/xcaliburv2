#!/usr/bin/env bash
# Share backlog N17 on a private headless labwc, private bus, private GVfs and keyring, and a
# loopback Samba with a writable password share:
#   1. Connect to Server's Options has Read only; ticked, + keeps it with the favourite in
#      user-places.xbel (xxplorer's own metadata block), and Connect mounts the share.
#   2. On it, a new folder is refused, saying why, and nothing is written.
#   3. The favourite connected again with Read only unticked: the option leaves the file, and
#      a new folder is made.
# Captures OUT_DIR/n17-*.png. Needs labwc, grim, magick, tesseract, smbd, pdbedit,
# gnome-keyring, wayland-scanner, cc, qdbus6, gvfs-smb and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/share-n17-options.sh OUT_DIR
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
        grim "$out/n17-failed.png" || :
        cp "$W"/app*.log "$W"/gvfsd.log "$out/" 2>/dev/null
        echo 1 > "$W/result"
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    shot() {
        grim "$out/n17-$1.png"
        magick "$out/n17-$1.png" -negate "$W/$1-neg.png"
        for img in "$out/n17-$1.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }'
        done > "$W/$1.words"
        # The middle, where sheets sit, at three times the size in black and white.
        magick "$out/n17-$1.png" -crop 640x560+320+100 +repage -resize 300% -colorspace Gray \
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
    # The Connect form's geometry, from its captions: the content is 512 px wide from the left
    # of "Favourites" (about 70 px wide); the field's centre is 34 px below the "Server address"
    # caption's; + is the last 36 px, the clock sits inside the field's right end, − at the
    # right of the Favourites heading.
    form_rows() { # SHOT → sets LEFT, FIELD_Y, LIST_Y
        local x y
        read -r _ y < <(at "$1" address) || fail "the form shows its Server address caption"
        FIELD_Y=$((y + 34))
        read -r x y < <(at "$1" Favourites) || fail "the form shows Favourites"
        LEFT=$((x - 35))
        LIST_Y=$y
    }

    words() { cut -f1 "$W/$1.words" | tr '\n' ' '; }
    open_form() { # SHOT
        for _ in 1 2; do
            keys ctrl-shift-k
            sleep 0.8
            shot "$1"
            has "$1" Favourites && return 0
        done
        fail "Connect to Server opens ($(words "$1"))"
    }
    open_options() { # SHOT
        read -r x y < <(at "$1" Options) || fail "the form has Options ($(words "$1"))"
        ptr move "$x" "$y" click
        sleep 0.5
        shot "$1-open"
        read -r RX RY < <(at "$1-open" Read) || fail "Options shows Read only ($(words "$1-open"))"
        has "$1-open" login || fail "Options shows Connect at login ($(words "$1-open"))"
        # Taller now, the dialog sits higher.
        form_rows "$1-open"
    }
    # Enter in the address field connects (the button's white-on-red text eludes OCR).
    connect_button() { # SHOT
        form_rows "$1"
        ptr move $((LEFT + 200)) "$FIELD_Y" click
        keys enter
    }
    new_dirs() { find "$W/share" -mindepth 1 -maxdepth 1 -type d ! -name docs | wc -l; }
    places="$XDG_DATA_HOME/user-places.xbel"

    printf xxplorer-e2e-keyring |
        gnome-keyring-daemon --foreground --unlock --components=secrets >"$W/keyring.log" 2>&1 &
    for _ in {1..50}; do busctl --user list 2>/dev/null | grep -q org.freedesktop.secrets && break; sleep 0.1; done
    /usr/lib/gvfsd >"$W/gvfsd.log" 2>&1 &
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h" >"$W/app.log" 2>&1 &
    app=$!
    for _ in {1..150}; do [[ -n "$(locations)" ]] && break; sleep 0.1; done
    sleep 1
    address="smb://$USER@127.0.0.1:$PORT/private"

    # 1. Read only, then +, then Connect.
    open_form form
    form_rows form
    type_text "$address"
    open_options form
    ptr move "$RX" "$RY" click
    sleep 0.3
    ptr move $((LEFT + 494)) "$FIELD_Y" click
    for _ in {1..30}; do grep -q "<ReadOnly>true</ReadOnly>" "$places" 2>/dev/null && break; sleep 0.1; done
    grep -q "<ReadOnly>true</ReadOnly>" "$places" 2>/dev/null ||
        fail "+ keeps Read only with the favourite ($(grep -c private "$places" 2>/dev/null) bookmarks)"
    grep -q '<metadata owner="https://xxplorer.dev">' "$places" || fail "in xxplorer's own metadata block"
    pass "N17 Read only ticked before + is kept with the favourite in user-places.xbel"
    shot ready
    connect_button ready
    sleep 3
    shot sheet
    has sheet Sign || fail "the sign-in sheet opens ($(words sheet))"
    type_text xxplorer-fixture-password
    keys enter
    wait_location "share=private" || fail "the share opens ($(locations | head -1))"
    sleep 1

    # 2. Nothing may be written.
    keys ctrl-shift-n
    sleep 1.5
    shot refused
    has refused 'read-only' || fail "a new folder is refused as read-only ($(words refused))"
    keys escape
    sleep 0.5
    [[ "$(new_dirs)" == 0 ]] || fail "nothing was written to the share ($(ls "$W/share"))"
    [[ -e "$XDG_CONFIG_HOME/autostart/dev.xxplorer.Xxplorer-connect-at-login.desktop" ]] &&
        fail "Connect at login was left unticked"
    pass "N17 on a share kept read-only, a new folder is refused, saying why"

    # 3. The favourite again, Read only unticked.
    keys ctrl-e
    for _ in {1..60}; do mounted || break; sleep 0.1; done
    mounted && fail "Ctrl+E disconnects the share"
    wait_location "$h" || fail "the tab goes Home"
    open_form again
    keys down
    sleep 0.3
    open_options again
    ptr move "$RX" "$RY" click
    sleep 0.3
    shot unticked
    connect_button unticked
    wait_location "share=private" || fail "the favourite connects ($(locations | head -1))"
    for _ in {1..30}; do grep -q "<ReadOnly>" "$places" || break; sleep 0.1; done
    grep -q "<ReadOnly>" "$places" && fail "unticked, Read only leaves user-places.xbel"
    grep -q '<metadata owner="https://xxplorer.dev">' "$places" && fail "and so does the empty block"
    sleep 1
    keys ctrl-shift-n
    sleep 1
    type_text made
    keys enter
    for _ in {1..50}; do [[ "$(new_dirs)" != 0 ]] && break; sleep 0.1; done
    shot made
    [[ "$(new_dirs)" != 0 ]] || fail "a new folder is made once unticked ($(words made))"
    pass "N17 unticked on the favourite, the option leaves the file and writes work again"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
# A short path: smbd and dbus put sockets under it.
W=$(mktemp -d /tmp/xxn17.XXXXXX)
smb_pid=
# smbd starts RPC helpers (samba-dcerpcd, rpcd_*) for share listings that outlive it: stop
# those serving this check's own config too.
# set +e: a step that finds nothing to stop mustn't skip the rest (set -e holds in traps).
trap 'set +e; kill "$smb_pid" 2>/dev/null; pkill -f -- "--configfile=$W/smb.conf" 2>/dev/null; rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config} "$W/share" \
    "$W/samba/"{private,state,lock,cache,pid,rpc,log}
chmod 700 "$W/runtime"
printf 'private\n' > "$W/share/readme.txt"
mkdir -p "$W/share/docs"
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
    read only = no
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
    XXPLORER_THEME=light XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 240s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS N17 server options (captures in $out)"

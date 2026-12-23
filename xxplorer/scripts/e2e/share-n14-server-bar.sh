#!/usr/bin/env bash
# Share backlog N14 (the server bar) on a private headless labwc, private bus, private GVfs, a
# private gnome-keyring and a loopback Samba with a password share:
#   1. Signed in to the share, its root shows "Connected to 127.0.0.1 as USER · SMB" with
#      Connect As… and Disconnect.
#   2. Connect As… opens the sign-in sheet; Cancel keeps the share mounted.
#   3. Connect As… with a wrong password: the share is unmounted only once Connect is pressed,
#      and the sheet says the password was refused. The right one mounts it again, bar and all.
#   4. The bar's Disconnect unmounts the share and the tab goes Home.
# Captures OUT_DIR/n14-*.png. Needs labwc, grim, magick, tesseract, smbd, pdbedit,
# gnome-keyring, wayland-scanner, cc, qdbus6, gvfs-smb and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/share-n14-server-bar.sh OUT_DIR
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
        grim "$out/n14-failed.png" || :
        cp "$W"/app*.log "$W"/gvfsd.log "$W"/smbd.log "$W"/samba/log/* "$out/" 2>/dev/null
        echo 1 > "$W/result"
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    shot() {
        grim "$out/n14-$1.png"
        # As it is and its negative, then twice the size: the sheet's small red line needs that.
        magick "$out/n14-$1.png" -negate "$W/$1-neg.png"
        magick "$out/n14-$1.png" -resize 200% "$W/$1-big.png"
        for img in "$out/n14-$1.png" "$W/$1-neg.png" "$W/$1-big.png"; do
            local scale=1
            [[ "$img" == *-big.png ]] && scale=2
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' -v s=$scale 'NR > 1 && $12 != "" { print $12 "\t" int(($7 + $9 / 2) / s) "\t" int(($8 + $10 / 2) / s) }'
        done > "$W/$1.words"
        # The middle, where sheets sit, at three times the size in black and white (red text).
        magick "$out/n14-$1.png" -crop 640x560+320+100 +repage -resize 300% -colorspace Gray \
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

    printf xxplorer-e2e-keyring |
        gnome-keyring-daemon --foreground --unlock --components=secrets >"$W/keyring.log" 2>&1 &
    for _ in {1..50}; do busctl --user list 2>/dev/null | grep -q org.freedesktop.secrets && break; sleep 0.1; done
    /usr/lib/gvfsd >"$W/gvfsd.log" 2>&1 &
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h" >"$W/app.log" 2>&1 &
    app=$!
    sleep 2.5
    words() { cut -f1 "$W/$1.words" | tr '\n' ' '; }
    click() { # SHOT WORD
        local x y
        read -r x y < <(at "$1" "$2") || fail "$2 is on screen ($(words "$1"))"
        ptr move "$x" "$y" click
    }

    # 1. Sign in; the bar.
    keys ctrl-shift-k
    sleep 0.6
    type_text "smb://$USER@127.0.0.1:$PORT/private"
    keys enter
    sleep 3
    shot sheet
    has sheet Sign || fail "the sign-in sheet opens ($(words sheet))"
    # Not remembered: GVfs would use a remembered password before asking, and step 3 needs
    # it to ask (as it does for a user it has no password for).
    click sheet Remember
    sleep 0.3
    shot unticked
    keys shift-tab
    type_text xxplorer-fixture-password
    keys enter
    wait_location "share=private" || fail "the share opens ($(locations | head -1))"
    sleep 1
    shot bar
    for word in Connected "$USER" SMB Connect Disconnect; do
        has bar "$word" || fail "the bar shows $word ($(words bar))"
    done
    pass "N14 a share's root shows who it's connected as, with Connect As… and Disconnect"

    # 2. Connect As…, then Cancel.
    click bar Connect
    sleep 1
    shot as
    has as Sign || fail "Connect As… opens the sign-in sheet ($(words as))"
    keys escape
    sleep 1
    mounted || fail "Cancel keeps the share mounted"
    wait_location "share=private" || fail "the tab stays on the share ($(locations | head -1))"
    pass "N14 Connect As… asks first, and Cancel keeps the share"

    # 3. Connect As… with a wrong password, then the right one.
    shot bar2
    click bar2 Connect
    sleep 1
    shot as2
    has as2 Sign || fail "Connect As… opens the sheet again ($(words as2))"
    # The name is empty: type it, then the domain, then the password.
    type_text "$USER"
    keys tab tab
    type_text wrong
    shot typed
    mounted || fail "nothing is unmounted before Connect"
    keys enter
    for _ in {1..60}; do mounted || break; sleep 0.1; done
    sleep 3
    shot refused
    mounted && fail "Connect As… unmounts the share before signing in again"
    has refused incorrect || fail "the wrong password is refused ($(words refused))"
    type_text xxplorer-fixture-password
    keys enter
    for _ in {1..60}; do mounted && break; sleep 0.1; done
    wait_location "share=private" || fail "the right password opens the share again ($(locations | head -1))"
    sleep 1
    shot again
    has again Connected && has again "$USER" || fail "the bar is back, with the user ($(words again))"
    pass "N14 Connect As… unmounts on Connect, and signs in again"

    # 4. Disconnect.
    click again Disconnect
    for _ in {1..60}; do mounted || break; sleep 0.1; done
    mounted && fail "Disconnect unmounts the share ($(ls "$XDG_RUNTIME_DIR/gvfs"))"
    wait_location "$h" || fail "the tab leaves the share ($(locations | head -1))"
    pass "N14 the bar's Disconnect unmounts the share and the tab goes Home"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
# A short path: smbd and dbus put sockets under it.
W=$(mktemp -d /tmp/xxn14.XXXXXX)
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
    log level = 1 auth_audit:3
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
    XXPLORER_THEME=light XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 240s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS N14 server bar (captures in $out)"

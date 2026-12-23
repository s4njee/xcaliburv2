#!/usr/bin/env bash
# Share backlog N3, N4 and N8 on a private headless labwc, private bus, private GVfs, a private
# gnome-keyring (its files under the work folder) and a loopback Samba with a password share:
#   N3  Connect to Server shows Favourites; + adds the typed address to user-places.xbel and
#       the list; a mounted server joins Recent (state file and the clock menu); − removes a
#       highlighted favourite.
#   N4  the sign-in sheet; a wrong password keeps it up with "incorrect"; the right one with
#       "Remember this password" mounts, and after a Disconnect the server mounts again with no
#       sheet, from the keyring.
#   N8  Ctrl+E disconnects the share holding the current folder and the tab moves out of it.
# Captures OUT_DIR/n3n4n8-*.png. Needs labwc, grim, magick, tesseract, smbd, pdbedit,
# gnome-keyring, wayland-scanner, cc, qdbus6, gvfs-smb and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/share-n3-n4-n8.sh OUT_DIR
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
        grim "$out/n3n4n8-failed.png" || :
        cp "$W"/app*.log "$W"/gvfsd.log "$out/" 2>/dev/null
        echo 1 > "$W/result"
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    shot() {
        grim "$out/n3n4n8-$1.png"
        magick "$out/n3n4n8-$1.png" -negate "$W/$1-neg.png"
        for img in "$out/n3n4n8-$1.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }'
        done > "$W/$1.words"
        # The middle, where sheets sit, at three times the size in black and white.
        magick "$out/n3n4n8-$1.png" -crop 640x560+320+100 +repage -resize 300% -colorspace Gray \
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
    # Up once it answers on the bus (slow when the machine is busy), then a frame drawn.
    for _ in {1..150}; do [[ -n "$(locations)" ]] && break; sleep 0.1; done
    sleep 1
    address="smb://$USER@127.0.0.1:$PORT/private"

    # N3: the form, and + keeps the address as a favourite.
    keys ctrl-shift-k
    sleep 0.6
    shot form
    has form Favourites || fail "Connect to Server shows Favourites ($(cut -f1 "$W/form.words" | tr '\n' ' '))"
    has form "No" || fail "an empty Favourites list says so"
    form_rows form
    type_text "$address"
    shot typed
    ptr move $((LEFT + 494)) "$FIELD_Y" click
    for _ in {1..30}; do grep -q "127.0.0.1:$PORT/private" "$XDG_DATA_HOME/user-places.xbel" 2>/dev/null && break; sleep 0.1; done
    grep -q "127.0.0.1:$PORT/private" "$XDG_DATA_HOME/user-places.xbel" ||
        fail "+ writes the favourite to user-places.xbel"
    sleep 0.5
    shot favourite
    has favourite private || fail "the favourite shows in the list"
    pass "N3 + adds the typed address to Favourites (user-places.xbel)"

    # N4: Enter connects to the typed address; the server asks, a wrong password is refused.
    keys enter
    sleep 3
    shot sheet
    has sheet Sign || fail "the sign-in sheet opens ($(cut -f1 "$W/sheet.words" | tr '\n' ' '))"
    has sheet Remember || fail "the sheet offers Remember this password"
    type_text wrong
    keys enter
    sleep 3
    shot refused
    has refused incorrect || fail "a wrong password says so ($(cut -f1 "$W/refused.words" | tr '\n' ' '))"
    mounted && fail "a wrong password mounted the share"
    pass "N4 a wrong password keeps the sheet up and says it was refused"

    type_text xxplorer-fixture-password
    keys enter
    wait_location "share=private" || fail "the right password opens the share ($(locations | head -1))"
    grep -qx "smb://$USER@127.0.0.1:$PORT/private" "$XDG_STATE_HOME/xxplorer/servers" ||
        fail "the server joins Recent ($(cat "$XDG_STATE_HOME/xxplorer/servers" 2>/dev/null))"
    grep -rq xxplorer-fixture-password "$XDG_STATE_HOME" "$XDG_DATA_HOME/user-places.xbel" "$XDG_CONFIG_HOME" &&
        fail "the password was written to a file"
    pass "N4 the right password mounts; N3 the server is in Recent, without its password"

    # N8: Ctrl+E disconnects and the tab moves out.
    keys ctrl-e
    for _ in {1..60}; do mounted || break; sleep 0.1; done
    mounted && fail "Ctrl+E disconnects the share ($(ls "$XDG_RUNTIME_DIR/gvfs"))"
    wait_location "$h" || fail "the tab leaves the share ($(locations | head -1))"
    pass "N8 Ctrl+E disconnects the share and the tab goes Home"

    # N3 + N4: Recent's clock menu reconnects, and the keyring answers for the server.
    keys ctrl-shift-k
    sleep 0.6
    shot again
    form_rows again
    ptr move $((LEFT + 450)) "$FIELD_Y" click
    sleep 0.5
    shot recent
    has recent Clear || fail "the clock opens Recent with Clear Recent ($(cut -f1 "$W/recent.words" | tr '\n' ' '))"
    ptr move $((LEFT + 308)) $((FIELD_Y + 42)) click
    sleep 0.3
    keys enter
    wait_location "share=private" || fail "Recent reconnects ($(locations | head -1))"
    shot remembered
    has remembered Sign && fail "the remembered password still asked"
    pass "N3 Recent reconnects; N4 the remembered password mounts without the sheet"

    # N3: − removes the highlighted favourite.
    keys ctrl-shift-k
    sleep 0.6
    shot remove
    form_rows remove
    keys down
    ptr move $((LEFT + 498)) "$LIST_Y" click
    for _ in {1..30}; do grep -q "127.0.0.1:$PORT/private" "$XDG_DATA_HOME/user-places.xbel" || break; sleep 0.1; done
    grep -q "127.0.0.1:$PORT/private" "$XDG_DATA_HOME/user-places.xbel" &&
        fail "− removes the favourite from user-places.xbel"
    pass "N3 − removes the highlighted favourite"
    keys escape

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
# A short path: smbd and dbus put sockets under it.
W=$(mktemp -d /tmp/xxn8.XXXXXX)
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
echo "PASS N3 N4 N8 (captures in $out)"

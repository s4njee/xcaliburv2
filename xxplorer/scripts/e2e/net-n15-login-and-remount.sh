#!/usr/bin/env bash
# Share backlog N15 on a private headless labwc, private bus, private GVfs and keyring, a
# loopback Samba with a password share, and a stand-in notification service (fake_plasma):
#   1. A mounted share's sidebar menu has Connect at Login: ticking it writes the share to
#      login-servers and an XDG autostart entry that runs this xxplorer with --connect-saved.
#   2. That command, as login runs it, mounts the share again with its remembered password and
#      no window, and says nothing.
#   3. Recent Files still lists a file on the share while it's unmounted; opening it mounts the
#      share and opens the file.
#   4. A folder on the unmounted share handed to xxplorer (a second launch) mounts it first.
#   5. A login server that can't connect: after a minute of tries, one notification names it,
#      and the share that can is mounted.
# Captures OUT_DIR/n15-*.png. Needs labwc, grim, magick, tesseract, smbd, pdbedit,
# gnome-keyring, wayland-scanner, cc, qdbus6, gvfs-smb, gio and
# target/debug/{xxplorer,spike-set-scale,examples/fake_plasma}.
#   scripts/e2e/net-n15-login-and-remount.sh OUT_DIR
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
        grim "$out/n15-failed.png" || :
        cp "$W"/app*.log "$W"/gvfsd.log "$W"/notices.log "$W"/login*.log "$out/" 2>/dev/null
        echo 1 > "$W/result"
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    shot() {
        grim "$out/n15-$1.png"
        magick "$out/n15-$1.png" -negate "$W/$1-neg.png"
        for img in "$out/n15-$1.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }'
        done > "$W/$1.words"
        # The middle, where sheets sit, at three times the size in black and white.
        magick "$out/n15-$1.png" -crop 640x560+320+100 +repage -resize 300% -colorspace Gray \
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
        grim "$out/n15-$1.png"
        magick "$out/n15-$1.png" -crop 240x760+0+40 +repage -resize 300% -colorspace Gray \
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

    printf xxplorer-e2e-keyring |
        gnome-keyring-daemon --foreground --unlock --components=secrets >"$W/keyring.log" 2>&1 &
    for _ in {1..50}; do busctl --user list 2>/dev/null | grep -q org.freedesktop.secrets && break; sleep 0.1; done
    /usr/lib/gvfsd >"$W/gvfsd.log" 2>&1 &
    "$cargo_target/debug/examples/fake_plasma" --no-jobs --log "$W/notices.log" >"$W/fake-plasma.log" 2>&1 &
    notices_pid=$!
    for _ in {1..50}; do busctl --user list 2>/dev/null | grep -q org.freedesktop.Notifications && break; sleep 0.1; done
    cat > "$XDG_DATA_HOME/recently-used.xbel" <<XBEL
<?xml version="1.0" encoding="UTF-8"?>
<xbel version="1.0" xmlns:bookmark="http://www.freedesktop.org/standards/desktop-bookmarks">
  <bookmark href="file://$share/docs/notes.txt" added="2026-12-21T10:00:00Z" modified="2026-12-21T10:00:00Z" visited="2026-12-21T10:00:00Z"/>
</xbel>
XBEL
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h" >"$W/app.log" 2>&1 &
    app=$!
    # Up once it answers on the bus (slow when the machine is busy), then a frame drawn.
    for _ in {1..150}; do [[ -n "$(locations)" ]] && break; sleep 0.1; done
    sleep 1

    # 1. Connect (the password remembered), then Connect at Login from the share's menu.
    keys ctrl-shift-k
    sleep 0.6
    shot form
    has form Server || { keys ctrl-shift-k; sleep 1; shot form; }
    has form Server || fail "Connect to Server opens ($(words form))"
    type_text "$address"
    keys enter
    sleep 3
    shot sheet
    has sheet Sign || fail "the sign-in sheet opens ($(words sheet))"
    has sheet Remember || fail "the sheet offers Remember this password"
    type_text xxplorer-fixture-password
    keys enter
    wait_location "share=private" || fail "the share opens ($(locations | head -1))"
    # The volume list is read again every 3 s.
    for _ in {1..10}; do sleep 1; sidebar side; at side private >/dev/null && break; done
    read -r x y < <(at side private) || fail "the share is in the sidebar ($(words side))"
    ptr move "$x" "$y"
    ptr right-click
    sleep 0.8
    shot menu
    read -r x y < <(at menu Login) || fail "the share's menu has Connect at Login ($(words menu))"
    ptr move "$x" "$y" click
    entry="$XDG_CONFIG_HOME/autostart/dev.xxplorer.Xxplorer-connect-at-login.desktop"
    for _ in {1..30}; do [[ -f "$entry" ]] && break; sleep 0.1; done
    [[ -f "$entry" ]] || fail "Connect at Login writes an autostart entry ($(ls "$XDG_CONFIG_HOME/autostart" 2>&1))"
    exec_line=$(sed -n 's/^Exec=//p' "$entry")
    [[ "$exec_line" == "$cargo_target/debug/xxplorer --connect-saved" ]] ||
        fail "the entry runs this xxplorer with --connect-saved ($exec_line)"
    grep -qx "smb://$USER@127.0.0.1:$PORT/private" "$XDG_CONFIG_HOME/xxplorer/login-servers" ||
        fail "the share is in login-servers ($(cat "$XDG_CONFIG_HOME/xxplorer/login-servers" 2>&1))"
    pass "N15 Connect at Login lists the share and writes an autostart entry running --connect-saved"

    # 2. As at login: the entry's command mounts the share again, quietly.
    keys ctrl-e
    for _ in {1..60}; do mounted || break; sleep 0.1; done
    mounted && fail "Ctrl+E disconnects the share first"
    timeout 90 $exec_line >"$W/login.log" 2>&1 || fail "--connect-saved ends well ($(tail -3 "$W/login.log"))"
    mounted || fail "--connect-saved mounts the share ($(ls "$XDG_RUNTIME_DIR/gvfs"))"
    grep -q "^notify" "$W/notices.log" 2>/dev/null && fail "nothing to say when all connect ($(cat "$W/notices.log"))"
    pass "N15 --connect-saved mounts the share with its remembered password, saying nothing"

    # 3. Recent Files keeps the share's file while unmounted; opening it mounts and opens it.
    unmount
    keys alt-home
    sleep 1
    sidebar recent
    read -r x y < <(awk -F '\t' '$1 == "Files" { print $2, $3; exit }' "$W/recent.words" | grep .) ||
        fail "Recent Files is in the sidebar ($(words recent))"
    for _ in 1 2 3; do
        ptr move "$x" "$y" click
        sleep 2
        shot recents
        has recents 'notes' && break
    done
    has recents notes || fail "Recent Files lists the file on the unmounted share ($(words recents))"
    read -r x y < <(at recents 'notes\.txt') || fail "the file's row ($(words recents))"
    # Select, then Enter; again if the key went astray (the app logs the remount it starts).
    for _ in 1 2 3; do
        ptr move "$x" "$y" click
        sleep 0.8
        keys enter
        for _ in {1..30}; do grep -q "mounting smb" "$W/app.log" && break 2; sleep 0.1; done
    done
    # Mounting takes a while when the machine is busy.
    for _ in {1..300}; do [[ -s "$W/opened" ]] && break; sleep 0.1; done
    mounted || fail "opening the recent file mounts its share"
    grep -qx "$share/docs/notes.txt" "$W/opened" 2>/dev/null ||
        fail "the file opens once mounted ($(cat "$W/opened" 2>&1))"
    pass "N15 a recent file on an unmounted share stays listed; opening it mounts the share and opens it"

    # 4. A folder on the unmounted share, handed over by a second launch.
    keys alt-home
    sleep 0.5
    unmount
    "$cargo_target/debug/xxplorer" "$share/docs" >>"$W/app.log" 2>&1 || :
    wait_location "share=private.*/docs" || fail "the folder opens once its share is mounted ($(locations | head -1))"
    pass "N15 a folder on an unmounted share, handed to xxplorer, mounts the share first"

    # 5. One that can't connect: one notification after a minute of tries.
    keys alt-home
    sleep 0.5
    unmount
    printf 'smb://127.0.0.1:1/nothing\n' >> "$XDG_CONFIG_HOME/xxplorer/login-servers"
    started=$(date +%s)
    timeout 120 $exec_line >"$W/login2.log" 2>&1 || fail "--connect-saved ends ($(tail -3 "$W/login2.log"))"
    took=$(( $(date +%s) - started ))
    mounted || fail "the share that can connect does"
    notices=$(grep -c "^notify" "$W/notices.log" 2>/dev/null || :)
    [[ "$notices" == 1 ]] || fail "one notification ($(cat "$W/notices.log" 2>&1))"
    grep -q "^notify .*didn't connect at login | 127.0.0.1" "$W/notices.log" ||
        fail "it names the server that didn't connect ($(cat "$W/notices.log"))"
    (( took >= 50 && took < 100 )) || fail "it kept trying for about a minute (${took}s)"
    [[ -e "$XDG_CONFIG_HOME/xxplorer/login-failures" ]] && fail "told by notification, not kept for a window"
    pass "N15 a server that can't connect at login is named in one notification after a minute of tries"

    kill "$app" "$notices_pid"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
# A short path: smbd and dbus put sockets under it.
W=$(mktemp -d /tmp/xxn15.XXXXXX)
smb_pid=
# smbd starts RPC helpers (samba-dcerpcd, rpcd_*) for share listings that outlive it: stop
# those serving this check's own config too.
# set +e: a step that finds nothing to stop mustn't skip the rest (set -e holds in traps).
trap 'set +e; kill "$smb_pid" 2>/dev/null; pkill -f -- "--configfile=$W/smb.conf" 2>/dev/null; pkill -f -- "--log $W/notices.log" 2>/dev/null; rm -rf "$W"' EXIT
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
# Text files open in a stand-in app that notes what it was given (private XDG folders only).
mkdir -p "$W/xdg/data/applications" "$W/xdg/config"
printf '#!/bin/sh\nprintf "%%s\\n" "$1" >> "%s/opened"\n' "$W" > "$W/open-marker"
chmod +x "$W/open-marker"
cat > "$W/xdg/data/applications/xx-open-marker.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Open marker
Exec=$W/open-marker %f
MimeType=text/plain;
DESKTOP
printf '[Default Applications]\ntext/plain=xx-open-marker.desktop\n' > "$W/xdg/config/mimeapps.list"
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
timeout 420s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS N15 reconnect at login and on demand (captures in $out)"

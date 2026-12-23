#!/usr/bin/env bash
# Share backlog N13 (the network browser) on a private headless labwc, private bus, private GVfs
# and keyring, a loopback Samba with a password share, and a stand-in Avahi on the private bus
# (scripts/e2e/fake-avahi.py; the app is pointed at it as its system bus). Avahi announces:
#   NASBOX   SMB, resolving to the loopback Samba;
#   LAGGARD  SMB, whose resolve takes 25 s (a slow host);
#   OLDNAS   NFS, withdrawn partway through;
#   THISBOX  SMB, marked as this machine's own.
# Checks: NASBOX and OLDNAS appear under Network while LAGGARD still resolves, THISBOX never
# does; OLDNAS goes when withdrawn and LAGGARD comes when resolved (live); clicking NASBOX signs
# in, lists its shares, and Connect mounts the one chosen.
# WS-Discovery (Windows machines) is checked by crates/xx-sys/tests/ws_discovery.rs; the app's
# own probes here go to the real network and find nothing that is checked.
# Captures OUT_DIR/n13-*.png. Needs labwc, grim, magick, tesseract, smbd, pdbedit,
# gnome-keyring, wayland-scanner, cc, qdbus6, gvfs-smb, python3-gobject and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/net-n13-network-browser.sh OUT_DIR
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
        grim "$out/n13-failed.png" || :
        cp "$W"/app*.log "$W"/gvfsd.log "$W"/avahi.log "$out/" 2>/dev/null
        echo 1 > "$W/result"
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    shot() {
        grim "$out/n13-$1.png"
        magick "$out/n13-$1.png" -negate "$W/$1-neg.png"
        for img in "$out/n13-$1.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }'
        done > "$W/$1.words"
        # The middle, where sheets sit, at three times the size in black and white.
        magick "$out/n13-$1.png" -crop 640x560+320+100 +repage -resize 300% -colorspace Gray \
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
    # A word in the dialog: right of the sidebar, whose "Connect to Server…" also says Connect.
    click() { # SHOT WORD
        local x y
        read -r x y < <(awk -F '\t' -v w="$2" '$1 ~ "^" w "[|.,:;!]*$" && $2 > 300 { print $2, $3; exit }' \
            "$W/$1.words" | grep .) || fail "$2 is on screen ($(words "$1"))"
        ptr move "$x" "$y" click
    }
    # The sidebar, at 3× in black and white: its names, with their place on screen.
    sidebar() {
        grim "$out/n13-$1.png"
        magick "$out/n13-$1.png" -crop 240x760+0+40 +repage -resize 300% -colorspace Gray \
            -threshold 60% "$W/$1-side.png"
        tesseract "$W/$1-side.png" stdout --psm 11 tsv 2>/dev/null |
            awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int(($7 + $9 / 2) / 3) "\t" int(($8 + $10 / 2) / 3 + 40) }' \
            > "$W/$1.words"
    }
    listed() { sidebar "$1"; has "$1" "$2"; }

    printf xxplorer-e2e-keyring |
        gnome-keyring-daemon --foreground --unlock --components=secrets >"$W/keyring.log" 2>&1 &
    for _ in {1..50}; do busctl --user list 2>/dev/null | grep -q org.freedesktop.secrets && break; sleep 0.1; done
    /usr/lib/gvfsd >"$W/gvfsd.log" 2>&1 &
    cat > "$W/services.json" <<JSON
[
  {"name": "NASBOX", "type": "_smb._tcp", "host": "nasbox.invalid", "address": "127.0.0.1", "port": $PORT},
  {"name": "NASBOX", "type": "_device-info._tcp", "txt": ["model=MacSamba"]},
  {"name": "LAGGARD", "type": "_smb._tcp", "host": "laggard.invalid", "address": "127.0.0.2", "port": 445, "delay": 25},
  {"name": "OLDNAS", "type": "_nfs._tcp", "host": "oldnas.invalid", "address": "127.0.0.3", "port": 2049, "txt": ["path=/srv"], "remove_when": "$W/withdraw-oldnas"},
  {"name": "THISBOX", "type": "_smb._tcp", "address": "127.0.0.4", "port": 445, "flags": 8}
]
JSON
    python3 "$root/scripts/e2e/fake-avahi.py" "$W/services.json" >"$W/avahi.log" 2>&1 &
    for _ in {1..50}; do busctl --user list 2>/dev/null | grep -q org.freedesktop.Avahi && break; sleep 0.1; done
    busctl --user list 2>/dev/null | grep -q org.freedesktop.Avahi || fail "the stand-in Avahi is on the bus ($(cat "$W/avahi.log"))"
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    DBUS_SYSTEM_BUS_ADDRESS="$DBUS_SESSION_BUS_ADDRESS" "$cargo_target/debug/xxplorer" "$h" >"$W/app.log" 2>&1 &
    app=$!
    started=$(date +%s)

    # 1. Found ones appear; the slow one doesn't hold them up; this machine's own isn't listed.
    for _ in {1..20}; do listed found NASBOX && has found OLDNAS && break; sleep 0.5; done
    has found NASBOX || fail "NASBOX is under Network ($(words found))"
    has found OLDNAS || fail "OLDNAS (NFS) is under Network ($(words found))"
    has found LAGGARD && fail "LAGGARD is listed only once resolved"
    (( $(date +%s) - started < 20 )) || fail "the others were listed before the slow resolve ended"
    has found THISBOX && fail "this machine's own services aren't listed"
    pass "N13 found servers appear under Network while a slow one still resolves; this machine's aren't listed"

    # 2. Live: a withdrawn server goes, a slow one comes.
    touch "$W/withdraw-oldnas"
    for _ in {1..20}; do listed gone OLDNAS || break; sleep 0.5; done
    has gone OLDNAS && fail "OLDNAS goes when it's withdrawn ($(words gone))"
    for _ in {1..40}; do listed late LAGGARD && break; sleep 0.5; done
    has late LAGGARD || fail "LAGGARD comes once resolved ($(words late))"
    pass "N13 the list follows the network: withdrawn servers go, resolved ones come"

    # 3. Opening a server: its shares (listed with or without signing in), Connect mounts the
    # one chosen, signing in when the server asks.
    sign_in() { # SHOT
        # The name has the focus when empty; filled in (as when mounting a listed share), the
        # password has. The keyring is the check's own.
        if ! has "$1" "$USER"; then
            type_text "$USER"
            keys tab tab
        fi
        type_text xxplorer-fixture-password
        keys enter
        sleep 3
    }
    read -r x y < <(at late NASBOX) || fail "NASBOX's row"
    ptr move "$x" "$y" click
    sleep 3
    shot opened
    if has opened Sign; then
        sign_in opened
        shot opened
    fi
    has opened Choose || fail "NASBOX's shares are listed ($(words opened))"
    # The only share starts ticked: Connect at once.
    read -r px py < <(awk -F '\t' '$1 ~ "^private" && $2 > 300 { print $2, $3; exit }' "$W/opened.words") ||
        fail "the share is listed ($(words opened))"
    tick=$(magick "$out/n13-opened.png" -crop 12x12+$((px - 45))+$((py - 6)) +repage -colorspace HSL \
        -channel G -separate -format '%[fx:mean]' info:)
    awk -v s="$tick" 'BEGIN { exit !(s > 0.3) }' || fail "the only share starts ticked (saturation $tick)"
    click opened Connect
    for _ in {1..30}; do mounted && break; sleep 0.1; done
    if ! mounted; then
        shot asked
        has asked Sign || fail "Connect mounts the share, or asks who ($(words asked))"
        sign_in asked
    fi
    for _ in {1..60}; do mounted && break; sleep 0.1; done
    mounted || fail "Connect mounts the share chosen ($(ls "$XDG_RUNTIME_DIR/gvfs"))"
    wait_location "share=private" || fail "the share opens ($(locations | head -1))"
    pass "N13 opening a found server lists its shares, and Connect mounts one"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
# A short path: smbd and dbus put sockets under it.
W=$(mktemp -d /tmp/xxn13.XXXXXX)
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
timeout 300s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS N13 network browser (captures in $out)"

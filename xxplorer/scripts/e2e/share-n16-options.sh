#!/usr/bin/env bash
# Share backlog N16 on a private headless labwc and a private bus. Never presses Connect, so
# pkexec never runs:
#   1. Without the mount helper, Connect to Server's Options has no kernel client.
#   2. With it (XXPLORER_MOUNT_HELPER), Options has "Use the kernel client"; ticked for an SMB
#      address it shows Require encryption, and + keeps both with the favourite.
#   3. For an NFS address the kernel client shows the NFS version, and no encryption.
# Captures OUT_DIR/n16-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc,
# qdbus6 and target/debug/{xxplorer,xxplorer-mount-helper,spike-set-scale}.
#   scripts/e2e/share-n16-options.sh OUT_DIR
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
        grim "$out/n16-failed.png" || :
        cp "$W"/app*.log "$out/" 2>/dev/null
        echo 1 > "$W/result"
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    shot() {
        grim "$out/n16-$1.png"
        magick "$out/n16-$1.png" -negate "$W/$1-neg.png"
        for img in "$out/n16-$1.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }'
        done > "$W/$1.words"
        # The middle, where sheets sit, at three times the size in black and white.
        magick "$out/n16-$1.png" -crop 640x560+320+100 +repage -resize 300% -colorspace Gray \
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
        # Taller now, the dialog sits higher.
        form_rows "$1-open"
    }
    # Enter in the address field connects (the button's white-on-red text eludes OCR).
    connect_button() { # SHOT
        form_rows "$1"
        ptr move $((LEFT + 200)) "$FIELD_Y" click
        keys enter
    }
    places="$XDG_DATA_HOME/user-places.xbel"
    start() { # HELPER
        XXPLORER_MOUNT_HELPER=$1 "$cargo_target/debug/xxplorer" "$h" >>"$W/app.log" 2>&1 &
        app=$!
        for _ in {1..150}; do [[ -n "$(locations)" ]] && break; sleep 0.1; done
        sleep 1
    }
    retype() { # SHOT TEXT
        form_rows "$1"
        ptr move $((LEFT + 200)) "$FIELD_Y" click
        keys ctrl-a
        type_text "$2"
        sleep 0.5
    }

    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null

    # 1. No helper installed.
    start "$W/no-such-helper"
    open_form bare
    form_rows bare
    type_text smb://nas/media
    open_options bare
    has bare-open kernel && fail "without the helper there's no kernel client ($(words bare-open))"
    pass "N16 without the mount helper, Options has no kernel client"
    kill "$app"
    wait "$app" 2>/dev/null || :

    # 2. The helper there: tick it for an SMB address, then +.
    start "$cargo_target/debug/xxplorer-mount-helper"
    open_form smb
    form_rows smb
    type_text smb://nas/media
    open_options smb
    read -r KX KY < <(at smb-open kernel) || fail "Options has the kernel client ($(words smb-open))"
    has smb-open encryption && fail "Require encryption waits for the kernel client"
    ptr move "$KX" "$KY" click
    sleep 0.5
    shot smb-kernel
    has smb-kernel encryption || fail "ticked, it shows Require encryption ($(words smb-kernel))"
    has smb-kernel version && fail "an SMB address has no NFS version"
    read -r EX EY < <(at smb-kernel encryption)
    ptr move "$EX" "$EY" click
    sleep 0.3
    form_rows smb-kernel
    ptr move $((LEFT + 494)) "$FIELD_Y" click
    for _ in {1..30}; do grep -q "<KernelClient>true</KernelClient>" "$places" 2>/dev/null && break; sleep 0.1; done
    grep -q "<KernelClient>true</KernelClient>" "$places" 2>/dev/null ||
        fail "+ keeps the kernel client with the favourite"
    grep -q "<SmbEncrypt>true</SmbEncrypt>" "$places" || fail "and Require encryption"
    pass "N16 ticked for an SMB share, the kernel client shows Require encryption, and + keeps both"

    # 3. An NFS address.
    retype smb-kernel nfs://freya/srv/media
    shot nfs
    read -r KX KY < <(at nfs kernel) || fail "the kernel client is offered for NFS ($(words nfs))"
    has nfs version && fail "a typed address starts with the kernel client unticked"
    ptr move "$KX" "$KY" click
    sleep 0.5
    shot nfs-kernel
    has nfs-kernel Automatic && has nfs-kernel version || fail "ticked, it shows the NFS version ($(words nfs-kernel))"
    has nfs-kernel encryption && fail "and no SMB encryption"
    pass "N16 for an NFS export, the kernel client shows the NFS version"

    keys escape
    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d /tmp/xxn16.XXXXXX)
# set +e: a step that finds nothing to stop mustn't skip the rest (set -e holds in traps).
trap 'set +e; rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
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
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$h" W USER="$(id -un)" \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=light XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 240s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS N16 kernel client options (captures in $out)"

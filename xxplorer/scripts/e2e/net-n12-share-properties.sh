#!/usr/bin/env bash
# N12 (a share's details in Properties) on a private headless labwc and private bus. The share
# is a folder named as GVfs names an SMB share it mounted (`smb-share:server=nas,share=media,
# user=bob`) in the private runtime folder's gvfs/: what Properties shows comes from that name
# and the mount table, so no server is needed.
#   1. Properties on a plain folder has no Server section.
#   2. Properties on the share's root shows its address, protocol, user, what mounted it, and
#      its capacity.
#   3. Copy puts the address on the clipboard.
# Captures OUT_DIR/n12-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6,
# wl-paste
# and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/net-n12-share-properties.sh OUT_DIR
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
        grim "$out/n12-failed.png" || :
        cp "$W"/app*.log "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    items() { locations | head -1 | cut -f2; }
    wait_for() { # COMMAND EXPECTED
        for _ in {1..80}; do [[ "$($1)" == "$2" ]] && return; sleep 0.1; done
        return 1
    }
    shot() {
        grim "$out/$1.png"
        # The negative too: OCR misses dark text on light buttons ("Show in Folder").
        # Twice the size: 13 px text is small for OCR.
        magick "$out/$1.png" -resize 200% "$W/$1-big.png"
        magick "$W/$1-big.png" -negate "$W/$1-neg.png"
        for img in "$W/$1-big.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int(($7 + $9 / 2) / 2) "\t" int(($8 + $10 / 2) / 2) }'
        done > "$W/$1.words"
    }
    # OCR sometimes adds punctuation ("Here|"); an empty result fails `read` (bash's read of
    # an empty string would otherwise succeed and click nowhere).
    at() {
        local r
        r=$(grep -m1 -E "^$2[|.,:;!]*"$'\t' "$W/$1.words" | cut -f2,3 | tr '\t' ' ')
        [[ -n "$r" ]] && echo "$r"
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    conf="$W/xdg/config/xxplorer/config.toml"
    words() { cut -f1 "$W/$1.words" | sort -u | tr '\n' ' '; }
    has() { grep -qE "^$2[|.,:;]*"$'\t' "$W/$1.words"; } # SHOT WORD
    launch() {
        "$cargo_target/debug/xxplorer" "$XDG_RUNTIME_DIR/gvfs" >>"$W/app.log" 2>&1 &
        app=$!
        sleep 3
        wait_for items 2 || fail "the folder is listed ($(items))"
        sleep 1
    }
    launch
    # find SHOT WORD: sets cx and cy (the lowest on screen).
    find_word() {
        local r
        r=$(grep -E "^$2[|.,:;!…]*"$'\t' "$W/$1.words" | sort -t$'\t' -k3,3n | tail -1 | cut -f2,3 | tr '\t' ' ' || :)
        [[ -n "$r" ]] || fail "$2 is on screen in $1 (read: $(words "$1"))"
        read -r cx cy <<< "$r"
    }

    # 1. A plain folder.
    keys home alt-enter
    sleep 2
    shot n12-plain
    has n12-plain Location || fail "Properties opens (read: $(words n12-plain))"
    if has n12-plain Protocol; then fail "a plain folder has no Server section"; fi
    pass "N12 a plain folder's Properties has no Server section"
    keys escape
    sleep 1

    # 2. The share's root.
    keys home down alt-enter
    sleep 2
    shot n12-share
    for word in Server Protocol SMB Connected bob GVfs Capacity Available Copy; do
        has n12-share "$word" || fail "Properties shows $word (read: $(words n12-share))"
    done
    grep -qE "//nas/media" "$W/n12-share.words" ||
        fail "Properties shows smb://nas/media (read: $(words n12-share))"
    pass "N12 Properties on a share shows its address, SMB, bob, GVfs and its capacity"

    # 3. Copy.
    find_word n12-share Copy
    ptr move "$cx" "$cy" click
    sleep 0.5
    copied=$(wl-paste -n 2>/dev/null || :)
    [[ "$copied" == smb://nas/media ]] || fail "Copy puts the address on the clipboard ($copied)"
    pass "N12 Copy puts smb://nas/media on the clipboard"
    keys escape

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
mkdir -p "$h/work" "$W/xdg/config/xxplorer" "$W/xdg/state/xxplorer"
printf '[appearance]\ntheme = "dark"\n' > "$W/xdg/config/xxplorer/config.toml"
mkdir -p "$W/runtime/gvfs/plain" "$W/runtime/gvfs/smb-share:server=nas,share=media,user=bob"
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
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$h" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=shadcn-dark XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 180s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS N12 share properties (captures in $out)"

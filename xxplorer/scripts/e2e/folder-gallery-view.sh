#!/usr/bin/env bash
# Gallery view (Ctrl+4), scrollbars and image icons on a private, headless Wayland and D-Bus session.
# Needs labwc, grim, magick, python3, wayland-scanner, cc and the binaries below.
# Run: scripts/e2e/folder-gallery-view.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
bin=${XXPLORER_E2E_BIN_DIR:-"${CARGO_TARGET_DIR:-$root/../target}/debug"}

if [[ "${1:-}" == --nested ]]; then
    out=$2
    app=
    trap 'if [[ -n "$app" ]]; then kill "$app" 2>/dev/null || :; fi' EXIT
    pass() { echo "PASS $*" >>"$out/report"; }
    fail() { echo "FAIL $*" >>"$out/report"; exit 1; }
    keys() { "$W/keyboard" "$@"; sleep .25; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep .25; }
    start() {
        "$bin/xxplorer" "$W/media" >>"$out/app.log" 2>&1 &
        app=$!
    }
    # Poll actual rendered pixels, not merely whether a thumbnail exists in the cache.
    # Args: screenshot, color channel, X/Y/width/height, minimum pixel count, aspect if wanted.
    image() {
        local shot=$1
        shift
        for _ in {1..28}; do
            if grim "$out/$shot.png" && python3 - "$out/$shot.png" "$@" <<'PY'
import subprocess
import sys

path, channel, x, y, width, height, minimum, *shape = sys.argv[1:]
off = {"red": 0, "green": 1, "blue": 2}[channel]
width, height, minimum = map(int, (width, height, minimum))
rgb = subprocess.check_output(
    ["magick", path, "-crop", f"{width}x{height}+{x}+{y}", "+repage", "-alpha", "off", "-depth", "8", "rgb:-"]
)
hits = [
    i // 3
    for i in range(0, len(rgb), 3)
    if rgb[i + off] >= 150 and all(rgb[i + off] - rgb[i + k] > 90 for k in range(3) if k != off)
]
if len(hits) < minimum:
    sys.exit(1)
if shape:
    xs, ys = zip(*(divmod(p, width)[::-1] for p in hits))
    span_x, span_y = max(xs) - min(xs) + 1, max(ys) - min(ys) + 1
    aspect = span_x / span_y
    expect = float(shape[0])
    if abs(aspect - expect) > 0.10 * expect:
        sys.exit(1)
PY
            then return 0; fi
            sleep .18
        done
        return 1
    }

    # Find the center of the visibly painted thumb at the far edge, within a vertical range.
    thumb() {
        local shot=$1 low=$2 high=$3
        for _ in {1..24}; do
            if grim "$out/$shot.png" && magick "$out/$shot.png" -crop '1x650+1266+92' +repage -depth 8 gray:- | python3 -c '
import sys
pixels = sys.stdin.buffer.read()
ys = [92 + y for y, value in enumerate(pixels) if 105 <= value <= 220]
if len(ys) < 8:
    sys.exit(1)
center = (ys[0] + ys[-1]) // 2
if not int(sys.argv[1]) <= center <= int(sys.argv[2]):
    sys.exit(1)
print(center)
' "$low" "$high"; then return 0; fi
            sleep .16
        done
        return 1
    }

    "$bin/spike-set-scale" 1 1280 800 >/dev/null
    start
    sleep 4 # the window has to have the keyboard first
    image list-image red 230 83 110 44 60 || fail "List should show the source image as its icon"
    # The blue fixture has an invalid UTF-8 byte in its filename.
    image list-byte-path blue 230 145 110 52 60 || fail "thumbnail for a native byte filename"
    # The portrait's icon ends with its row, above the next file's.
    spill=$(magick "$out/list-byte-path.png" -crop 20x8+267+146 +repage -colorspace gray -format '%[fx:maxima]' info:)
    awk -v s="$spill" 'BEGIN { exit !(s < 0.3) }' || fail "a tall image should stay inside its row"
    pass "List renders image contents as icons, including a non-Unicode filename"
    thumb list-scrollbar-top 90 330 >/dev/null || fail "List should have a visible scrollbar when it overflows"
    ptr move 1266 754 click
    image list-scrolled red 230 580 110 178 60 || fail "clicking the track should scroll the last file into view"
    thumb list-scrollbar-bottom 530 742 >/dev/null || fail "the List scrollbar should reflect its new position"
    keys home
    pass "List shows a minimal scrollbar and clicking the track scrolls the files"

    keys ctrl-2
    image icons-image red 234 68 180 132 900 || fail "Icon view should retain its image thumbnail"
    cover=$(magick "$out/icons-image.png" -crop 60x44+418+150 +repage -fuzz 12% -fill black +opaque '#19df20' -format '%[fx:maxima]' info:)
    awk -v c="$cover" 'BEGIN { exit !(c < 0.3) }' || fail "a tall image should not cover its name"
    thumb icons-scrollbar 90 450 >/dev/null || fail "Icon view should show a scrollbar when the grid overflows"
    pass "Icon view still renders image thumbnails and shows a scrollbar"

    keys ctrl-3
    image columns-image red 395 68 410 132 60 || fail "Column view should draw the image instead of a generic icon"
    pass "Column view renders image contents as icons"

    ptr move 784 32 click
    image gallery-landscape red 235 65 935 645 60000 2 || fail "Gallery should fit the landscape preview"
    image gallery-filmstrip green 1180 120 98 90 250 || fail "the second thumbnail must be in a right-side strip"
    pass "Gallery fits a large preview beside a vertical thumbnail strip on the right"

    keys down
    image gallery-portrait green 235 65 935 645 28000 0.5 || fail "Down should select and fit the portrait"
    ptr move 1228 92 click
    image gallery-click red 235 65 935 645 60000 2 || fail "a strip click should select without opening the file"
    pass "Down and a strip click switch the preview without changing the folder"

    thumb_y=$(thumb gallery-scrollbar-top 90 190) || fail "the overflowing thumbnail strip should show a scrollbar"
    ptr move 1266 "$thumb_y" down move 1266 752 up
    thumb gallery-scrollbar-bottom 665 742 >/dev/null || fail "dragging the Gallery thumb should scroll the strip"
    image gallery-dragged red 1180 520 90 235 300 || fail "dragging should reveal the last thumbnail"
    image gallery-still-selected red 235 65 895 645 60000 2 || fail "scrollbar drag must not change the preview"
    pass "the Gallery scrollbar drags independently of preview selection"

    keys end
    image gallery-scrolled red 1180 65 98 655 500 || fail "the thumbnail strip should follow the keyboard to the end"
    pass "the right strip scrolls to the keyboard selection"

    kill "$app"
    wait "$app" || :
    app=
    start
    image gallery-reopened red 235 65 935 645 60000 2 || fail "Gallery mode should be kept for the folder after restart"
    pass "Gallery mode is restored after a restart"
    exit 0
fi

out=$(mkdir -p "$1" && cd "$1" && pwd)
: >"$out/report"
: >"$out/app.log"
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
mkdir -p "$W/home" "$W/media" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,config,data}
chmod 700 "$W/runtime"
magick -size 640x320 xc:'#ef2214' "$W/media/a-landscape.png"
magick -size 320x640 xc:'#19df20' "$W/media/b-portrait.jpg"
magick -size 320x320 xc:'#1620ef' "$W/blue.png"
mv "$W/blue.png" "$W/media/"$'c-native-\xff.png'
for i in {1..46}; do printf '%s\n' "Document $i" >"$W/media/d-$i.txt"; done
magick -size 320x320 xc:'#ef2214' "$W/media/z-last.png"
# A single click must still select a file in Gallery even with click-to-open enabled.
mkdir -p "$W/xdg/config/xxplorer"
printf '[behaviour]\nclick = "single"\n' >"$W/xdg/config/xxplorer/config.toml"

reg="${CARGO_HOME:-$HOME/.cargo}/registry/src"
build() {
    local name=$1 source=$2 protocol=$3
    shift 3
    local xml
    xml=$(find "$reg" -name "$protocol" -print -quit)
    wayland-scanner client-header "$xml" "$W/$name.h"
    wayland-scanner private-code "$xml" "$W/$name.c"
    cc -I "$W" "$root/spikes/dnd/$source" "$W/$name.c" -lwayland-client "$@" -o "$W/$name"
}
build keyboard virtual-keyboard.c virtual-keyboard-unstable-v1.xml -lxkbcommon
build pointer virtual-pointer.c wlr-virtual-pointer-unstable-v1.xml
cat >"$W/config/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="dev.xxplorer.Xxplorer"><action name="Maximize"/></windowRule>
  </windowRules>
</labwc_config>
XML
export W HOME="$W/home" XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" \
    XDG_STATE_HOME="$W/xdg/state" XDG_CONFIG_HOME="$W/xdg/config" XDG_DATA_HOME="$W/xdg/data" \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=dark XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_THUMBNAILS XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$root/scripts/e2e/folder-gallery-view.sh" "$out"
timeout 60s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$out/labwc.log" 2>&1 || :
cat "$out/report"
grep -q '^PASS Gallery mode is restored after a restart$' "$out/report"

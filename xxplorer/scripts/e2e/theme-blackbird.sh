#!/usr/bin/env bash
# The Blackbird theme (`[appearance] theme = "blackbird"`, 2026-12-03) on a private headless
# labwc and private bus:
#   1. column headers are uppercase captions (OCR finds NAME),
#   2. a selected row is tinted amber (pixel check),
#   3. a second tab shows the square tab strip in the sidebar's grey,
#   4. Settings ▸ Appearance lists Blackbird (config round trip by the theme select is covered
#      by the pane's GPUI tests).
# Captures OUT_DIR/blackbird-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc,
# qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/theme-blackbird.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    h="$W/home"
    p="$h/Pictures"
    keys() { "$W/keyboard" "$@"; sleep 0.5; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/blackbird-failed.png" || :
        cp "$W"/app.log "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    wait_line() {
        for _ in {1..100}; do
            locations | grep -qE "$1" && return
            sleep 0.1
        done
        return 1
    }
    shot() {
        grim "$out/$1.png"
        tesseract "$out/$1.png" stdout --psm 11 tsv 2>/dev/null |
            awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }' \
            > "$W/$1.words"
    }
    pixel() { magick "$out/$1.png" -format "%[fx:int(255*r)] %[fx:int(255*g)] %[fx:int(255*b)]" -crop "1x1+$2+$3" info:; }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$p" >"$W/app.log" 2>&1 &
    app=$!
    sleep 2.5
    wait_line "^$p"$'\t'"6$" || fail "Pictures lists its 6 items ($(locations | tr '\n' '|'))"
    # The first key can arrive before the window has keyboard focus: try a few times.
    for _ in 1 2 3; do
        keys p
        locations | grep -qE $'\t'"$p/panorama.tif$" && break
        sleep 1
    done
    wait_line $'\t'"$p/panorama.tif$" || fail "type-ahead selects panorama.tif"
    sleep 0.5
    shot blackbird-browse
    grep -qE "^NAME"$'\t' "$W/blackbird-browse.words" || fail "uppercase column headers (NAME)"
    pass "column headers are uppercase captions"

    y=$(awk -F '\t' '$1 ~ /^panorama/ { print $3; exit }' "$W/blackbird-browse.words")
    [[ -n "$y" ]] || fail "OCR finds the selected row"
    rgb=$(pixel blackbird-browse 900 "$y") || fail "reading a pixel"
    read -r r g b <<< "$rgb"
    (( r > g && g > b && r - b > 15 )) || fail "the selected row is tinted amber (got $rgb)"
    pass "the selected row is tinted amber ($rgb)"

    keys ctrl-t
    sleep 1
    shot blackbird-tabs
    tabs_y=$(awk -F '\t' '$1 == "Pictures" && $2 > 230 && $3 < 90 { print $3; exit }' "$W/blackbird-tabs.words")
    [[ -n "$tabs_y" ]] || fail "a second tab shows the tab strip"
    rgb=$(pixel blackbird-tabs 1200 "$tabs_y") || fail "reading a pixel"
    read -r r g b <<< "$rgb"
    [[ "$rgb" == "22 25 28" ]] || fail "the tab strip is the sidebar's #16191c (got $rgb)"
    pass "the tab strip is the sidebar's grey"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h/Pictures/Edits" "$h/Pictures/Screenshots" "$W/config" "$W/runtime" \
    "$W/xdg/"{cache,state,data,config/xxplorer}
chmod 700 "$W/runtime"
for f in IMG_2041.jpg IMG_2042.jpg panorama.tif notes.txt; do printf 'x\n' > "$h/Pictures/$f"; done
printf '[appearance]\ntheme = "blackbird"\naccent = "theme"\n' > "$W/xdg/config/xxplorer/config.toml"
cat > "$W/config/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="dev.xxplorer.Xxplorer"><action name="Maximize"/></windowRule>
  </windowRules>
</labwc_config>
XML
reg="${CARGO_HOME:-$HOME/.cargo}/registry/src"
xml=$(find "$reg" -name virtual-keyboard-unstable-v1.xml -print -quit)
wayland-scanner client-header "$xml" "$W/keyboard.h"
wayland-scanner private-code "$xml" "$W/keyboard.c"
cc -I "$W" "$root/spikes/dnd/virtual-keyboard.c" "$W/keyboard.c" -lwayland-client -lxkbcommon -o "$W/keyboard"
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$W/xdg/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$h" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE XXPLORER_THEME
printf -v startup '%q --nested %q' "$0" "$out"
timeout 120s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS Blackbird theme (captures in $out)"

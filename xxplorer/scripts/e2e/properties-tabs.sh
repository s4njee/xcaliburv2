#!/usr/bin/env bash
# Properties in tabs with parallel totals (2026-12-03; plan §11) on a private headless labwc
# and private bus, over a fixture ~/Data (photos/: three 1 MB files and raw/ with two 500 kB
# ones; notes.txt, 1000 bytes):
#   1. Alt+Enter on photos opens Properties on General: "4.0 MB · 5 files, 1 folder" and its
#      disk usage,
#   2. the Permissions tab shows the Owner/Group/Others checkboxes,
#   3. Ctrl+A then Alt+Enter shows "2 items" with one combined total (6 files, 1 folder).
# Captures OUT_DIR/properties-*.png. Needs labwc, grim, magick, tesseract, python3,
# wayland-scanner, cc, qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/properties-tabs.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    h="$W/home"
    keys() { "$W/keyboard" "$@"; sleep 0.6; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.5; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/properties-failed.png" || :
        cp "$W"/app.log "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null | head -1 || :
    }
    wait_line() {
        for _ in {1..150}; do
            locations | grep -qE "$1" && return
            sleep 0.1
        done
        return 1
    }
    shot() { # OCR at 2x; coordinates are halved back to the screen's.
        grim "$out/$1.png"
        magick "$out/$1.png" -resize 200% "$W/$1-2x.png"
        magick "$W/$1-2x.png" -negate "$W/$1-neg.png"
        for img in "$W/$1-2x.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int(($7 + $9 / 2) / 2) "\t" int(($8 + $10 / 2) / 2) }'
        done > "$W/$1.words"
    }
    at() { # SHOT REGEX: "x y" of the first match
        local r
        r=$(awk -F '\t' -v w="^$2" '$1 ~ w { print $2, $3; exit }' "$W/$1.words")
        [[ -n "$r" ]] && echo "$r"
    }
    find_word() { # SHOT REGEX: capture until OCR finds it (5 tries)
        for _ in 1 2 3 4 5; do
            shot "$1"
            at "$1" "$2" && return
            sleep 0.5
        done
        return 1
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h/Data" >"$W/app.log" 2>&1 &
    app=$!
    sleep 2.5
    wait_line "^$h/Data"$'\t' || fail "~/Data lists ($(locations))"

    keys home alt-enter
    find_word properties-general 'disk' >/dev/null || fail "General shows the folder's disk usage"
    # (The selected tab's label reads poorly in OCR inside its highlight.)
    at properties-general '4\.0' >/dev/null || fail "the folder's total (4.0 MB)"
    at properties-general '5$' >/dev/null || fail "5 files"
    pass "Alt+Enter opens Properties on General with the folder's total"

    pos=$(at properties-general 'Permissions') || fail "the Permissions tab"
    ptr move $pos click
    find_word properties-permissions 'Others' >/dev/null || fail "Permissions shows Others"
    at properties-permissions 'Execute' >/dev/null || fail "Permissions shows the checkboxes"
    pass "the Permissions tab shows owner, group and others"

    keys escape ctrl-a alt-enter
    find_word properties-selection '(items|Selected)' >/dev/null || fail "a selection shows N items"
    for _ in 1 2 3 4 5; do
        at properties-selection '6$' >/dev/null && break
        sleep 0.5
        shot properties-selection
    done
    at properties-selection 'Selected' >/dev/null || fail "the Selected row"
    at properties-selection '6$' >/dev/null || fail "the combined total counts 6 files"
    pass "several items show one combined total"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config/xxplorer} "$h/Data/photos/raw"
chmod 700 "$W/runtime"
for n in 1 2 3; do head -c 1000000 /dev/urandom > "$h/Data/photos/p$n.jpg"; done
for n in 1 2; do head -c 500000 /dev/urandom > "$h/Data/photos/raw/r$n.dng"; done
head -c 1000 /dev/urandom > "$h/Data/notes.txt"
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
xml=$(find "$reg" -name wlr-virtual-pointer-unstable-v1.xml -print -quit)
wayland-scanner client-header "$xml" "$W/pointer.h"
wayland-scanner private-code "$xml" "$W/pointer.c"
cc -I "$W" "$root/spikes/dnd/virtual-pointer.c" "$W/pointer.c" -lwayland-client -o "$W/pointer"
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$W/xdg/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$h" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=light XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 120s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS Properties tabs (captures in $out)"

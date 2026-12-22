#!/usr/bin/env bash
# S18 (icon names) on a private headless labwc and private bus, in the icon view:
#   1. With `[view] icon_label_lines = 1` a long name is cut to one line.
#   2. Edited to 3, it wraps to three lines, and the tiles grow to fit.
#   3. Selected, the focused item shows its whole name, over the tiles below.
# (Eight tiles to a row: the long name and seven short ones, then hotel and india.)
#   4. Settings ▸ View has the Icon names row.
# The names are read with tesseract. # Captures OUT_DIR/s18-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/settings-s18-icon-names.sh OUT_DIR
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
        grim "$out/s18-failed.png" || :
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
    "$cargo_target/debug/xxplorer" "$h/work" >"$W/app.log" 2>&1 &
    app=$!
    sleep 3
    wait_for items 10 || fail "the folder is listed ($(items))"
    sleep 1
    conf="$W/xdg/config/xxplorer/config.toml"
    words() { cut -f1 "$W/$1.words" | tr '\n' ' '; }
    has() { grep -qiE "^$2[|.,:;…]*"$'\t' "$W/$1.words"; } # SHOT WORD
    y_of() { at "$1" "$2" | cut -d' ' -f2; }

    # 1. One line: the long name is cut.
    shot s18-one
    grep -qi "^Annua" "$W/s18-one.words" || fail "the long name starts on screen (read: $(words s18-one))"
    has s18-one northern && fail "one line can't hold \"northern\" (read: $(words s18-one))"
    one_y=$(y_of s18-one india)
    [[ -n "$one_y" ]] || fail "the second row's india is read (read: $(words s18-one))"
    pass "S18 one line cuts the long name"

    # 2. Three lines, by hand.
    sed -i 's/^icon_label_lines = .*/icon_label_lines = 3/' "$conf"
    sleep 1.5
    shot s18-three
    has s18-three northern || fail "three lines show \"northern\" (read: $(words s18-three))"
    has s18-three charts && fail "three lines still cut the end (read: $(words s18-three))"
    three_y=$(y_of s18-three india)
    [[ -n "$three_y" ]] && (( three_y >= one_y + 30 )) ||
        fail "the second row moves down by the two extra lines ($one_y → $three_y)"
    pass "S18 three lines wrap the name, and the rows grow ($one_y → $three_y)"

    # 3. Selected, the whole name shows.
    keys a n n
    sleep 1
    [[ "$(locations | head -1 | cut -f3)" == "$h/work/Annual"* ]] || fail "typing selects the long name ($(locations))"
    shot s18-selected
    has s18-selected charts || fail "the selected item shows all of its name (read: $(words s18-selected))"
    pass "S18 the selected item shows its whole name"

    # 4. Settings.
    keys ctrl-shift-comma
    sleep 1
    keys i c o n space n a m e s
    sleep 1
    shot s18-settings
    has s18-settings three || fail "Settings ▸ View ▸ Icon names shows up to three lines (read: $(words s18-settings))"
    pass "S18 Settings ▸ View has the Icon names row"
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
printf '[appearance]\ntheme = "dark"\n\n[view]\nicon_label_lines = 1\n' > "$W/xdg/config/xxplorer/config.toml"
# First, so its whole name lies over the second row when selected.
printf 1 > "$h/work/Annual report for the northern region with appendix and charts final.pdf"
for name in apple banana cherry delta echo foxtrot golf hotel india; do printf 1 > "$h/work/$name"; done
# The folder shows icons, at the design's 64 px.
printf 'list\t\nicons\t%s\n' "$h/work" > "$W/xdg/state/xxplorer/views"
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
echo "PASS S18 icon names (captures in $out)"

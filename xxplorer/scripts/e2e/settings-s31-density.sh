#!/usr/bin/env bash
# S31 (density) on a private headless labwc and private bus, in Light, Dark and Blackbird:
# `[appearance] density` edited from comfortable to compact makes the list's rows, the icon
# tiles and the sidebar's rows tighter at once. Pitches are measured from where tesseract reads
# neighbouring names. Captures OUT_DIR/s31-THEME-{comfortable,compact}{,-icons}.png.
# Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/settings-s31-density.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    h="$W/home"
    keys() { "$W/keyboard" "$@"; sleep 0.4; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.4; }
    pass() { echo "PASS $THEME: $1" >> "$W/report"; }
    fail() {
        echo "FAIL $THEME: $1" >> "$W/report"
        grim "$out/s31-$THEME-failed.png" || :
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
    y_of() { at "$1" "$2" | cut -d' ' -f2; }
    # pitch SHOT A B: how far below A's name B's is.
    pitch() {
        local a b
        a=$(y_of "$1" "$2") b=$(y_of "$1" "$3")
        [[ -n "$a" && -n "$b" ]] || fail "$2 and $3 are read in $1 (read: $(words "$1"))"
        echo $((b - a))
    }
    measure() { # DENSITY: list and sidebar pitches, then the icon grid's second row
        local d=$1
        shot "s31-$THEME-$d"
        list=$(pitch "s31-$THEME-$d" alpha bravo)
        # My Computer to Trash: three sidebar rows.
        side=$(pitch "s31-$THEME-$d" Computer Trash)
        keys ctrl-2
        sleep 1
        shot "s31-$THEME-$d-icons"
        tile=$(y_of "s31-$THEME-$d-icons" india)
        [[ -n "$tile" ]] || fail "india is read in the icon view (read: $(words "s31-$THEME-$d-icons"))"
        keys ctrl-1
        sleep 1
    }
    measure comfortable
    list1=$list side1=$side tile1=$tile
    sed -i 's/^density = .*/density = "compact"/' "$conf"
    sleep 1.5
    measure compact
    list2=$list side2=$side tile2=$tile
    (( list2 <= list1 - 3 )) || fail "compact list rows are shorter ($list1 → $list2 px)"
    (( side2 <= side1 - 9 )) || fail "compact sidebar rows are shorter ($side1 → $side2 px)"
    (( tile2 <= tile1 - 8 )) || fail "the icon grid's second row moves up ($tile1 → $tile2 px)"
    pass "list rows $list1 → $list2 px, three sidebar rows $side1 → $side2 px, second icon row at $tile1 → $tile2 px"

    # Settings has it.
    keys ctrl-shift-comma
    sleep 1
    keys d e n s i t y
    sleep 1
    shot "s31-$THEME-settings"
    grep -qiE "^Compact"$'\t' "$W/s31-$THEME-settings.words" ||
        fail "Settings ▸ Appearance ▸ Density shows Compact (read: $(words "s31-$THEME-settings"))"
    pass "Settings ▸ Appearance has Density"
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
# Ten items: eight icon tiles to a row at 1280, so india starts the second.
for name in alpha bravo charlie delta echo foxtrot golf hotel india juliet; do
    printf 1 > "$h/work/$name"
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
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$h" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
failed=0
for THEME in light dark blackbird; do
    printf '[appearance]\ntheme = "%s"\ndensity = "comfortable"\n' "$THEME" \
        > "$W/xdg/config/xxplorer/config.toml"
    printf 'list\t\nlist\t%s\n' "$h/work" > "$W/xdg/state/xxplorer/views"
    rm -f "$W/result" "$W/report"
    export THEME XXPLORER_THEME=$THEME
    printf -v startup '%q --nested %q' "$0" "$out"
    timeout 180s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
        labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
    cat "$W/report" 2>/dev/null || :
    [[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL $THEME (labwc log: $(tail -3 "$W/labwc.log"))" >&2; failed=1; }
done
((failed == 0)) || exit 1
echo "PASS S31 density (captures in $out)"

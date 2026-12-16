#!/usr/bin/env bash
# Exercise the single Split / Close button in a private headless Wayland session.
# Needs labwc, grim, magick, tesseract, qdbus6, wayland-scanner, cc, and the app and scale binaries.
# Run: scripts/e2e/split-toolbar.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
bin=${XXPLORER_E2E_BIN_DIR:-"${CARGO_TARGET_DIR:-$root/../target}/debug"}
scale_bin=${XXPLORER_E2E_SCALE_BIN:-"$bin/spike-set-scale"}

if [[ "${1:-}" == --nested ]]; then
    out=$2
    app=
    trap 'if [[ -n "$app" ]]; then kill "$app" 2>/dev/null || :; fi' EXIT
    pass() { echo "PASS $*" >>"$out/report"; }
    fail() { echo "FAIL $*" >>"$out/report"; exit 1; }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations 2>/dev/null || :
    }
    expect() {
        local wanted=$1
        for _ in {1..40}; do
            [[ "$(locations)" == "$wanted" ]] && return
            sleep .1
        done
        fail "expected locations $(printf '%q' "$wanted"), got $(locations | tr '\n' ' ')"
    }
    button() {
        local label=$1 name=$2 xy
        for _ in {1..20}; do
            if grim "$out/$name.png"; then
                xy=$(magick "$out/$name.png" -crop 60x30+1064+17 +repage -negate -resize 300% png:- |
                    tesseract stdin stdout --psm 7 tsv 2>/dev/null |
                    awk -F '\t' -v word="$label" 'tolower($12) == tolower(word) { print 1064 + int(($7 + $9 / 2) / 3), 17 + int(($8 + $10 / 2) / 3) }')
                if [[ -n "$xy" && "$xy" != *$'\n'* ]]; then
                    printf '%s\n' "$xy"
                    return
                fi
            fi
            sleep .15
        done
        return 1
    }
    click() {
        local xy x y
        xy=$(button "$1" "$2") || fail "couldn't find exactly one $1 button"
        read -r x y <<<"$xy"
        "$W/pointer" 1280 800 move "$x" "$y" click
    }

    "$scale_bin" 1 1280 800 >/dev/null
    a="$W/home/Alpha"
    b="$W/home/Beta"
    "$bin/xxplorer" "$a" >"$out/app.log" 2>&1 &
    app=$!
    expect "$a"$'\t1'
    click Split unsplit
    expect "$a"$'\t1\n'"$a"$'\t1'
    button Close split >"$out/close-position" || fail "Split should turn into one Close button"
    pass "one click creates exactly two panes and replaces Split with Close"

    "$W/keyboard" ctrl-f3
    "$bin/xxplorer" "$b"
    expect "$b"$'\t1\n'"$a"$'\t1'
    click Close two-folders
    expect "$b"$'\t1'
    button Split closed >"$out/split-position" || fail "Close should turn back into Split"
    read -r split_x split_y <"$out/split-position"
    read -r close_x close_y <"$out/close-position"
    (( split_x - close_x >= -4 && split_x - close_x <= 4 &&
       split_y - close_y >= -3 && split_y - close_y <= 3 )) ||
        fail "Split and Close should stay in the same toolbar slot"
    pass "Close keeps the focused pane and restores Split in the same place"

    "$W/keyboard" f3
    expect "$b"$'\t1\n'"$b"$'\t1'
    click Close opened-by-keyboard
    expect "$b"$'\t1'
    pass "F3 and the toolbar share the same two-pane toggle"
    exit
fi

out=$(mkdir -p "$1" && cd "$1" && pwd)
: >"$out/report"
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
mkdir -p "$W/home/"{Alpha,Beta} "$W/config" "$W/runtime" "$W/xdg/"{cache,state,config,data}
chmod 700 "$W/runtime"
touch "$W/home/Alpha/one.txt" "$W/home/Beta/two.txt"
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
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$root/scripts/e2e/split-toolbar.sh" "$out"
timeout 60s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$out/labwc.log" 2>&1 || :
cat "$out/report"
grep -q '^PASS F3 and the toolbar share the same two-pane toggle$' "$out/report"

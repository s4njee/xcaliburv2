#!/usr/bin/env bash
# M7 command palette on a private headless labwc and private bus:
#   - Ctrl+K opens it; typing "hidden" and Enter runs Show hidden files (the dotfile appears),
#   - Ctrl+K, part of a folder's name and Enter jumps to a folder visited before (frecency),
#   - Escape closes it without doing anything.
# Captures OUT_DIR/m7-palette-*.png. Needs labwc, grim, wayland-scanner, cc, qdbus6 and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/m7-palette.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    h="$W/home"
    keys() { "$W/keyboard" "$@"; sleep 0.4; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/m7-palette-failed.png" || :
        cp "$W"/app.log "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null | head -1 || :
    }
    wait_count() {
        for _ in {1..100}; do
            [[ "$(locations | cut -f1,2)" == "$1"$'\t'"$2" ]] && return
            sleep 0.1
        done
        return 1
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h" >"$W/app.log" 2>&1 &
    app=$!
    sleep 2.5
    wait_count "$h" 3 || fail "home lists 3 visible items ($(locations))"
    sleep 1

    keys ctrl-k
    sleep 0.6
    keys h i d d e n
    sleep 0.3
    grim "$out/m7-palette-hidden.png"
    keys enter
    wait_count "$h" 4 || fail "the palette's Show hidden files shows the dotfile ($(locations))"
    pass "Ctrl+K, \"hidden\", Enter runs Show hidden files"

    # Visit Projects/xxplorer once (so frecency knows it), then go home and jump back.
    keys down
    keys p enter
    wait_count "$h/Projects" 1 || fail "opened Projects ($(locations))"
    keys down
    keys x enter
    wait_count "$h/Projects/xxplorer" 0 || fail "opened xxplorer ($(locations))"
    keys alt-home
    wait_count "$h" 4 || fail "back home ($(locations))"
    keys ctrl-k
    sleep 0.6
    keys x x p l
    sleep 0.3
    grim "$out/m7-palette-folder.png"
    keys enter
    wait_count "$h/Projects/xxplorer" 0 || fail "the palette opens the folder ($(locations))"
    pass "Ctrl+K and a folder's name opens it"

    keys ctrl-k
    sleep 0.6
    keys escape
    sleep 0.4
    keys ctrl-k
    sleep 0.6
    keys escape
    sleep 0.4
    [[ "$(locations | cut -f1)" == "$h/Projects/xxplorer" ]] || fail "Escape changes nothing ($(locations))"
    pass "Escape closes the palette"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h/docs" "$h/Projects/xxplorer" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
printf 'x\n' > "$h/.hidden-note"
printf 'y\n' > "$h/visible.txt"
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
    XXPLORER_THEME=shadcn-dark XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 180s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS M7 palette (captures in $out)"

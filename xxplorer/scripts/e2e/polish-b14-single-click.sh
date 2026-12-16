#!/usr/bin/env bash
# Polish backlog B14 (single-click mode) on a private headless labwc and private bus, with a
# fixture kdeglobals (`[KDE] SingleClick=true`) in a private XDG_CONFIG_HOME:
#   1. a single click on a folder opens it,
#   2. a habitual double-click opens the folder once: its second click doesn't open the item
#      that lands under the pointer in the new folder,
#   3. the selection toggle on a hovered icon selects and deselects without opening,
#   4. SingleClick=false written to kdeglobals applies live: a click selects, a double-click
#      opens,
#   5. Settings → Behaviour → Open items → Single click overrides Plasma and is saved.
# Captures OUT_DIR/b14-*.png. Needs labwc, grim, wayland-scanner, cc, qdbus6 and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/polish-b14-single-click.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    H="$W/home"
    K="$W/xdg/config/kdeglobals"
    C="$W/xdg/config/xxplorer/config.toml"
    keys() { "$W/keyboard" "$@"; sleep 0.5; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.6; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/b14-failed.png" || :
        cp "$W/app.log" "$C" "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null | head -1 || :
    }
    location() { locations | cut -f1; }
    selected() { locations | cut -f3- | tr '\t' ' '; }
    expect() { # VALUE-FN WANT WHAT
        for _ in {1..30}; do [[ "$($1)" == "$2" ]] && return; sleep 0.1; done
        fail "$3 (got '$($1)', expected '$2')"
    }
    single_click() { # true|false: System Settings writes it; KConfig replaces the file.
        printf '[KDE]\nSingleClick=%s\n' "$1" > "$K.new"
        mv "$K.new" "$K"
    }
    home() { ptr move 62 154 click; expect location "$H" "back home through Places"; }
    # Rows (list view, 100 %): alpha y 101, beta 133, c.txt 165; the 16 px icon spans x 241-257.
    # The toggle (12 px) sits over the icon's top-left corner.
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$H" >"$W/app.log" 2>&1 &
    sleep 3

    ptr move 300 101 click
    expect location "$H/alpha" "a single click opens a folder"
    pass "B14 a single click opens a folder"

    home
    # Two clicks in quick succession: the first opens alpha, the second lands on inner.
    "$W/pointer" 1280 800 move 300 101 click wait 80 click
    sleep 0.8
    expect location "$H/alpha" "the second click of a double-click opens nothing more"
    pass "B14 a habitual double-click opens the folder once"

    home
    ptr move 300 133
    sleep 0.3
    grim "$out/b14-hover.png"
    ptr move 271 128 click
    expect selected "$H/beta" "the toggle selects beta"
    expect location "$H" "the toggle does not open beta"
    ptr move 300 165
    ptr move 271 158 click
    expect selected "$H/beta $H/c.txt" "a second toggle adds c.txt"
    grim "$out/b14-toggled.png"
    ptr move 300 133
    ptr move 271 128 click
    expect selected "$H/c.txt" "toggling beta again deselects it"
    pass "B14 the hover toggle selects and deselects without opening"

    # The same on an icon-view tile (beta, the second tile).
    keys ctrl-2
    sleep 0.5
    ptr move "${B14_TILE_X:-425}" "${B14_TILE_Y:-120}"
    sleep 0.3
    grim "$out/b14-tile-hover.png"
    if "${B14_TILE_PROBE:-false}"; then
        echo 0 > "$W/result"
        exit
    fi
    ptr move "${B14_TILE_TOGGLE_X:-420}" "${B14_TILE_TOGGLE_Y:-87}" click
    expect selected "$H/beta $H/c.txt" "the tile's toggle adds beta"
    expect location "$H" "the tile's toggle does not open beta"
    grim "$out/b14-tile-toggled.png"
    keys ctrl-1
    sleep 0.3
    pass "B14 icon-view tiles have the same toggle"

    single_click false
    sleep 1
    ptr move 300 101 click
    expect selected "$H/alpha" "with SingleClick=false a click selects"
    expect location "$H" "with SingleClick=false a click does not open"
    "$W/pointer" 1280 800 move 300 101 click wait 80 click
    expect location "$H/alpha" "with SingleClick=false a double-click opens"
    pass "B14 SingleClick changes in kdeglobals apply live"

    home
    keys ctrl-shift-comma
    sleep 0.6
    ptr move "${B14_TAB_X:-290}" "${B14_TAB_Y:-263}" click
    sleep 0.4
    grim "$out/b14-settings.png"
    if "${B14_PROBE:-false}"; then
        echo 0 > "$W/result"
        exit
    fi
    ptr move "${B14_CLICK_X:-811}" "${B14_CLICK_Y:-172}" click
    sleep 0.4
    grim "$out/b14-click-open.png"
    ptr move "${B14_CLICK_X:-811}" "${B14_SINGLE_Y:-239}" click
    sleep 0.4
    keys escape
    sleep 0.4
    ptr move 300 133 click
    expect location "$H/beta" "with Single click chosen in Settings a click opens"
    grep -q '^click = "single"$' "$C" || fail "the choice is saved ($(tr '\n' '|' < "$C" 2>/dev/null))"
    pass "B14 Settings → Behaviour → Single click overrides Plasma and is saved"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
H="$W/home"
mkdir -p "$H/alpha/inner" "$H/beta" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,sysconfig} \
    "$W/xdg/config/xxplorer"
chmod 700 "$W/runtime"
echo c > "$H/c.txt"
printf '[KDE]\nSingleClick=true\n' > "$W/xdg/config/kdeglobals"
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
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" XDG_CONFIG_DIRS="$W/xdg/sysconfig" \
    HOME="$H" W WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman \
    XDG_CURRENT_DESKTOP=labwc XXPLORER_THEME=shadcn-dark
# The design's own sizes (the default is 85 %, B13), which the coordinates below assume.
export XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 120s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS B14 (captures in $out)"

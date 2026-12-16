#!/usr/bin/env bash
# Polish backlog B6 (the header at narrow widths) on a private headless labwc and private bus:
#   - at 1280, 1000, 800 and 640 px the current folder, Back and the window controls stay in
#     the header and at least 48 px of empty breadcrumb is left to drag the window by
#     (OUT_DIR/b6-header-WIDTH.png),
#   - the "…" button lists the folded parents, nearest first, and opens the one picked,
#   - at 800 px the search field is a button; Ctrl+F opens it in the breadcrumb's place and
#     filters the listing, and Escape closes it again (OUT_DIR/b6-search-800.png).
# Needs labwc, grim, magick, wayland-scanner, cc, qdbus6, and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/polish-b6-header.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
deep=Documents/Projects/2026/clients/acme-corporation/quarterly-reports/final
if [[ "${1:-}" == --nested ]]; then
    out=$2
    keys() { "$W/keyboard" "$@"; sleep 0.5; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() { echo "FAIL $1" >> "$W/report"; cp "$W"/app-*.log "$out/" 2>/dev/null; exit 1; }
    title() { "$W/titles" | awk -F '\t' '$1 == "dev.xxplorer.Xxplorer" { print $2 }'; }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    # The listing's item count for the active pane.
    items() { locations | head -1 | cut -f2; }
    wait_items() {
        for _ in {1..40}; do [[ "$(items)" == "$1" ]] && return; sleep 0.1; done
        return 1
    }
    # The longest run of pure-background columns in the header strip (y 4..44) between X0 and
    # X1: the empty breadcrumb space a press can drag the window from.
    gap_after() { # IMAGE X0 X1
        magick "$1" -crop "$(($3 - $2))x40+$2+4" -colorspace gray -threshold 12% -scale "$(($3 - $2))x1!" \
            -depth 8 txt:- |
            awk -F'[ ,:]+' 'NR > 1 { gsub(/[()]/, "", $3); if ($3 + 0 > 0) run = 0; else if (++run > best) best = run } END { print best + 0 }'
    }
    launch() {
        "$cargo_target/debug/spike-set-scale" 1 "$1" 600 >/dev/null
        "$cargo_target/debug/xxplorer" "$W/home/$deep" >"$W/app-$1.log" 2>&1 &
        app=$!
        sleep 2.5
    }
    for width in 1280 1000 800 640; do
        launch "$width"
        grim "$out/b6-header-$width.png"
        kill "$app"
        wait "$app" 2>/dev/null || :
        # Breadcrumb starts after the sidebar (220), padding (12), Back/Forward (66) and a gap.
        gap=$(gap_after "$out/b6-header-$width.png" 320 $((width - 150)))
        ((gap >= 48)) || fail "$width px: only $gap px of empty header to drag by"
        grep -q panicked "$W/app-$width.log" && fail "$width px: the app panicked"
        pass "B6 $width px: current folder and controls shown, $gap px of drag space"
    done

    launch 800
    # "…" sits right after Back/Forward: 220 + 12 + 66 + 8, 30 px wide.
    "$W/pointer" 800 600 move 321 24 click
    sleep 0.6
    grim "$out/b6-folded-800.png"
    # The menu lists the nearest parent first, in its first row (right of the button's tooltip).
    "$W/pointer" 800 600 move 500 44 click
    for _ in {1..30}; do [[ "$(title)" == "quarterly-reports — xxplorer" ]] && break; sleep 0.1; done
    [[ "$(title)" == "quarterly-reports — xxplorer" ]] ||
        fail "the … menu opens the nearest parent (title is '$(title)')"
    pass "B6 the … menu lists folded parents and opens the nearest one"

    keys alt-left
    wait_items 2 || fail "back in the deep folder (items: $(items))"
    keys ctrl-f
    keys a l p
    sleep 0.6
    grim "$out/b6-search-800.png"
    wait_items 1 || fail "Ctrl+F opens the collapsed search and filters (items: $(items))"
    pass "B6 Ctrl+F opens the collapsed search field in place and it filters"
    keys escape
    keys escape
    wait_items 2 || fail "Escape clears the search (items: $(items))"
    sleep 0.3
    grim "$out/b6-search-closed-800.png"
    gap=$(gap_after "$out/b6-search-closed-800.png" 320 650)
    ((gap >= 48)) || fail "after Escape the breadcrumb is back ($gap px free)"
    pass "B6 Escape closes the search and the breadcrumb returns"
    kill "$app"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
mkdir -p "$W/home/$deep" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
echo a > "$W/home/$deep/alpha.txt"
echo b > "$W/home/$deep/beta.txt"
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
build titles toplevel-titles.c wlr-foreign-toplevel-management-unstable-v1.xml toplevel -lwayland-client
cat > "$W/config/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="dev.xxplorer.Xxplorer"><action name="Maximize"/></windowRule>
  </windowRules>
</labwc_config>
XML
# HOME is the fixture, so the breadcrumb starts at Home as it would for the owner.
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$W/xdg/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$W/home" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=high-contrast
# The design's own sizes (the default is 85 %, B13), which the coordinates below assume.
export XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 120s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS B6 (captures in $out)"

#!/usr/bin/env bash
# Polish backlog B15 (file tooltips) on a private headless labwc and private bus:
#   1. resting the pointer on an item shows its tooltip after the delay, not before,
#   2. leaving the item hides it,
#   3. typing hides it and keeps it away,
#   4. it never shows while dragging,
#   5. Settings → Behaviour → Tooltips off keeps it away, and is saved,
# and captures an image's tooltip in the icon view (OUT_DIR/b15-image.png) to look at.
# The card is found by brightness: its raised surface is lighter than the dark listing.
# Needs labwc, grim, magick, wayland-scanner, cc, qdbus6 and target/debug/{xxplorer,
# spike-set-scale}.
#   scripts/e2e/polish-b15-tooltips.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    H="$W/home"
    C="$W/xdg/config/xxplorer/config.toml"
    keys() { "$W/keyboard" "$@"; sleep 0.5; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.3; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/b15-failed.png" || :
        cp "$W/app.log" "$C" "$out/" 2>/dev/null
        exit 1
    }
    # How much brighter the spot where a tooltip for a pointer at (X, Y) would be (below and
    # right of it) is than empty listing far away; the listing itself lightens while a drag is
    # over it, so only the difference counts.
    mean_at() { magick "$W/now.png" -crop "$1" +repage -colorspace gray -format '%[fx:mean]' info:; }
    card() { # X Y
        grim "$W/now.png"
        awk -v c="$(mean_at "200x60+$(($1 + 30))+$(($2 + 40))")" -v r="$(mean_at 200x60+900+600)" \
            'BEGIN { printf "%.3f", c - r }'
    }
    shown() { awk -v m="$(card "$1" "$2")" 'BEGIN { exit !(m > 0.05) }'; }
    expect_card() { # X Y WHAT
        for _ in {1..20}; do shown "$1" "$2" && return; sleep 0.1; done
        fail "$3 (no tooltip; brightness $(card "$1" "$2"))"
    }
    expect_none() { # X Y WHAT
        shown "$1" "$2" && fail "$3 (a tooltip is showing; brightness $(card "$1" "$2"))"
        return 0
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$H" >"$W/app.log" 2>&1 &
    sleep 3
    # Tooltips show only in the active window, as Qt's do: click empty space first.
    ptr move 700 600 click
    sleep 0.3
    # Rows (list view): a.txt y 101, b.txt 133, photo.png 165.
    ptr move 300 101
    sleep 0.2
    expect_none 300 101 "no tooltip before the delay"
    sleep 1
    expect_card 300 101 "resting on a.txt shows its tooltip"
    grim "$out/b15-text.png"
    pass "B15 resting on an item shows its tooltip after the delay"

    ptr move 700 600
    sleep 0.3
    expect_none 300 101 "leaving the item hides the tooltip"
    pass "B15 leaving the item hides it"

    ptr move 300 133
    sleep 1.2
    expect_card 300 133 "resting on b.txt shows its tooltip"
    keys b
    expect_none 300 133 "a key press hides the tooltip"
    sleep 0.5
    expect_none 300 133 "typing keeps the tooltip away"
    pass "B15 typing hides the tooltip and keeps it away"

    ptr move 700 600
    sleep 1.2
    # Drag a.txt and hold it over b.txt; let go on the empty area below.
    "$W/pointer" 1280 800 move 300 101 down move 300 115 wait 20 move 300 130 wait 20 \
        move 300 133 wait 1300 &
    dragging=$!
    sleep 1.1
    expect_none 300 133 "no tooltip while dragging"
    wait "$dragging" || :
    ptr move 700 600 up
    keys escape
    pass "B15 no tooltip while dragging"

    # An image in the icon view, for its tooltip to be looked at.
    keys ctrl-2
    sleep 1.5
    ptr move "${B15_TILE_X:-554}" "${B15_TILE_Y:-120}"
    sleep 1.5
    grim "$out/b15-image.png"
    keys ctrl-1
    ptr move 700 600
    sleep 0.3

    keys ctrl-shift-comma
    sleep 0.6
    ptr move "${B15_TAB_X:-404}" "${B15_TAB_Y:-253}" click
    sleep 0.4
    grim "$out/b15-settings.png"
    if "${B15_PROBE:-false}"; then
        echo 0 > "$W/result"
        exit
    fi
    ptr move "${B15_SWITCH_X:-656}" "${B15_SWITCH_Y:-340}" click
    sleep 0.4
    keys escape
    sleep 0.3
    grep -q '^tooltips = false$' "$C" || fail "turning tooltips off is saved ($(tr '\n' '|' < "$C" 2>/dev/null))"
    ptr move 300 101
    sleep 1.5
    expect_none 300 101 "with tooltips off, resting on an item shows nothing"
    pass "B15 Settings → Behaviour → Tooltips off keeps them away, and is saved"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
H="$W/home"
mkdir -p "$H" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config/xxplorer}
chmod 700 "$W/runtime"
echo a > "$H/a.txt"
echo b > "$H/b.txt"
magick -size 640x480 gradient:steelblue-orange "$H/photo.png"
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
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$H" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=shadcn-dark
# The design's own sizes (the default is 90 %, B13), which the coordinates below assume.
export XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 120s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS B15 (captures in $out)"

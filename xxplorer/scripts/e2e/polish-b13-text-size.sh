#!/usr/bin/env bash
# Polish backlog B13 (the UI scales with Plasma's font size) on a private headless labwc and
# private bus, with a fixture kdeglobals in a private XDG_CONFIG_HOME:
#   1. at Plasma's default 10 pt the layout is at 85 % (the default): clicking the Trash place and a
#      listing row lands where the 100 % layout puts them,
#   2. a 16.5 pt font written to kdeglobals rescales the open window live to 140 %: the same
#      clicks land at 1.4 times the positions, and a rubber band dragged over the scaled rows
#      selects exactly them (measured and design units agree),
#   3. dragging Settings → Appearance → Scale to its left end lays the UI out at 80 % once the
#      thumb is let go, and saves `scale = 80`,
#   4. switching "Follow Plasma's font size" back on returns to Plasma's 140 %.
# The list and icon views are checked at each scale; the column view is captured.
# Captures OUT_DIR/b13-size-*.png. Needs labwc, grim, wayland-scanner, cc, qdbus6 and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/polish-b13-text-size.sh OUT_DIR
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
        grim "$out/b13-size-failed.png" || :
        cp "$W/app.log" "$out/" 2>/dev/null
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
    font() { # POINTS: System Settings writes the font; KConfig replaces the file.
        printf '[General]\nfont=Noto Sans,%s,-1,5,400,0,0,0,0,0,0,0,0,0,0,1\n' "$1" > "$K.new"
        mv "$K.new" "$K"
    }
    # A design-unit position at scale S, as an integer pixel.
    at() { awk -v v="$1" -v s="$2" 'BEGIN { printf "%d", v * s + 0.5 }'; }
    # The checks for one scale: a place, a row, and a rubber band over two rows.
    check_layout() { # SCALE LABEL
        local s=$1
        ptr move "$(at 77 "$s")" "$(at 196 "$s")" click
        expect location "$H/.local/share/Trash/files" "$2: the Trash place is where the layout puts it"
        ptr move "$(at 58 "$s")" "$(at 164 "$s")" click
        expect location "$H" "$2: back home"
        # Rows: folder (y 101), a.txt (133), b.txt (165) at 100 %; click a.txt's name.
        ptr move "$(at 300 "$s")" "$(at 133 "$s")" click
        expect selected "$H/a.txt" "$2: a click on a.txt's row selects it"
        # A band from the empty space below the rows up into a.txt (rows end at y 181).
        ptr move "$(at 640 "$s")" "$(at 260 "$s")" down move "$(at 620 "$s")" "$(at 200 "$s")" \
            move "$(at 600 "$s")" "$(at 140 "$s")" up
        expect selected "$H/a.txt $H/b.txt" "$2: a rubber band over two rows selects both"
        # Icon view: a band from empty space at the lower right up into the first tile
        # selects all three tiles of the first row (grid hit-testing in design units).
        keys ctrl-2
        sleep 0.5
        ptr move "$(at 850 "$s")" "$(at 400 "$s")" down move "$(at 600 "$s")" "$(at 250 "$s")" \
            move "$(at 260 "$s")" "$(at 130 "$s")" up
        expect selected "$H/folder $H/a.txt $H/b.txt" "$2: a band in the icon view selects the tiles it covers"
        grim "$out/b13-size-icons-${2// /}.png"
        keys ctrl-3
        sleep 0.5
        grim "$out/b13-size-columns-${2// /}.png"
        keys ctrl-1
        sleep 0.3
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$H" >"$W/app.log" 2>&1 &
    sleep 3
    grim "$out/b13-size-10pt.png"
    check_layout 0.85 "10 pt"
    pass "B13 at Plasma's default font the layout is at 85 %"

    # 85 % × 16.5 / 10 = 140 %.
    font 16.5
    sleep 1
    grim "$out/b13-size-14pt.png"
    check_layout 1.4 "16.5 pt"
    pass "B13 a 16.5 pt font rescales the window live to 140 %, clicks and bands included"

    keys ctrl-shift-comma
    sleep 0.6
    grim "$out/b13-size-settings.png"
    if "${B13_PROBE:-false}"; then
        echo 0 > "$W/result"
        exit
    fi
    # The Scale slider at 140 %: track from x 513 (80 %) to 1113 (160 %) at y 693. Drag the
    # thumb to the left end; the UI rescales when it is let go.
    ptr move 964 693 down move 800 693 move 650 693 move 513 693
    sleep 0.4
    grim "$out/b13-size-dragging.png"
    ptr up
    sleep 0.6
    grim "$out/b13-size-slider.png"
    keys escape
    sleep 0.5
    check_layout 0.8 "80 % from the slider"
    grep -q '^scale = 80$' "$C" || fail "the slider's scale is saved ($(tr '\n' '|' < "$C" 2>/dev/null))"
    pass "B13 the Scale slider rescales the UI (80 %) and is saved"

    # At 80 % the dialog's "Follow Plasma's font size" switch is at (632, 558).
    keys ctrl-shift-comma
    sleep 0.6
    ptr move "${B13_FOLLOW_X:-632}" "${B13_FOLLOW_Y:-559}" click
    sleep 0.6
    grim "$out/b13-size-follow.png"
    keys escape
    sleep 0.5
    check_layout 1.4 "following Plasma again"
    grep -q '^scale = "plasma"$' "$C" || fail "following Plasma is saved ($(tr '\n' '|' < "$C" 2>/dev/null))"
    pass "B13 Follow Plasma's font size goes back to Plasma's 140 %"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
H="$W/home"
mkdir -p "$H/folder" "$H/.local/share/Trash/"{files,info} "$W/config" "$W/runtime" \
    "$W/xdg/"{cache,state,sysconfig} "$W/xdg/config/xxplorer"
chmod 700 "$W/runtime" "$H/.local/share/Trash" "$H/.local/share/Trash/"{files,info}
echo a > "$H/a.txt"
echo b > "$H/b.txt"
printf '[General]\nfont=Noto Sans,10,-1,5,400,0,0,0,0,0,0,0,0,0,0,1\n' > "$W/xdg/config/kdeglobals"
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
    XDG_DATA_HOME="$H/.local/share" XDG_CONFIG_HOME="$W/xdg/config" XDG_CONFIG_DIRS="$W/xdg/sysconfig" \
    HOME="$H" W WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman \
    XDG_CURRENT_DESKTOP=labwc XXPLORER_THEME=shadcn-light
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 120s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS B13 text size (captures in $out)"

#!/usr/bin/env bash
# backlog-ui.md UI-10 to UI-12 on a private headless labwc and private bus.
#   UI-10: Ctrl+Shift+T reopens the last closed tab where it was, with its selection.
#   UI-11: right-click on Back or Forward lists the folders that way; picking one jumps there,
#          and the folders passed over stay on the other side.
#   UI-12: a tab dropped on the file view opens its folder beside, in split view; a tab dropped
#          after the last one moves to the end.
# Screens are read back with tesseract. Captures go to OUT_DIR/ui*.png.
# Needs labwc, grim, tesseract, python3, wayland-scanner, cc, qdbus6 and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/ui-10-12-tabs.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    keys() { "$W/keyboard" "$@"; sleep 0.5; }
    pointer() { "$W/pointer" 1280 800 "$@"; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() { echo "FAIL $1" >> "$W/report"; cp "$W"/app*.log "$out/" 2>/dev/null; exit 1; }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    here() { locations | head -1 | cut -f1; }
    panes() { locations | cut -f1 | sort | tr '\n' ' '; }
    selected() { locations | head -1 | cut -f3- | tr '\t' '\n' | sed '/^$/d'; }
    wait_for() { # COMMAND EXPECTED
        for _ in {1..50}; do [[ "$($1)" == "$2" ]] && return; sleep 0.1; done
        return 1
    }
    go() { # a folder of home by name
        keys ctrl-l
        "$W/keyboard" shift-grave slash $(echo "$1" | sed 's/./& /g') enter
        wait_for here "$h/$1" || fail "typed location opens ~/$1 (at $(here))"
    }
    # OCR words on screen, one per line with their centre.
    shot() {
        sleep 0.6
        grim "$out/$1.png"
        tesseract "$out/$1.png" stdout --psm 11 tsv 2>/dev/null |
            awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }' \
                > "$W/$1.words"
    }
    # Nothing printed and a failing status when the word isn't there.
    at() { grep -m1 "^$2"$'\t' "$W/$1.words" | cut -f2,3 | tr '\t' ' ' | grep .; }
    # A word on the row at Y (within 8 px), for tab titles that are also folder names elsewhere.
    at_row() { awk -F '\t' -v w="$2" -v y="$3" '$1 == w && $3 > y - 8 && $3 < y + 8 { print $2, $3; exit }' "$W/$1.words" | grep .; }
    drag() { # FROM_X FROM_Y TO_X TO_Y, in steps so the app sees a drag start
        pointer move "$1" "$2" down wait 120 \
            move $(($1 + 12)) "$2" wait 60 move $(($1 + 30)) $(($2 + 10)) wait 60 \
            move $((($1 + $3) / 2)) $((($2 + $4) / 2)) wait 80 move "$3" "$4" wait 250 up
        sleep 1
    }
    h="$W/home"
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h/north" >>"$W/app.log" 2>&1 &
    app=$!
    wait_for here "$h/north" || fail "the app opens ~/north"
    # The bus answers before the window takes keys.
    sleep 2

    # --- UI-10 -----------------------------------------------------------------------------
    keys ctrl-t
    go south
    keys home
    wait_for selected "$h/south/inner" || fail "inner selected in south ($(selected))"
    keys ctrl-t
    go west
    keys ctrl-shift-tab
    wait_for here "$h/south" || fail "the middle tab is south (at $(here))"
    keys ctrl-w
    wait_for here "$h/west" || fail "closing south shows west (at $(here))"
    keys ctrl-shift-t
    wait_for here "$h/south" || fail "Ctrl+Shift+T reopens south (at $(here))"
    wait_for selected "$h/south/inner" || fail "the reopened tab keeps its selection ($(selected))"
    shot ui10-reopened
    keys ctrl-tab
    wait_for here "$h/west" || fail "west is after the reopened tab (at $(here))"
    keys ctrl-tab
    wait_for here "$h/north" || { shot ui10-wrap; fail "north is first (at $(here))"; }
    keys ctrl-shift-t
    sleep 0.5
    wait_for here "$h/north" || fail "with nothing closed Ctrl+Shift+T does nothing (at $(here))"
    pass "UI-10 Ctrl+Shift+T reopens a closed tab in its place, with its selection"

    # --- UI-11 -----------------------------------------------------------------------------
    go alpha
    go bravo
    go charlie
    go delta
    # Back and Forward sit left in the header: Up 277, Back 311, Forward 344 (design units).
    pointer move 311 32 right-click
    shot ui11-back-menu
    pos=$(at ui11-back-menu bravo) || fail "Back's menu lists bravo"
    read -r x y <<< "$pos"
    [[ -n "$(at ui11-back-menu charlie)" && -n "$(at ui11-back-menu north)" ]] ||
        fail "Back's menu lists charlie and north too"
    pointer move "$x" "$y" click
    wait_for here "$h/bravo" || fail "picking bravo goes two steps back (at $(here))"
    pointer move 344 32 right-click
    shot ui11-forward-menu
    # Charlie, then delta a row (27 px) below; OCR reads "delta" as "deita" at times.
    pos=$(at ui11-forward-menu charlie) || fail "Forward's menu lists charlie first"
    read -r x y <<< "$pos"
    pointer move "$x" $((y + 27)) click
    wait_for here "$h/delta" || fail "picking delta goes two steps forward (at $(here))"
    keys alt-left
    wait_for here "$h/charlie" || fail "Back after the jump goes to charlie (at $(here))"
    pass "UI-11 Back's and Forward's menus jump several folders, keeping the rest of the history"

    # --- UI-12 -----------------------------------------------------------------------------
    # Tabs: charlie (this one), south, west.
    shot ui12-tabs
    pos=$(at ui12-tabs south) || fail "the tab bar shows south"
    read -r sx sy <<< "$pos"
    pos=$(at_row ui12-tabs west "$sy") || fail "the tab bar shows west"
    read -r wx wy <<< "$pos"
    drag "$wx" "$wy" 900 450
    wait_for panes "$h/charlie $h/west " || fail "a tab dropped on the view opens beside it (panes: $(panes))"
    wait_for here "$h/west" || fail "the new pane is in front (at $(here))"
    shot ui12-split
    pass "UI-12 a tab dropped on the file view opens its folder in split view"

    # The split tab is titled after the pane in front: tabs west, south, west.
    pos=$(at_row ui12-split south "$sy") || fail "the tab bar shows south"
    read -r sx sy <<< "$pos"
    drag "$sx" "$sy" 1200 "$sy"
    shot ui12-moved
    pos=$(at_row ui12-moved south "$sy") || fail "south still has a tab"
    read -r sx2 _ <<< "$pos"
    last_west=$(awk -F '\t' -v y="$sy" '$1 == "west" && $3 > y - 8 && $3 < y + 8 { x = $2 } END { print x + 0 }' "$W/ui12-moved.words")
    ((sx2 > last_west)) || fail "a tab dropped after the last one moves to the end (south $sx2, west $last_west)"
    pass "UI-12 a tab dropped after the last one moves to the end"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h"/{north,south/inner,west,alpha,bravo,charlie,delta} "$W/config" "$W/runtime" \
    "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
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
    XXPLORER_THEME=dark
export XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 240s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS UI-10 to UI-12 (captures in $out)"

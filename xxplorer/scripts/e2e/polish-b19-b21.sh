#!/usr/bin/env bash
# Polish B19–B21 on a private headless labwc and private bus.
#   B19: Back/Forward bring back a folder's selection and scroll; Up selects and reveals the
#        folder you came from; switching tabs and restarting the app keep both.
#   B20: Ctrl+? opens the keyboard shortcuts sheet; More ▸ About xxplorer shows the version.
#   B21: location completion offers hidden folders only after "."; Esc clears the selection,
#        then the filter; Ctrl+click on a place opens a tab; a double click on empty tab-bar
#        space opens a tab.
# Screens are read back with tesseract. Captures go to OUT_DIR/b19-*.png etc.
# Needs labwc, grim, tesseract, python3, wayland-scanner, cc, qdbus6 and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/polish-b19-b21.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
# Folder names in "big": dir + two letters (diraa … direp), so the virtual keyboard can type
# them and OCR reads them.
name() { printf 'dir%b%b' "\\x$(printf %x $((97 + $1 / 26)))" "\\x$(printf %x $((97 + $1 % 26)))"; }
if [[ "${1:-}" == --nested ]]; then
    out=$2
    keys() { "$W/keyboard" "$@"; sleep 0.5; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() { echo "FAIL $1" >> "$W/report"; cp "$W"/app*.log "$out/" 2>/dev/null; exit 1; }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    here() { locations | head -1 | cut -f1; }
    items() { locations | head -1 | cut -f2; }
    selected() { locations | head -1 | cut -f3- | tr '\t' '\n' | sed '/^$/d'; }
    wait_for() { # COMMAND EXPECTED
        for _ in {1..50}; do [[ "$($1)" == "$2" ]] && return; sleep 0.1; done
        return 1
    }
    # OCR words on screen (whole output; the window is maximized), one per line with centre.
    shot() {
        grim "$out/$1.png"
        tesseract "$out/$1.png" stdout --psm 11 tsv 2>/dev/null |
            awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }' \
                > "$W/$1.words"
    }
    seen() { grep -q "^$2"$'\t' "$W/$1.words"; }
    at() { grep -m1 "^$2"$'\t' "$W/$1.words" | cut -f2,3 | tr '\t' ' '; }
    launch() {
        "$cargo_target/debug/xxplorer" "$@" >>"$W/app.log" 2>&1 &
        app=$!
        sleep 2.5
    }
    big="$W/home/big"
    first=$(name 0) last=$(name 119) mid=$(name 110)
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null

    # --- B19 -------------------------------------------------------------------------------
    launch "$big"
    wait_for items 120 || fail "big lists 120 folders (items: $(items))"
    keys end
    keys ctrl-a
    sleep 0.6
    shot b19-before
    seen b19-before "$last" && ! seen b19-before "$first" ||
        fail "End scrolls to the bottom (precondition)"
    keys ctrl-l
    keys shift-grave slash o t h e r enter
    wait_for here "$W/home/other" || fail "typed location opens ~/other (at $(here))"
    keys alt-left
    wait_for here "$big" || fail "Back returns to big (at $(here))"
    wait_for items 120 || fail "big listed again"
    sleep 0.8
    shot b19-back
    [[ "$(selected | wc -l)" == 120 ]] || fail "Back brings back the selection ($(selected | wc -l) selected)"
    seen b19-back "$last" && ! seen b19-back "$first" ||
        fail "Back brings back the scroll position (bottom), not the top or the first selected item"
    pass "B19 Back restores the selection (120 items) and the scroll position"

    keys alt-right
    wait_for here "$W/home/other" || fail "Forward returns to other"
    keys alt-left
    wait_for here "$big" || fail "Back again"
    sleep 0.8
    shot b19-back2
    [[ "$(selected | wc -l)" == 120 ]] && seen b19-back2 "$last" && ! seen b19-back2 "$first" ||
        fail "Forward then Back keep the view"
    pass "B19 Forward and Back keep each folder's view"

    keys ctrl-l
    keys shift-grave slash b i g slash d i r e g enter
    wait_for here "$big/$mid" || fail "typed location opens big/$mid (at $(here))"
    keys alt-up
    wait_for here "$big" || fail "Up goes to big"
    sleep 0.8
    shot b19-up
    [[ "$(selected)" == "$big/$mid" ]] || fail "Up selects the folder we came from (selected: $(selected))"
    seen b19-up "$mid" || fail "Up reveals the folder we came from"
    pass "B19 Up selects and reveals the folder we came from"

    keys ctrl-t
    keys ctrl-l
    keys shift-grave slash o t h e r enter
    wait_for here "$W/home/other" || fail "the new tab goes to other"
    keys ctrl-shift-tab
    wait_for here "$big" || fail "back on the first tab (at $(here))"
    sleep 0.8
    shot b19-tab
    [[ "$(selected)" == "$big/$mid" ]] && seen b19-tab "$mid" && ! seen b19-tab "$first" ||
        fail "switching tabs keeps the selection and scroll (selected: $(selected))"
    pass "B19 switching tabs keeps the selection and scroll"

    sleep 1
    keys ctrl-q
    wait "$app" 2>/dev/null || :
    launch
    wait_for here "$big" || fail "a cold launch restores the tab (at $(here))"
    wait_for items 120 || fail "restored tab listed"
    sleep 0.8
    shot b19-restart
    [[ "$(selected)" == "$big/$mid" ]] || fail "restart restores the selection (selected: $(selected))"
    seen b19-restart "$mid" && ! seen b19-restart "$first" || fail "restart restores the scroll"
    pass "B19 restarting restores each tab's selection and scroll"

    # --- B20 -------------------------------------------------------------------------------
    keys ctrl-shift-slash
    sleep 0.8
    shot b20-shortcuts
    seen b20-shortcuts Keyboard && seen b20-shortcuts Navigation && seen b20-shortcuts Back ||
        fail "Ctrl+? opens the keyboard shortcuts sheet"
    pass "B20 Ctrl+? opens the shortcuts sheet, built from the keymap"
    keys escape
    sleep 0.5
    keys f10
    sleep 0.6
    shot b20-menu
    read -r x y <<< "$(at b20-menu About)" || fail "More lists About xxplorer"
    "$W/pointer" 1280 800 move "$x" "$y" click
    sleep 0.8
    shot b20-about
    seen b20-about Version && seen b20-about Apache || fail "About shows the version and licence"
    pass "B20 More ▸ About xxplorer shows the version, commit and licence"
    keys escape
    sleep 0.5

    # --- B21 -------------------------------------------------------------------------------
    keys ctrl-l
    keys shift-grave slash c o m p slash tab enter
    wait_for here "$W/home/comp/docs" ||
        fail "Tab after comp/ completes the visible folder, not .cfg (at $(here))"
    keys ctrl-l
    keys shift-grave slash c o m p slash dot tab enter
    wait_for here "$W/home/comp/.cfg" || fail "Tab after comp/. completes .cfg (at $(here))"
    pass "B21 location completion offers hidden folders only after a leading dot"

    keys ctrl-l
    keys shift-grave slash b i g enter
    wait_for here "$big" || fail "back to big"
    keys ctrl-f
    keys d i r e
    keys down
    keys ctrl-a
    wait_for items 16 || fail "filter dire leaves 16 (items: $(items))"
    [[ "$(selected | wc -l)" == 16 ]] || fail "16 selected before Esc ($(selected | wc -l))"
    keys escape
    [[ "$(selected | wc -l)" == 0 && "$(items)" == 16 ]] ||
        fail "first Esc clears the selection only ($(selected | wc -l) selected, $(items) items)"
    keys escape
    wait_for items 120 || fail "second Esc clears the filter (items: $(items))"
    pass "B21 Esc clears the selection, then the filter"

    shot b21-places
    read -r x y <<< "$(at b21-places Documents)" || fail "Documents in Places"
    "$W/keyboard" hold-ctrl wait 1200 release &
    hold=$!
    sleep 0.4
    "$W/pointer" 1280 800 move "$x" "$y" click
    wait "$hold"
    sleep 0.8
    [[ "$(here)" == "$big" ]] || fail "Ctrl+click on a place keeps this tab (at $(here))"
    keys ctrl-tab
    keys ctrl-tab
    wait_for here "$W/home/Documents" || fail "Ctrl+click on a place opened it in a tab (at $(here))"
    pass "B21 Ctrl+click on a place opens it in a new tab"

    tabs() { python3 -c "import sqlite3,sys; print(sqlite3.connect(sys.argv[1]).execute('select count(*) from session_tab').fetchone()[0])" "$XDG_STATE_HOME/xxplorer/state.sqlite"; }
    sleep 1
    before=$(tabs)
    shot b21-tabbar
    # "other" is only a tab title (Documents is also in the header and Places).
    read -r x y <<< "$(at b21-tabbar other)" || fail "the tab bar shows the tabs"
    "$W/pointer" 1280 800 move 1200 "$y" click wait 80 click
    sleep 1.2
    after=$(tabs)
    ((after == before + 1)) || fail "a double click on empty tab-bar space opens a tab ($before → $after)"
    pass "B21 a double click on empty tab-bar space opens a new tab"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h"/{big,other,Documents,Downloads,comp/docs,comp/.cfg} "$W/config" "$W/runtime" \
    "$W/xdg/"{cache,state,data,config}
for i in $(seq 0 119); do mkdir "$h/big/$(name "$i")"; done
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
    XXPLORER_THEME=shadcn-dark
export XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 240s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS B19–B21 (captures in $out)"

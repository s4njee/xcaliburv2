#!/usr/bin/env bash
# backlog-ui.md UI-13 and UI-14 on a private headless labwc and private bus.
#   UI-14: a tab's menu copies its path, closes the other tabs, and closes those to its right.
#   UI-13: a pinned tab moves first, is narrow, survives Close other tabs, and is still pinned
#          after the app restarts.
# Screens are read back with tesseract. Captures go to OUT_DIR/ui*.png.
# Needs labwc, grim, tesseract, python3, wayland-scanner, cc, qdbus6 and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/ui-13-14-tab-menu.sh OUT_DIR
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
    # A word in the tab bar, under the header (y 45-100), right of the sidebar.
    tab_at() { awk -F '\t' -v w="$2" '$1 == w && $3 > 45 && $3 < 100 && $2 > 250 { print $2, $3; exit }' "$W/$1.words" | grep .; }
    # The tab bar's folder names, left to right.
    tab_order() {
        awk -F '\t' '$3 > 45 && $3 < 100 && $2 > 250 && $1 ~ /^(north|south|east|west)$/ { print $2, $1 }' \
            "$W/$1.words" | sort -n | cut -d' ' -f2 | tr '\n' ' '
    }
    menu_pick() { # SHOT WORD: click a menu row by a word in it
        local pos x y
        # By how a word starts: OCR runs the highlighted row's words together ("Pintab").
        pos=$(awk -F '\t' -v w="$2" 'index($1, w) == 1 && $2 > 250 { print $2, $3; exit }' \
            "$W/$1.words" | grep .) || fail "the tab menu has $2"
        read -r x y <<< "$pos"
        pointer move "$x" "$y" click
        sleep 0.6
    }
    tab_menu() { # SHOT TAB: right-click a tab, capture its menu as SHOT-menu
        local pos x y
        pos=$(tab_at "$1" "$2") || fail "the tab bar shows $2"
        read -r x y <<< "$pos"
        pointer move "$x" "$y" right-click
        sleep 0.4
        shot "$1-menu"
    }
    h="$W/home"
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h/north" >>"$W/app.log" 2>&1 &
    app=$!
    wait_for here "$h/north" || fail "the app opens ~/north"
    sleep 2
    keys ctrl-t
    go south
    keys ctrl-t
    go east
    keys ctrl-t
    go west

    # --- UI-13: pin east -------------------------------------------------------------------
    shot ui13-tabs
    [[ "$(tab_order ui13-tabs)" == "north south east west " ]] ||
        fail "four tabs in order (read: $(tab_order ui13-tabs))"
    tab_menu ui13-tabs east
    menu_pick ui13-tabs-menu Pin
    shot ui13-pinned
    [[ "$(tab_order ui13-pinned)" == "east north south west " ]] ||
        fail "the pinned tab moves first (read: $(tab_order ui13-pinned))"
    read -r ex _ <<< "$(tab_at ui13-pinned east)"
    read -r nx _ <<< "$(tab_at ui13-pinned north)"
    read -r sx _ <<< "$(tab_at ui13-pinned south)"
    # Tabs are 176 wide with a gap of 2; a pinned one is 92.
    (( nx - ex < 150 && sx - nx > 160 )) ||
        fail "the pinned tab is narrow (east $ex, north $nx, south $sx)"
    pass "UI-13 a pinned tab moves first and is narrow"

    # --- UI-14: copy path ------------------------------------------------------------------
    tab_menu ui13-pinned south
    menu_pick ui13-pinned-menu Copy
    keys ctrl-l
    keys ctrl-a ctrl-v
    shot ui14-pasted
    keys enter
    wait_for here "$h/south" || fail "Copy path copied south's path (pasted, it went to $(here))"
    pass "UI-14 Copy path copies the tab's folder"

    # --- UI-14 and UI-13: close other tabs -------------------------------------------------
    shot ui14-before
    tab_menu ui14-before north
    menu_pick ui14-before-menu other
    shot ui14-others
    [[ "$(tab_order ui14-others)" == "east north " ]] ||
        fail "Close other tabs keeps the pinned tab (read: $(tab_order ui14-others))"
    wait_for here "$h/north" || fail "the tab the menu was for is in front (at $(here))"
    pass "UI-14 Close other tabs closes the rest; UI-13 the pinned tab stays"

    # --- UI-14: close tabs to the right ----------------------------------------------------
    keys ctrl-t
    go west
    keys ctrl-t
    go south
    shot ui14-three
    [[ "$(tab_order ui14-three)" == "east north west south " ]] ||
        fail "tabs east north west south (read: $(tab_order ui14-three))"
    tab_menu ui14-three north
    menu_pick ui14-three-menu right
    shot ui14-right
    [[ "$(tab_order ui14-right)" == "east north " ]] ||
        fail "Close tabs to the right closes west and south (read: $(tab_order ui14-right))"
    keys ctrl-shift-t
    shot ui14-reopened
    [[ "$(tab_order ui14-reopened)" == "east north west " ]] ||
        fail "Ctrl+Shift+T brings back the nearest first (read: $(tab_order ui14-reopened))"
    pass "UI-14 Close tabs to the right, and they reopen in place"

    # --- UI-13: still pinned after a restart -----------------------------------------------
    keys ctrl-q
    for _ in {1..50}; do kill -0 "$app" 2>/dev/null || break; sleep 0.1; done
    kill -0 "$app" 2>/dev/null && fail "Ctrl+Q quits"
    "$cargo_target/debug/xxplorer" >>"$W/app.log" 2>&1 &
    app=$!
    for _ in {1..50}; do [[ -n "$(here)" ]] && break; sleep 0.1; done
    sleep 2
    shot ui13-restarted
    [[ "$(tab_order ui13-restarted)" == "east north west " ]] ||
        fail "the session comes back with east first (read: $(tab_order ui13-restarted))"
    read -r ex _ <<< "$(tab_at ui13-restarted east)"
    read -r nx _ <<< "$(tab_at ui13-restarted north)"
    (( nx - ex < 150 )) || fail "east is still pinned after a restart (east $ex, north $nx)"
    pass "UI-13 a pinned tab stays pinned after a restart"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h"/{north,south,east,west} "$W/config" "$W/runtime" \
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
echo "PASS UI-13 and UI-14 (captures in $out)"

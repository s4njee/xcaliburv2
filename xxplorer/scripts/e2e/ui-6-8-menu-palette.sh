#!/usr/bin/env bash
# backlog-ui.md UI-6 and UI-8 on a private headless labwc and private bus.
#   UI-6: a folder's menu keeps Analyze disk usage and Add to Gallery under Tools, and has no
#         Connect via SFTP; the empty space's menu has it under Tools.
#   UI-8: the command palette shows each command's section; "Settings: Archives" opens
#         Settings on that page, which then comes first, marked Recent, also after a restart.
# Screens are read back with tesseract. Captures go to OUT_DIR/ui*.png.
# Needs labwc, grim, tesseract, python3, wayland-scanner, cc, qdbus6 and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/ui-6-8-menu-palette.sh OUT_DIR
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
    has() { grep -q "^$2"$'\t' "$W/$1.words"; }
    click_word() { # SHOT WORD
        local pos x y
        pos=$(at "$1" "$2") || fail "$1 shows $2"
        read -r x y <<< "$pos"
        pointer move "$x" "$y" click
        sleep 0.6
    }
    # The menu's words only, right of the click (the list's columns would match too).
    menu_words() { awk -F '\t' -v x="$2" '$2 > x - 20 { print $1 }' "$W/$1.words" | tr '\n' ' '; }
    h="$W/home"
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h" >>"$W/app.log" 2>&1 &
    app=$!
    wait_for here "$h" || fail "the app opens home"
    sleep 2

    # --- UI-6: a folder's menu -------------------------------------------------------------
    shot ui6-list
    pos=$(at ui6-list proj) || fail "home lists proj"
    read -r px py <<< "$pos"
    pointer move "$px" "$py" right-click
    sleep 0.5
    shot ui6-folder-menu
    words=$(menu_words ui6-folder-menu "$px")
    [[ "$words" == *Tools* ]] || fail "a folder's menu has Tools (read: $words)"
    [[ "$words" != *Analyze* && "$words" != *SFTP* && "$words" != *Gallery* ]] ||
        fail "Analyze, SFTP and Add to Gallery are not at the top level (read: $words)"
    click_word ui6-folder-menu Tools
    shot ui6-tools
    has ui6-tools Analyze && has ui6-tools Gallery ||
        fail "Tools holds Analyze disk usage and Add to Gallery"
    grep -q "SFTP" "$W/ui6-tools.words" && fail "a folder's Tools has no Connect via SFTP"
    keys escape
    keys escape
    pass "UI-6 a folder's menu keeps the seldom-used items under Tools, without SFTP"

    # --- UI-6: the empty space's menu ------------------------------------------------------
    pointer move 700 500 right-click
    sleep 0.5
    shot ui6-space-menu
    click_word ui6-space-menu Tools
    shot ui6-space-tools
    has ui6-space-tools Analyze && grep -q "SFTP" "$W/ui6-space-tools.words" ||
        fail "the empty space's Tools holds Analyze disk usage and Connect via SFTP"
    keys escape
    keys escape
    pass "UI-6 the empty space's menu has Connect via SFTP under Tools"

    # --- UI-8 ------------------------------------------------------------------------------
    keys ctrl-k
    sleep 0.5
    shot ui8-palette
    has ui8-palette Navigation || fail "palette rows show their section"
    "$W/keyboard" a r c h i v
    sleep 0.5
    shot ui8-archiv
    # "Test archive" (a Files command) matches too and comes first; Settings: Archives is next.
    has ui8-archiv Settings: || fail "typing archiv finds Settings: Archives"
    keys down enter
    sleep 1
    shot ui8-settings
    { has ui8-settings Damaged || has ui8-settings Console || has ui8-settings Zip; } ||
        fail "Settings: Archives opens Settings on Archives (Damaged, Console, Zip names)"
    keys escape
    sleep 0.5
    grep -qx "settings:archives" "$W/xdg/state/xxplorer/palette-recent" ||
        fail "the palette remembers Settings: Archives"
    keys ctrl-k
    sleep 0.5
    shot ui8-recent
    # The first row is Settings: Archives, marked "Recent · Settings", above every Navigation row.
    first=$(awk -F '\t' '$1 ~ /^Recent/ { print $3; exit }' "$W/ui8-recent.words")
    navigation=$(awk -F '\t' '$1 == "Navigation" { print $3; exit }' "$W/ui8-recent.words")
    [[ -n "$first" && -n "$navigation" ]] && ((first < navigation)) ||
        fail "the command used last comes first, marked Recent (Recent y ${first:-none}, first Navigation y ${navigation:-none})"
    keys escape
    pass "UI-8 the palette shows sections, opens Settings pages, and puts the last used first"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h"/proj "$W/config" "$W/runtime" \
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
echo "PASS UI-6 and UI-8 (captures in $out)"

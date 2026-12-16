#!/usr/bin/env bash
# My Computer, the start page (2026-12-03; design/MyComputer.dc.html), on a private headless
# labwc and private bus:
#   1. "My Computer" in the sidebar shows the page (`Locations`: `computer:`), with its pinned
#      folders, drives and pinned files,
#   2. Ctrl+A then Delete on the page trashes nothing (the `~` listing underneath is inert),
#   3. a pinned folder's tile opens the folder,
#   4. the heading menu hides Drives (kept in pinned.toml), which brings Recent files into view
#      (the host's own mounts fill a headless run's Drives),
#   5. a recent file's "Open file location" shows it selected in its folder,
#   6. the heading menu shows Drives again,
#   7. a file's item menu pins it to My Computer.
# Captures OUT_DIR/mc-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6 and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/my-computer.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    h="$W/home"
    pinned="$W/xdg/data/xxplorer/pinned.toml"
    keys() { "$W/keyboard" "$@"; sleep 0.5; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.4; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/mc-failed.png" || :
        cp "$W"/app.log "$out/" 2>/dev/null
        cp "$pinned" "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null | head -1 || :
    }
    wait_line() {
        for _ in {1..100}; do
            locations | grep -qE "$1" && return
            sleep 0.1
        done
        return 1
    }
    shot() {
        grim "$out/$1.png"
        # Twice the size: 13 px text is small for OCR.
        magick "$out/$1.png" -resize 200% "$W/$1-big.png"
        magick "$W/$1-big.png" -negate "$W/$1-neg.png"
        for img in "$out/$1.png" "$W/$1-big.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' -v s="$([[ "$img" == "$out"* ]] && echo 1 || echo 2)" 'NR > 1 && $12 != "" { print $12 "\t" int(($7 + $9 / 2) / s) "\t" int(($8 + $10 / 2) / s) }'
        done > "$W/$1.words"
    }
    at() { # SHOT REGEX [MIN_X]: the first OCR word matching REGEX right of MIN_X
        local r
        r=$(awk -F '\t' -v w="^$2" -v x="${3:-0}" '$1 ~ w && $2 >= x { print $2, $3; exit }' "$W/$1.words")
        [[ -n "$r" ]] && echo "$r"
    }
    seen() { at "$1" "$2" "${3:-0}" >/dev/null; }
    # SHOT WORD...: capture until OCR finds every word right of the sidebar (3 tries; OCR
    # sometimes misses a word that's plainly there).
    look() {
        local name=$1 word missing
        shift
        for _ in 1 2 3; do
            shot "$name"
            missing=""
            for word in "$@"; do
                seen "$name" "$word" 230 || missing="$missing $word"
            done
            [[ -z "$missing" ]] && return
            sleep 0.5
        done
        echo "$missing"
        return 1
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h" >"$W/app.log" 2>&1 &
    app=$!
    sleep 2.5
    wait_line "^$h"$'\t'"4$" || fail "home lists its 4 items ($(locations))"
    shot mc-home
    pos=$(at mc-home Computer 0) || fail "the sidebar has My Computer"
    ptr move $pos click
    wait_line '^computer:'$'\t''[0-9]+$' || fail "My Computer shows (Locations: $(locations))"
    sleep 0.5
    missing=$(look mc-page Pinned Drives budget.ods '.*Projects') || fail "the page shows:$missing"
    pass "My Computer shows pinned folders, drives and a pinned file"

    keys ctrl-a delete
    sleep 1
    [[ -e "$h/notes.txt" && -d "$h/Projects" ]] || fail "Ctrl+A, Delete on the page trashed files"
    wait_line '^computer:' || fail "still on My Computer"
    pass "Ctrl+A then Delete on the page trashes nothing"

    pos=$(at mc-page '.*Projects' 230) || fail "the Projects tile"
    ptr move $pos click
    wait_line "^$h/Projects"$'\t' || fail "the tile opens Projects ($(locations))"
    pass "a pinned folder's tile opens it"

    # This machine's own drives fill the page: hide them (the heading menu), which also
    # brings Recent files into view.
    computer() {
        ptr move $(at mc-home Computer 0) click
        wait_line '^computer:'$'\t''[0-9]+$' || fail "back on My Computer ($(locations))"
        sleep 0.5
    }
    computer
    look mc-page2 Drives >/dev/null || fail "the Drives heading"
    read -r dx dy < <(at mc-page2 Drives 230) || fail "the Drives heading"
    ptr move "$dx" "$dy" right-click
    sleep 0.6
    shot mc-menu
    my=$(awk -F '\t' -v y="$dy" '$1 ~ /^Drives/ && $2 >= 230 && ($3 > y + 12 || $3 < y - 12) { print $2, $3; exit }' "$W/mc-menu.words")
    [[ -n "$my" ]] || fail "the heading menu lists Drives"
    ptr move $my click
    sleep 0.6
    grep -q 'hidden_sections = \["drives"\]' "$pinned" || fail "hiding Drives is kept in pinned.toml ($(tr '\n' '|' < "$pinned"))"
    missing=$(look mc-hidden report.pdf Recent) || fail "Recent files lists:$missing"
    seen mc-hidden Drives 230 && fail "the Drives section is gone"
    pass "the heading menu hides a section, kept in pinned.toml; Recent files shows"

    pos=$(at mc-hidden 'report' 230) || fail "the recent report.pdf row"
    ptr move $pos
    sleep 0.5
    shot mc-hover
    pos=$(at mc-hover 'location' 230) || fail "Open file location shows on hover"
    ptr move $pos click
    wait_line "^$h/Documents"$'\t'"[0-9]+"$'\t'"$h/Documents/report.pdf$" ||
        fail "Open file location selects report.pdf in Documents ($(locations))"
    pass "a recent file's Open file location shows it selected in its folder"

    computer
    look mc-page3 Recent >/dev/null || fail "the Recent heading"
    read -r rx ry < <(at mc-page3 Recent 230) || fail "the Recent heading"
    ptr move "$rx" "$ry" right-click
    sleep 0.6
    shot mc-menu2
    my=$(at mc-menu2 Drives 230) || fail "the menu still offers Drives"
    ptr move $my click
    sleep 0.6
    grep -q 'hidden_sections = \[\]' "$pinned" || fail "showing Drives again is kept"
    missing=$(look mc-shown Drives Documents) || fail "Drives is back:$missing"
    pass "the heading menu shows the section again"

    pos=$(at mc-shown Documents 230) || fail "the Documents tile"
    ptr move $pos click
    wait_line "^$h/Documents"$'\t' || fail "Documents opens"
    sleep 0.5
    shot mc-docs
    pos=$(at mc-docs 'notes' 230) || fail "notes.md in Documents"
    ptr move $pos right-click
    sleep 0.6
    shot mc-item-menu
    pos=$(at mc-item-menu 'Pin' 230) || fail "the item menu offers Pin to My Computer"
    ptr move $pos click
    sleep 0.5
    grep -q "$h/Documents/notes.md" "$pinned" || fail "notes.md is pinned ($(tr '\n' '|' < "$pinned"))"
    pass "a file's item menu pins it to My Computer"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h/Documents" "$h/Projects" "$W/config" "$W/runtime" \
    "$W/xdg/"{cache,state,config,data/xxplorer}
chmod 700 "$W/runtime"
printf 'x\n' > "$h/notes.txt"
printf 'y\n' > "$h/budget.ods"
printf '%%PDF-1.4\n' > "$h/Documents/report.pdf"
printf '# notes\n' > "$h/Documents/notes.md"
printf 'files = ["%s"]\n' "$h/budget.ods" > "$W/xdg/data/xxplorer/pinned.toml"
bookmark() { # HREF TITLE ICON
    printf ' <bookmark href="%s">\n  <title>%s</title>\n  <info>\n   <metadata owner="http://freedesktop.org">\n    <bookmark:icon name="%s"/>\n   </metadata>\n   <metadata owner="http://www.kde.org">\n    <ID>%s</ID>\n    <isSystemItem>true</isSystemItem>\n   </metadata>\n  </info>\n </bookmark>\n' \
        "$1" "$2" "$3" "$RANDOM"
}
{
    printf '<?xml version="1.0" encoding="UTF-8"?>\n<!DOCTYPE xbel>\n<xbel xmlns:bookmark="http://www.freedesktop.org/standards/desktop-bookmarks">\n'
    bookmark "file://$h" Home user-home
    bookmark "file://$h/Documents" Documents folder-documents
    bookmark "file://$h/Projects" Projects folder
    bookmark "trash:/" Trash user-trash
    printf '</xbel>\n'
} > "$W/xdg/data/user-places.xbel"
now=$(date -u +%s)
iso() { date -u -d "@$1" +%Y-%m-%dT%H:%M:%SZ; }
cat > "$W/xdg/data/recently-used.xbel" <<XBEL
<?xml version="1.0" encoding="UTF-8"?>
<xbel version="1.0" xmlns:bookmark="http://www.freedesktop.org/standards/desktop-bookmarks" xmlns:mime="http://www.freedesktop.org/standards/shared-mime-info">
  <bookmark href="file://$h/Documents/report.pdf" added="$(iso $((now - 3600)))" modified="$(iso $((now - 3600)))" visited="$(iso $((now - 3600)))"/>
  <bookmark href="file://$h/notes.txt" added="$(iso $((now - 86400)))" modified="$(iso $((now - 86400)))" visited="$(iso $((now - 86400)))"/>
</xbel>
XBEL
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
    XXPLORER_THEME=light XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 180s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS My Computer (captures in $out)"

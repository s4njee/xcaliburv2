#!/usr/bin/env bash
# Polish backlog B4 (rename in place) on a private headless labwc, virtual keyboard and pointer
# only. Every check reads the fixture folder afterwards, so a pass means the file really moved.
# Captures OUT_DIR/b4-{list,icons,columns}.png for review.
# Needs labwc, grim, wayland-scanner, cc, and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/polish-b4-rename.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    F="$W/files"
    keys() { "$W/keyboard" "$@"; sleep 0.5; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.5; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() { echo "FAIL $1" >> "$W/report"; exit 1; }
    exists() { for _ in {1..30}; do [[ -e "$F/$1" ]] && return; sleep 0.1; done; return 1; }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" --select "$F/report.pdf" >"$W/app.log" 2>&1 &
    sleep 3

    # F2 preselects "report", so typing replaces the stem and keeps ".pdf".
    keys f2
    grim "$out/b4-list.png"
    keys s u m m a r y enter
    exists summary.pdf && [[ ! -e "$F/report.pdf" ]] || fail "F2, type, Enter renames report.pdf"
    pass "F2 selects the stem; typing and Enter give summary.pdf"

    # The renamed item is selected again, so F2 continues on it. Escape changes nothing.
    keys f2 x escape
    [[ -e "$F/summary.pdf" && ! -e "$F/x.pdf" ]] || fail "Escape cancels"
    pass "Escape cancels without renaming"

    # Backspace, Delete and End edit the text instead of going back, trashing or selecting.
    keys f2 end backspace backspace backspace t x t enter
    exists summary.txt || fail "End, Backspace and typing edit the extension"
    [[ "$(cat "$F/summary.txt")" == pdf ]] || fail "the renamed file kept its content"
    pass "End and Backspace edit the name (summary.txt), and the listing stays put"

    # A name with a slash is refused and the editor stays; Escape then gives up.
    keys f2 a slash b enter
    [[ -e "$F/summary.txt" ]] || fail "a slash must not rename"
    keys escape
    pass "A name containing / is refused"

    # Shift+Tab commits and moves the editor to the previous item (notes.md), stem selected.
    keys f2 o n e shift-tab t w o enter
    exists one.txt || fail "Shift+Tab commits the edit"
    exists two.md || fail "the editor moved to notes.md"
    pass "Shift+Tab commits (one.txt) and edits the previous item (two.md)"

    # Clicking elsewhere commits.
    keys f2 c l i c k e d
    ptr move 700 600 click
    exists clicked.md || fail "clicking away commits"
    pass "Clicking elsewhere commits (clicked.md)"

    # "Rename…" from the context menu edits in place and survives the menu closing.
    # The click that committed also cleared the selection; pick the item again.
    ptr move 300 164 click
    keys shift-f10
    grim "$out/b4-menu.png"
    # Rename… is the 11th row: the seldom-used items went under Tools (UI-6), and Pin to My
    # Computer came in above it.
    ptr move 430 438 wait 200 click
    keys m e n u enter
    exists menu.md || fail "Rename… from the item menu"
    pass "Rename… in the context menu edits in place (menu.md)"

    # Icon and column views use the same editor.
    keys ctrl-2
    sleep 0.8
    keys f2
    grim "$out/b4-icons.png"
    keys i c o n enter
    exists icon.md || fail "rename in the icon view"
    pass "Icon view renames in place (icon.md)"
    keys ctrl-3
    sleep 0.8
    keys f2
    grim "$out/b4-columns.png"
    keys c o l enter
    exists col.md || fail "rename in the column view"
    pass "Column view renames in place (col.md)"

    # Undo reverses the last rename, as it did with the dialog.
    keys ctrl-z
    exists icon.md || fail "Ctrl+Z undoes the last rename"
    pass "Ctrl+Z undoes the last rename (col.md back to icon.md)"

    # Only the expected names exist: nothing else was renamed, trashed or created.
    got=$(cd "$F" && ls -A | sort | tr '\n' ' ')
    [[ "$got" == "a.txt folder icon.md one.txt " ]] || fail "unexpected folder contents: $got"
    grim "$out/b4-end.png"
    pass "The folder holds exactly the expected items"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
mkdir -p "$W/files/folder" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
echo hi > "$W/files/a.txt"
printf pdf > "$W/files/report.pdf"
echo notes > "$W/files/notes.md"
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
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$W/xdg/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=dark XXPLORER_MULTI_INSTANCE=1
# The design's own sizes (the default is 85 %, B13), which the coordinates below assume.
export XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1
printf -v startup '%q --nested %q' "$0" "$out"
timeout 60s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS B4 (captures in $out)"

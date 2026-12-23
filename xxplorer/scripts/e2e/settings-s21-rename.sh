#!/usr/bin/env bash
# backlog.md S21 (how rename starts) on a private headless labwc and private bus, keyboard only.
# `[behaviour] rename` and `rename_select` are edited by hand in config.toml (they apply live):
#   1. rename_select = "all": F2 selects the whole name, so typing replaces the extension too,
#      in the list, icon and column views.
#   2. rename = "dialog": F2 opens the Rename dialog instead, with the stem selected again, in
#      all three views; New Folder with Selection names its folder in the dialog too.
#   3. Settings ▸ Behaviour has both.
# Every check reads the fixture folder afterwards. Captures OUT_DIR/s21-*.png.
# Needs labwc, grim, magick, tesseract, wayland-scanner, cc and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/settings-s21-rename.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    F="$W/files"
    keys() { "$W/keyboard" "$@"; sleep 0.5; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() { echo "FAIL $1" >> "$W/report"; grim "$out/s21-failed.png" || :; exit 1; }
    exists() { for _ in {1..30}; do [[ -e "$F/$1" ]] && return; sleep 0.1; done; return 1; }
    config() { printf '%s\n' "$@" > "$W/xdg/config/xxplorer/config.toml"; sleep 1; }
    # The words on screen, read at twice the size.
    words() { # SHOT
        grim "$out/$1.png"
        magick "$out/$1.png" -resize 200% -colorspace gray "$W/$1-big.png"
        tesseract "$W/$1-big.png" stdout 2>/dev/null | tr -s ' \n' ' '
    }
    # Whether the Rename dialog is up: its title and Cancel, read from the window's middle (the
    # dialog is centred; the whole window at once loses its small text).
    dialog() { # SHOT
        local seen
        grim "$out/$1.png"
        magick "$out/$1.png" -crop 300x180+640+350 +repage -resize 300% -colorspace gray \
            "$W/$1-mid.png"
        seen=$(tesseract "$W/$1-mid.png" stdout --psm 11 2>/dev/null | tr -s ' \n' ' ')
        [[ "$seen" == *Rename*Cancel* ]]
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" --select "$F/report.pdf" >"$W/app.log" 2>&1 &
    sleep 3

    # 1. The whole name selected: typing replaces the extension too, in each view.
    config '[behaviour]' 'rename_select = "all"'
    keys f2
    dialog s21-list-all && fail "rename starts in the view by default"
    keys w h o l e enter
    exists whole && [[ ! -e "$F/report.pdf" ]] || fail "F2 with the whole name selected gives \"whole\""
    keys ctrl-2
    sleep 0.8
    keys f2 i c o n s enter
    exists icons || fail "the icon view selects the whole name too"
    keys ctrl-3
    sleep 0.8
    keys f2 c o l s enter
    exists cols || fail "the column view selects the whole name too"
    pass "S21 rename_select = all: typing replaces the whole name in list, icons and columns"

    # 2. The dialog, with the stem selected again.
    printf pdf > "$F/paper.pdf"
    config '[behaviour]' 'rename = "dialog"' 'rename_select = "stem"'
    keys ctrl-1
    sleep 0.8
    keys p a p
    keys f2
    sleep 0.5
    dialog s21-dialog || fail "rename = dialog opens the Rename dialog"
    keys d l g enter
    exists dlg.pdf && [[ ! -e "$F/paper.pdf" ]] || fail "the dialog selects the stem: dlg.pdf"
    # The item renamed last is still selected.
    for view in 2 3; do
        keys "ctrl-$view"
        sleep 0.8
        keys f2
        sleep 0.5
        dialog "s21-dialog-$view" || fail "the dialog in view $view"
        keys v "$view" enter
        exists "v$view.pdf" || fail "the dialog renames in view $view (v$view.pdf)"
    done
    pass "S21 rename = dialog: F2 opens the dialog, stem selected, in list, icons and columns"

    # New Folder with Selection names its folder in the dialog too.
    keys ctrl-1
    sleep 0.8
    keys a dot t
    keys ctrl-alt-n
    sleep 1
    dialog s21-new-folder || fail "the new folder is named in the dialog"
    keys k e p t enter
    exists kept/a.txt || fail "New Folder with Selection, named in the dialog (kept/a.txt)"
    pass "S21 New Folder with Selection names its folder in the dialog"

    # 3. Settings ▸ Behaviour has both.
    keys ctrl-shift-comma
    sleep 1
    keys r e n a m e
    sleep 1
    seen=$(words s21-settings)
    [[ "$seen" == *"In a dialog"* && "$seen" == *"name without its extension"* ]] ||
        fail "Settings shows Rename: In a dialog, and the stem choice (read: $seen)"
    pass "S21 Settings ▸ Behaviour ▸ Rename shows both choices"
    keys escape

    got=$(cd "$F" && ls -A | sort | tr '\n' ' ')
    [[ "$got" == "cols kept notes.md v3.pdf " ]] || fail "unexpected folder contents: $got"
    pass "S21 the folder holds exactly the expected items"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
mkdir -p "$W/files" "$W/xdg/config/xxplorer" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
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
timeout 120s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS S21 (captures in $out)"

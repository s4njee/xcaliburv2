#!/usr/bin/env bash
# backlog.md V15 on a private headless labwc and private bus: Ctrl+Shift+Z redoes the last undone
# file operation if nothing it touches has changed, and otherwise says what changed and does
# nothing.
#   - Move to Trash, Ctrl+Z, Ctrl+Shift+Z: the file goes again; the notice offers Undo, and
#     Ctrl+Z brings it back again.
#   - A rename, undone and redone.
#   - A rename undone, then its new name taken by another file: Redo says so, changes nothing.
#   - With nothing undone, Redo says there is nothing to redo.
#   - The command palette has "Redo the last undone file operation".
# The status bar is read back with tesseract. Captures go to OUT_DIR/v15*.png.
# Needs labwc, grim, tesseract, magick, wayland-scanner, cc, qdbus6 and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/v15-redo.sh OUT_DIR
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
    selected() { locations | head -1 | cut -f3- | tr '\t' '\n' | sed '/^$/d'; }
    wait_for() { # COMMAND EXPECTED
        for _ in {1..50}; do [[ "$($1)" == "$2" ]] && return; sleep 0.1; done
        return 1
    }
    # The status bar's text, read from an enlarged crop.
    status() {
        sleep 0.4
        grim "$out/$1.png"
        magick "$out/$1.png" -crop 1280x30+0+762 +repage -resize 300% -colorspace gray "$W/$1-status.png"
        tesseract "$W/$1-status.png" stdout --psm 7 2>/dev/null | tr -s ' \n' ' '
    }
    listing() { ls "$h/proj" | tr '\n' '|'; }
    gone() { # FILE: gone from proj within 6 s
        for _ in {1..30}; do [[ -e "$h/proj/$1" ]] || return 0; sleep 0.2; done
        return 1
    }
    back() { # FILE: in proj within 6 s
        for _ in {1..30}; do [[ -e "$h/proj/$1" ]] && return 0; sleep 0.2; done
        return 1
    }
    # Select FILE by typing PREFIX (type-ahead), then wait for the selection.
    pick() { # FILE PREFIX
        "$W/keyboard" $(echo "$2" | sed 's/./& /g')
        for _ in {1..30}; do
            [[ "$(selected)" == "$h/proj/$1" ]] && { sleep 1.2; return; }
            sleep 0.1
        done
        fail "type-ahead selects $1 (selected: $(selected))"
    }
    h="$W/home"
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h/proj" >>"$W/app.log" 2>&1 &
    app=$!
    wait_for here "$h/proj" || fail "the app opens proj"
    sleep 2
    pointer move 700 500 click

    # --- Nothing undone yet ------------------------------------------------------------------
    keys ctrl-shift-z
    words=$(status v15-nothing)
    [[ "$words" == *"No undone file operation to redo"* ]] ||
        fail "with nothing undone, Redo says so (read: $words)"
    pass "V15 with nothing undone, Ctrl+Shift+Z says there is nothing to redo"

    # --- Move to Trash -----------------------------------------------------------------------
    pick draft.txt draft
    keys delete
    gone draft.txt || fail "Delete moves draft.txt to the Trash"
    sleep 1
    keys ctrl-z
    back draft.txt || fail "Ctrl+Z brings draft.txt back (proj: $(listing))"
    sleep 1
    keys ctrl-shift-z
    gone draft.txt || fail "Ctrl+Shift+Z moves draft.txt to the Trash again (proj: $(listing); status: $(status v15-redo-failed))"
    words=$(status v15-redone)
    [[ "$words" =~ Redid.*Undo ]] || fail "the status says it redid it and offers Undo (read: $words)"
    [[ -n "$(ls "$XDG_DATA_HOME/Trash/files")" ]] || fail "draft.txt is in the Trash"
    keys ctrl-z
    back draft.txt || fail "Ctrl+Z undoes the redone Move to Trash (proj: $(listing))"
    pass "V15 Move to Trash, undone, is redone with Ctrl+Shift+Z, and undone again with Ctrl+Z"

    # --- A rename ----------------------------------------------------------------------------
    sleep 1
    pick draft.txt draft
    keys f2
    "$W/keyboard" f i n a l enter
    back final.txt || fail "F2 renames draft.txt to final.txt (proj: $(listing))"
    sleep 1
    keys ctrl-z
    back draft.txt || fail "Ctrl+Z renames it back (proj: $(listing))"
    sleep 1
    keys ctrl-shift-z
    back final.txt || fail "Ctrl+Shift+Z renames it again (proj: $(listing); status: $(status v15-rename-failed))"
    gone draft.txt || fail "draft.txt is gone after the redone rename"
    pass "V15 a rename, undone, is redone"

    # --- Something changed: refused, nothing changed -----------------------------------------
    sleep 1
    keys ctrl-z
    back draft.txt || fail "Ctrl+Z renames final.txt back again (proj: $(listing))"
    echo "someone else's" > "$h/proj/final.txt"
    sleep 1
    keys ctrl-shift-z
    words=$(status v15-refused)
    [[ "$words" == *"Could not redo"* && "$words" == *final* ]] ||
        fail "Redo says the name is taken now (read: $words)"
    [[ "$(cat "$h/proj/final.txt")" == "someone else's" && -e "$h/proj/draft.txt" ]] ||
        fail "the refused Redo changes nothing (proj: $(listing))"
    pass "V15 when its new name is taken, Redo says what changed and changes nothing"

    # --- The palette ---------------------------------------------------------------------------
    sleep 1
    keys ctrl-k
    sleep 0.5
    "$W/keyboard" r e d o space l a s t
    sleep 1
    grim "$out/v15-palette.png"
    # The first result's row, enlarged: small light text on dark reads badly whole.
    magick "$out/v15-palette.png" -crop 560x32+360+420 +repage -resize 300% -colorspace gray \
        -negate "$W/v15-palette-row.png"
    words=$(tesseract "$W/v15-palette-row.png" stdout --psm 7 2>/dev/null | tr -s ' \n' ' ')
    [[ "$words" == *"Redo the last undone file operation"* ]] ||
        fail "the palette offers Redo (read: $words)"
    keys escape
    pass "V15 the command palette has 'Redo the last undone file operation'"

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
echo draft > "$h/proj/draft.txt"
echo other > "$h/proj/other.txt"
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
[[ -n "${KEEP_LOG:-}" ]] && cp "$W/labwc.log" "$KEEP_LOG"
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS V15 (captures in $out)"

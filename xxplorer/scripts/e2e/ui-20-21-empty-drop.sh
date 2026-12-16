#!/usr/bin/env bash
# backlog-ui.md UI-20 and UI-21 on a private headless labwc and private bus.
#   UI-20: an empty folder says how many hidden items it has and shows them on request, and
#          offers New Folder and Paste; a filter that leaves nothing says so and clears.
#   UI-21: while dragging files, the drag says what a drop would do there, and follows Ctrl.
# Screens are read back with tesseract. Captures go to OUT_DIR/ui*.png.
# Needs labwc, grim, tesseract, python3, wayland-scanner, cc, qdbus6 and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/ui-20-21-empty-drop.sh OUT_DIR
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
    # OCR adds stray quotes and stops around words ("‘Show", "Paste."): ignore them at the ends.
    at() {
        awk -F '\t' -v w="$2" '{ t = $1; gsub(/^[^[:alnum:]]+|[^[:alnum:]]+$/, "", t) }
            t == w { print $2, $3; exit }' "$W/$1.words" | grep .
    }
    # A word on the row at Y (within 8 px), for tab titles that are also folder names elsewhere.
    at_row() { awk -F '\t' -v w="$2" -v y="$3" '$1 == w && $3 > y - 8 && $3 < y + 8 { print $2, $3; exit }' "$W/$1.words" | grep .; }
    drag() { # FROM_X FROM_Y TO_X TO_Y, in steps so the app sees a drag start
        pointer move "$1" "$2" down wait 120 \
            move $(($1 + 12)) "$2" wait 60 move $(($1 + 30)) $(($2 + 10)) wait 60 \
            move $((($1 + $3) / 2)) $((($2 + $4) / 2)) wait 80 move "$3" "$4" wait 250 up
        sleep 1
    }
    items() { locations | head -1 | cut -f2; }
    h="$W/home"
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h/empty" >>"$W/app.log" 2>&1 &
    app=$!
    wait_for here "$h/empty" || fail "the app opens ~/empty"
    sleep 2

    # --- UI-20 -----------------------------------------------------------------------------
    shot ui20-empty
    at ui20-empty empty >/dev/null && at ui20-empty hidden >/dev/null ||
        fail "the empty view says the folder is empty and has hidden items"
    grep -q "^2"$'\t' "$W/ui20-empty.words" || fail "it counts 2 hidden items"
    pos=$(at ui20-empty Show) || fail "it offers Show hidden items"
    read -r x y <<< "$pos"
    pos=$(at ui20-empty New) || fail "it offers New Folder"
    read -r nx ny <<< "$pos"
    at ui20-empty Paste >/dev/null || fail "it offers Paste"
    pointer move "$x" "$y" click
    wait_for items 2 || fail "Show hidden items lists the 2 hidden files (items: $(items))"
    keys ctrl-h
    wait_for items 0 || fail "Ctrl+H hides them again (items: $(items))"
    pass "UI-20 an empty folder counts its hidden items and shows them on request"
    # New Folder asks for a name, as it does from the menu.
    pointer move "$nx" "$ny" click
    sleep 1
    shot ui20-new-folder
    # The dialog's title, "New folder" (OCR doesn't read its blue Create button).
    pos=$(at ui20-new-folder New) || fail "New Folder asks for the folder's name"
    read -r _ ty <<< "$pos"
    at_row ui20-new-folder folder "$ty" >/dev/null || fail "New Folder asks for the folder's name"
    keys k i w i enter
    for _ in {1..30}; do [[ -d "$h/empty/kiwi" ]] && break; sleep 0.1; done
    [[ -d "$h/empty/kiwi" ]] || fail "New Folder makes the folder named"
    pass "UI-20 New Folder in the empty view makes a folder"

    go docs
    wait_for items 3 || fail "docs lists 3 files"
    keys ctrl-f
    keys z z z
    shot ui20-filter
    pos=$(at ui20-filter match) || fail "a filter that leaves nothing says no items match"
    read -r x y <<< "$pos"
    grep -q "^Clear" "$W/ui20-filter.words" || fail "it offers Clear filter"
    # The button is under the headline; OCR runs its two words together.
    pointer move $((x - 10)) $((y + 36)) click
    wait_for items 3 || { shot ui20-cleared; fail "Clear filter lists the 3 files again (items: $(items))"; }
    pass "UI-20 a filter that leaves nothing says so and clears with a click"

    # --- UI-21 -----------------------------------------------------------------------------
    go src
    keys f3
    keys ctrl-f3
    go dst
    keys ctrl-f3
    wait_for here "$h/src" || fail "the left pane is in front at src (at $(here))"
    shot ui21-split
    # apple.txt is the left pane's only row, 31 px under its Name header (OCR misreads
    # the name itself).
    pos=$(at ui21-split Name) || fail "the left pane shows its list"
    read -r ax ay <<< "$pos"
    ax=$((ax + 34)) ay=$((ay + 31))
    # The pointer lets go of its button when it exits, so the whole drag is one run in the
    # background, timed: over the right pane from 0.3 s, Ctrl held from about 1.3 s, a small
    # move at 2.8 s and the drop at 4.6 s, with Ctrl still down. Screens are taken while it
    # is held and read afterwards (OCR is too slow to run in between).
    pointer move "$ax" "$ay" down wait 120 move $((ax + 12)) "$ay" wait 60 \
        move $((ax + 40)) $((ay + 20)) wait 60 move 900 300 wait 80 move 960 360 wait 2500 \
        move 970 370 wait 1800 up &
    drag=$!
    sleep 1.2
    grim "$out/ui21-hint.png"
    "$W/keyboard" hold-ctrl wait 4000 release &
    hold=$!
    sleep 2.1
    grim "$out/ui21-copy.png"
    wait "$drag"
    wait "$hold"
    # Tesseract drops the pane's light-on-grey text at full size: read the drop point's
    # surroundings enlarged and inverted.
    read_near_drop() {
        magick "$out/$1.png" -crop 600x300+700+250 +repage -resize 200% -negate "$W/$1-crop.png"
        tesseract "$W/$1-crop.png" stdout --psm 11 2>/dev/null | tr -s '\n' ' '
    }
    hint=$(read_near_drop ui21-hint)
    [[ "$hint" == *"Into dst"*"Ctrl copies"* ]] ||
        fail "with no key the hint says into dst, and which keys copy and move (read: $hint)"
    copy=$(read_near_drop ui21-copy)
    [[ "$copy" == *"Copy to dst"* ]] || fail "with Ctrl held the hint says Copy to dst (read: $copy)"
    for _ in {1..50}; do [[ -f "$h/dst/apple.txt" ]] && break; sleep 0.1; done
    [[ -f "$h/dst/apple.txt" && -f "$h/src/apple.txt" ]] || fail "the Ctrl drop copied apple.txt"
    pass "UI-21 the drag shows what a drop will do, and Ctrl turns it into Copy"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h"/{empty,docs,src,dst} "$W/config" "$W/runtime" \
    "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
: > "$h/empty/.secret"
: > "$h/empty/.notes"
for f in alpha bravo charlie; do echo "$f" > "$h/docs/$f.txt"; done
echo "copy me" > "$h/src/apple.txt"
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
echo "PASS UI-20 and UI-21 (captures in $out)"

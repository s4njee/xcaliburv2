#!/usr/bin/env bash
# backlog-ui.md UI-30 and UI-32 on a private headless labwc and private bus.
#   UI-30: Ctrl+V with a picture, then with text, on the clipboard (and no files) makes
#          "Pasted image <date>.png" and "Pasted text <date>.txt" holding those bytes, and
#          starts renaming the new file.
#   UI-32: Move to Trash and Rename say what they did and offer Undo in the status bar; Undo
#          takes it back. After a few seconds the link goes, and Ctrl+Z still works.
# Screens are read back with tesseract. Captures go to OUT_DIR/ui*.png.
# Needs labwc, grim, tesseract, magick, python3, wayland-scanner, cc, qdbus6, wl-copy (or
# WL_COPY, see below) and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/ui-30-32-paste-undo.sh OUT_DIR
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
    copy_as() { # MIME, bytes on stdin; serves in the background
        # A command started with & reads /dev/null unless it has its own redirect.
        cat > "$W/clip"
        if [[ -n "$WL_COPY" ]]; then
            "$WL_COPY" "$1" < "$W/clip" &
        else
            wl-copy --type "$1" < "$W/clip"
        fi
    }
    # The status bar's text, read from an enlarged crop.
    status() {
        sleep 0.4
        grim "$out/$1.png"
        magick "$out/$1.png" -crop 1280x30+0+762 +repage -resize 300% -colorspace gray "$W/$1-status.png"
        tesseract "$W/$1-status.png" stdout --psm 7 2>/dev/null | tr -s ' \n' ' '
    }
    listing() { ls "$h/proj" | tr '\n' '|'; }
    wait_file() { # GLOB: the first match in proj, within 6 s
        local f
        for _ in {1..30}; do
            f=$(find "$h/proj" -maxdepth 1 -name "$1" -print -quit)
            [[ -n "$f" ]] && { echo "$f"; return; }
            sleep 0.2
        done
        return 1
    }
    h="$W/home"
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h/proj" >>"$W/app.log" 2>&1 &
    app=$!
    wait_for here "$h/proj" || fail "the app opens proj"
    sleep 2
    pointer move 700 500 click

    # --- UI-30: a picture --------------------------------------------------------------------
    magick -size 64x48 xc:red "$W/red.png"
    copy_as image/png < "$W/red.png"
    sleep 0.5
    keys ctrl-v
    pasted=$(wait_file 'Pasted image *.png') ||
        fail "Ctrl+V with a picture makes 'Pasted image ….png' (proj: $(listing); status: $(status ui30-failed))"
    cmp -s "$pasted" "$W/red.png" || fail "the pasted file holds the picture's bytes"
    sleep 1
    shot ui30-image
    # Its name is being edited with the stem selected, so typing replaces it.
    "$W/keyboard" r e d enter
    wait_file red.png >/dev/null || fail "typing after the paste renames the file (proj: $(listing))"
    pass "UI-30 a picture pastes as 'Pasted image ….png' and you name it straight away"

    # --- UI-30: text -------------------------------------------------------------------------
    sleep 1
    printf 'hello from the clipboard\n' | copy_as text/plain
    sleep 0.5
    keys ctrl-v
    pasted=$(wait_file 'Pasted text *.txt') ||
        fail "Ctrl+V with text makes 'Pasted text ….txt' (proj: $(listing))"
    [[ "$(cat "$pasted")" == "hello from the clipboard" ]] || fail "the pasted file holds the text"
    sleep 1
    shot ui30-text
    "$W/keyboard" n o t e enter
    wait_file note.txt >/dev/null || fail "typing after pasting text names the file (proj: $(listing))"
    pass "UI-30 text pastes as 'Pasted text ….txt'"

    # --- UI-32: Undo in the notice -----------------------------------------------------------
    sleep 1
    shot ui32-list
    click_word ui32-list 'red[^[:space:]]*'
    keys delete
    for _ in {1..30}; do [[ -e "$h/proj/red.png" ]] || break; sleep 0.2; done
    [[ -e "$h/proj/red.png" ]] && fail "Delete moves red.png to the Trash"
    words=$(status ui32-trashed)
    [[ "$words" =~ Moved.*red.*Trash.*Undo ]] ||
        fail "the status says what went and offers Undo (read: $words)"
    shot ui32-trashed-words
    pos=$(awk -F '\t' '$1 == "Undo" && $3 > 755 { print $2, $3; exit }' "$W/ui32-trashed-words.words") ||
        fail "Undo is on screen"
    [[ -n "$pos" ]] || fail "OCR finds Undo in the status bar"
    pointer move $pos click
    wait_file red.png >/dev/null || fail "the notice's Undo brings red.png back (proj: $(listing); clicked $pos; status: $(status ui32-undo-failed))"
    words=$(status ui32-undone)
    [[ "$words" == *Undid* ]] || fail "the status says it undid it (read: $words)"
    pass "UI-32 Move to Trash says 'Moved red.png to the Trash · Undo', and Undo brings it back"

    sleep 1
    shot ui32-list2
    click_word ui32-list2 'note[^[:space:]]*'
    keys delete
    for _ in {1..30}; do [[ -e "$h/proj/note.txt" ]] || break; sleep 0.2; done
    [[ -e "$h/proj/note.txt" ]] && fail "Delete moves note.txt to the Trash"
    sleep 9
    words=$(status ui32-expired)
    [[ "$words" != *Undo* ]] || fail "the Undo link goes after a few seconds (read: $words)"
    keys ctrl-z
    wait_file note.txt >/dev/null || fail "Ctrl+Z still brings note.txt back (proj: $(listing))"
    pass "UI-32 the link goes after a few seconds; Ctrl+Z still undoes"

    # A rename leaves no card; the notice says what changed and offers Undo.
    sleep 1
    shot ui32-list3
    click_word ui32-list3 'note[^[:space:]]*'
    keys f2
    "$W/keyboard" m e m o enter
    wait_file memo.txt >/dev/null || fail "F2 renames note.txt to memo.txt (proj: $(listing))"
    words=$(status ui32-renamed)
    [[ "$words" =~ Renamed.*note.*memo.*Undo ]] ||
        fail "the status says what was renamed and offers Undo (read: $words)"
    shot ui32-renamed-words
    pos=$(awk -F '\t' '$1 == "Undo" && $3 > 755 { print $2, $3; exit }' "$W/ui32-renamed-words.words")
    [[ -n "$pos" ]] || fail "OCR finds Undo after the rename"
    pointer move $pos click
    wait_file note.txt >/dev/null || fail "the notice's Undo renames memo.txt back (proj: $(listing))"
    [[ ! -e "$h/proj/memo.txt" ]] || fail "memo.txt is gone after Undo"
    pass "UI-32 a rename says 'Renamed note.txt to memo.txt · Undo', and Undo takes it back"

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
# Something that puts bytes on the clipboard: wl-copy, or WL_COPY (a program taking the MIME
# type and the bytes on stdin, serving them until replaced).
if [[ -z "${WL_COPY:-}" ]]; then
    command -v wl-copy >/dev/null || { echo "FAIL needs wl-copy, or WL_COPY" >&2; exit 1; }
fi
export WL_COPY="${WL_COPY:-}"
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 240s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ -n "${KEEP_LOG:-}" ]] && cp "$W/labwc.log" "$KEEP_LOG"
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS UI-30 and UI-32 (captures in $out)"

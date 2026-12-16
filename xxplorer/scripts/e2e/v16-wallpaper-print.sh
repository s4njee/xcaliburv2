#!/usr/bin/env bash
# backlog.md V16 on a private headless labwc and private bus.
#   - Set as Wallpaper: offered for a picture on Plasma, and runs Plasma's
#     plasma-apply-wallpaperimage (a stand-in here that records its argument: the real wallpaper
#     is never changed). Not offered for text, nor when a service menu already sets wallpapers.
#   - Print…: a picture, text and a PDF go to the print portal (fake_portal, which answers like
#     the dialog with A4 and keeps what is printed) as a PDF; a cancelled dialog prints nothing.
# Menus and the status bar are read back with tesseract. Captures go to OUT_DIR/v16*.png, and
# what was printed to OUT_DIR/printed-*.pdf.
# Needs labwc, grim, tesseract, magick, pdfinfo, pdftotext, wayland-scanner, cc, qdbus6 and
# target/debug/{xxplorer,spike-set-scale}, target/debug/examples/fake_portal.
#   scripts/e2e/v16-wallpaper-print.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    pointer() { "$W/pointer" 1280 800 "$@"; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() { echo "FAIL $1" >> "$W/report"; cp "$W"/app*.log "$W/portal.log" "$out/" 2>/dev/null; exit 1; }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    here() { locations | head -1 | cut -f1; }
    wait_for() { # COMMAND EXPECTED
        for _ in {1..50}; do [[ "$($1)" == "$2" ]] && return; sleep 0.1; done
        return 1
    }
    # OCR words on screen, one per line with their centre. Read twice the size: menu text is small.
    shot() {
        sleep 0.6
        grim "$out/$1.png"
        magick "$out/$1.png" -resize 200% -colorspace gray "$W/$1-big.png"
        tesseract "$W/$1-big.png" stdout --psm 11 tsv 2>/dev/null |
            awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int(($7 + $9 / 2) / 2) "\t" int(($8 + $10 / 2) / 2) }' \
                > "$W/$1.words"
    }
    # The menu's words only, right of the click (the list's columns would match too).
    menu_words() { awk -F '\t' -v x="$2" '$2 > x - 20 { print $1 }' "$W/$1.words" | tr '\n' ' '; }
    click_menu() { # SHOT WORD-PREFIX X
        local pos
        pos=$(awk -F '\t' -v w="$2" -v x="$3" 'index($1, w) == 1 && $2 > x - 20 { print $2, $3; exit }' \
            "$W/$1.words")
        [[ -n "$pos" ]] || fail "the menu has $2 (read: $(menu_words "$1" "$3"))"
        pointer move $pos click
        sleep 0.6
    }
    status() {
        sleep 0.4
        grim "$out/$1.png"
        magick "$out/$1.png" -crop 1280x30+0+762 +repage -resize 300% -colorspace gray "$W/$1-status.png"
        tesseract "$W/$1-status.png" stdout --psm 7 2>/dev/null | tr -s ' \n' ' '
    }
    wait_file() { # PATH within 10 s
        for _ in {1..50}; do [[ -s "$1" ]] && return 0; sleep 0.2; done
        return 1
    }
    # Rows of the list, sorted by name: doc.pdf, notes.txt, sky.png.
    row() { case $1 in doc.pdf) echo 104 ;; notes.txt) echo 134 ;; sky.png) echo 164 ;; esac; }
    menu_for() { # FILE SHOT: opens the file's menu and reads it
        pointer move 700 500 click
        sleep 0.4
        pointer move 320 "$(row "$1")" right-click
        shot "$2"
    }
    start_app() {
        "$cargo_target/debug/xxplorer" "$h/proj" >>"$W/app.log" 2>&1 &
        app=$!
        wait_for here "$h/proj" || fail "the app opens proj"
        sleep 2
    }
    h="$W/home"
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    # It serves until its input ends.
    sleep 1000 | "$cargo_target/debug/examples/fake_portal" > "$W/portal.log" 2>&1 &
    for _ in {1..50}; do grep -q ready "$W/portal.log" && break; sleep 0.1; done
    export XDG_CURRENT_DESKTOP=KDE
    start_app

    # --- Set as Wallpaper ----------------------------------------------------------------------
    menu_for sky.png v16-menu-picture
    words=$(menu_words v16-menu-picture 320)
    [[ "$words" == *Wallpaper* && "$words" == *Print* ]] ||
        fail "a picture's menu has Set as Wallpaper and Print… (read: $words)"
    click_menu v16-menu-picture Wallpaper 320
    wait_file "$W/wallpaper" || fail "Set as Wallpaper runs plasma-apply-wallpaperimage"
    [[ "$(cat "$W/wallpaper")" == "$h/proj/sky.png" ]] ||
        fail "it is given the picture (got: $(cat "$W/wallpaper"))"
    words=$(status v16-wallpaper-set)
    [[ "$words" == *"as the wallpaper"* ]] || fail "the status says it was set (read: $words)"
    pass "V16 a picture's Set as Wallpaper runs Plasma's tool with it, and says so"

    # --- Print… a picture ----------------------------------------------------------------------
    menu_for sky.png v16-menu-picture2
    click_menu v16-menu-picture2 Print 320
    wait_file "$W/printed/printed-1.pdf" || fail "Print… sends the picture to the portal (status: $(status v16-print-failed))"
    info=$(pdfinfo "$W/printed/printed-1.pdf") || fail "what is printed is a PDF"
    [[ "$info" =~ Pages:\ +1$'\n' && "$info" == *"(A4)"* ]] ||
        fail "the picture is one A4 page, as the dialog chose (pdfinfo: $info)"
    pdfimages -list "$W/printed/printed-1.pdf" 2>/dev/null | grep -q " 640 *480 " ||
        fail "the page holds the 640 × 480 picture ($(pdfimages -list "$W/printed/printed-1.pdf" 2>&1))"
    words=$(status v16-printed-picture)
    [[ "$words" == *Printed* ]] || fail "the status says it printed (read: $words)"
    pass "V16 Print… sends a picture as a one-page A4 PDF through the portal"

    # --- Print… text, and no wallpaper for it --------------------------------------------------
    menu_for notes.txt v16-menu-text
    words=$(menu_words v16-menu-text 320)
    [[ "$words" == *Print* && "$words" != *Wallpaper* ]] ||
        fail "a text file's menu has Print… and no Set as Wallpaper (read: $words)"
    click_menu v16-menu-text Print 320
    wait_file "$W/printed/printed-2.pdf" || fail "Print… sends the text to the portal"
    text=$(pdftotext -layout "$W/printed/printed-2.pdf" -)
    [[ "$text" == *"Shopping list"* && "$text" == *"eggs"* && "$text" == *"wörds €"* ]] ||
        fail "the printed text reads back (pdftotext: $text)"
    pass "V16 Print… lays text out as a PDF that reads back; text has no Set as Wallpaper"

    # --- Print… a PDF: as it is ---------------------------------------------------------------
    menu_for doc.pdf v16-menu-pdf
    click_menu v16-menu-pdf Print 320
    wait_file "$W/printed/printed-3.pdf" || fail "Print… sends the PDF to the portal"
    cmp -s "$W/printed/printed-3.pdf" "$h/proj/doc.pdf" || fail "a PDF is printed as it is"
    pass "V16 Print… sends a PDF as it is"

    # --- A cancelled dialog prints nothing ----------------------------------------------------
    touch "$W/printed/cancel"
    menu_for notes.txt v16-menu-text2
    click_menu v16-menu-text2 Print 320
    words=$(status v16-cancelled)
    [[ "$words" == *cancelled* ]] || fail "the status says the dialog was cancelled (read: $words)"
    [[ ! -e "$W/printed/printed-4.pdf" ]] || fail "a cancelled dialog prints nothing"
    rm "$W/printed/cancel"
    pass "V16 when the print dialog is cancelled, nothing is printed and the status says so"

    # --- A service menu that sets wallpapers: no second row ------------------------------------
    kill "$app"
    wait "$app" 2>/dev/null || :
    cat > "$XDG_DATA_HOME/kio/servicemenus/background.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Service
MimeType=image/png;
Actions=background;

[Desktop Action background]
Name=Use as Background
Exec=plasma-apply-wallpaperimage %f
DESKTOP
    # Plasma, and the app, load a user's own service menus only when they are executable.
    chmod +x "$XDG_DATA_HOME/kio/servicemenus/background.desktop"
    start_app
    menu_for sky.png v16-menu-service
    words=$(menu_words v16-menu-service 320)
    [[ "$words" == *Actions* && "$words" != *Wallpaper* ]] ||
        fail "with a service menu that sets wallpapers, ours isn't shown (read: $words)"
    pass "V16 an installed service menu that sets the wallpaper replaces Set as Wallpaper"

    kill "$app"
    cp "$W"/printed/printed-*.pdf "$out/"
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
mkdir -p "$W/bin" "$W/printed" "$W/xdg/data/kio/servicemenus"
magick -size 640x480 gradient:skyblue-navy "$h/proj/sky.png"
printf 'Shopping list\n\teggs\n\tflour\nwörds €\n' > "$h/proj/notes.txt"
magick -size 200x100 xc:white "$h/proj/doc.pdf"
# Stands in for Plasma's tool: records the picture it was given.
printf '#!/bin/sh\nprintf %%s "$1" > "%s/wallpaper"\n' "$W" > "$W/bin/plasma-apply-wallpaperimage"
chmod +x "$W/bin/plasma-apply-wallpaperimage"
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
export PATH="$W/bin:$PATH" FAKE_PORTAL_PRINT="$W/printed"
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 240s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ -n "${KEEP_LOG:-}" ]] && cp "$W/labwc.log" "$KEEP_LOG"
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS V16 (captures in $out)"

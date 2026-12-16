#!/usr/bin/env bash
# backlog-ui.md UI-31 and UI-7 on a private headless labwc and private bus.
#   UI-31: F2 selects the name without its extension (alpha of alpha.tar.gz, bravo.final of
#          bravo.final.pdf); Tab and Shift+Tab commit and rename the next or previous item.
#   UI-7:  the status bar shows the zoom slider's icon size, and says it on hover; Ctrl+=,
#          Icon view and a drag to the end change it.
# Screens are read back with tesseract. Captures go to OUT_DIR/ui*.png.
# Needs labwc, grim, tesseract, python3, wayland-scanner, cc, qdbus6 and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/ui-31-7-rename-zoom.sh OUT_DIR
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
    names() { (cd "$h/ren" && ls | tr '\n' ' '); }
    # The zoom size in the status bar, read from an enlarged crop: at full size OCR takes
    # the small 16 for a 15.
    zoom_size() {
        magick "$out/$1.png" -crop 420x40+860+757 +repage -resize 300% -negate "$W/$1-status.png"
        tesseract "$W/$1-status.png" stdout --psm 7 2>/dev/null | grep -oE '[0-9]+ ?p' | tail -1 | grep -oE '^[0-9]+'
    }
    # The slider is at the status bar's right end: its track runs from x 1161 to 1257 at
    # y 777 in this 1280 by 800 window.
    slider_left=1161 slider_y=777
    h="$W/home"
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h/ren/alpha.tar.gz" >>"$W/app.log" 2>&1 &
    app=$!
    wait_for here "$h/ren" || fail "the app opens ~/ren"
    wait_for selected "$h/ren/alpha.tar.gz" || fail "alpha.tar.gz is selected ($(selected))"
    sleep 2

    # --- UI-31 -----------------------------------------------------------------------------
    keys f2
    keys a 1 tab
    keys b 1 tab
    keys c 1
    shot ui31-third
    keys shift-tab
    shot ui31-back
    keys b 2 enter
    for _ in {1..30}; do [[ "$(names)" == "a1.tar.gz b2.pdf c1.txt " ]] && break; sleep 0.1; done
    [[ "$(names)" == "a1.tar.gz b2.pdf c1.txt " ]] ||
        fail "typing replaced only the stems, and Tab and Shift+Tab moved on (names: $(names))"
    pass "UI-31 rename selects the stem, and Tab and Shift+Tab rename the next and previous items"

    # A name that isn't UTF-8 can't be edited in place: F2 asks in a dialog, which also
    # selects the stem.
    printf 'x' > "$h/ren/$(printf 'caf\xe9.txt')"
    sleep 1
    keys end
    keys f2
    shot ui31-dialog
    keys z enter
    for _ in {1..30}; do [[ -f "$h/ren/z.txt" ]] && break; sleep 0.1; done
    [[ -f "$h/ren/z.txt" ]] || fail "the Rename dialog selects the stem (names: $(names))"
    pass "UI-31 the Rename dialog selects the stem too"

    # --- UI-7 ------------------------------------------------------------------------------
    shot ui7-list
    [[ "$(zoom_size ui7-list)" == 16 ]] || fail "List view's zoom reads 16 px (read: $(zoom_size ui7-list))"
    pointer move $((slider_left + 48)) "$slider_y" wait 1200
    shot ui7-tip
    # White on the accent: keep only the white text, dark on light, enlarged.
    magick "$out/ui7-tip.png" -crop 640x50+640+735 +repage -colorspace gray -threshold 70% \
        -negate -resize 300% "$W/tip.png"
    tip=$(tesseract "$W/tip.png" stdout --psm 6 2>/dev/null | tr '\n' ' ')
    [[ "$tip" == *"Icon size: 16 px"*"resets"* ]] ||
        fail "hovering the slider says what it sets and its keys (read: $tip)"
    pointer move 700 400
    keys ctrl-equal
    shot ui7-zoomed
    [[ "$(zoom_size ui7-zoomed)" == 22 ]] || fail "Ctrl+= reads 22 px (read: $(zoom_size ui7-zoomed))"
    keys ctrl-2
    shot ui7-icons
    [[ "$(zoom_size ui7-icons)" == 64 ]] || fail "Icon view reads 64 px (read: $(zoom_size ui7-icons))"
    left=$slider_left sy=$slider_y
    pointer move $((left + 30)) "$sy" down wait 120 move $((left + 50)) "$sy" wait 80 \
        move $((left + 120)) "$sy" wait 200 up
    sleep 0.8
    shot ui7-dragged
    [[ "$(zoom_size ui7-dragged)" == 512 ]] || fail "dragging to the end reads 512 px (read: $(zoom_size ui7-dragged))"
    pass "UI-7 the zoom slider shows its size, says it on hover, and follows keys, views and drags"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h"/ren "$W/config" "$W/runtime" \
    "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
for f in alpha.tar.gz bravo.final.pdf charlie.txt; do echo "$f" > "$h/ren/$f"; done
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
echo "PASS UI-31 and UI-7 (captures in $out)"

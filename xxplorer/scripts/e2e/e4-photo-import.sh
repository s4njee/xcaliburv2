#!/usr/bin/env bash
# backlog.md MAC-E4 (Import Photos…) on a private headless labwc and private bus. A folder that
# holds a camera card's DCIM (a JPEG+RAW pair and a single photo, dated June 2026) is imported
# through its menu and the dialog:
#   - the menu has Import Photos…, and the dialog counts 2 new groups;
#   - Import copies them into Pictures/2026/06, byte for byte, pairs together, and says so;
#   - opened again, it says everything was imported before;
#   - a new photo, imported with "Delete them from the card", is copied, and every photo whose
#     copy matches is deleted from the card.
# Captures go to OUT_DIR/e4*.png. Needs labwc, grim, tesseract, magick, wayland-scanner, cc,
# qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/e4-photo-import.sh OUT_DIR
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
    wait_for() { # COMMAND EXPECTED
        for _ in {1..50}; do [[ "$($1)" == "$2" ]] && return; sleep 0.1; done
        return 1
    }
    # OCR words on screen, one per line with their centre. Read enlarged: menu text is small.
    shot() {
        sleep 0.8
        grim "$out/$1.png"
        magick "$out/$1.png" -resize 200% -colorspace gray "$W/$1-big.png"
        tesseract "$W/$1-big.png" stdout --psm 11 tsv 2>/dev/null |
            awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int(($7 + $9 / 2) / 2) "\t" int(($8 + $10 / 2) / 2) }' \
                > "$W/$1.words"
        # Buttons: light text on the accent colour reads only once thresholded.
        magick "$out/$1.png" -resize 300% -colorspace gray -threshold 75% -negate "$W/$1-buttons.png"
        tesseract "$W/$1-buttons.png" stdout --psm 11 tsv 2>/dev/null |
            awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int(($7 + $9 / 2) / 3) "\t" int(($8 + $10 / 2) / 3) }' \
                >> "$W/$1.words"
    }
    words() { cut -f1 "$W/$1.words" | tr '\n' ' '; }
    # Click the lowest WORD on the shot (the dialog's button, below its title and labels).
    click_last() { # SHOT WORD-PREFIX
        local pos
        pos=$(awk -F '\t' -v w="$2" 'index($1, w) == 1 && $3 > y { y = $3; p = $2 " " $3 } END { print p }' \
            "$W/$1.words")
        [[ -n "$pos" ]] || fail "the screen has $2 (read: $(words "$1"))"
        pointer move $pos click
        sleep 0.6
    }
    status() {
        sleep 0.4
        grim "$out/$1.png"
        magick "$out/$1.png" -crop 1280x30+0+762 +repage -resize 300% -colorspace gray "$W/$1-status.png"
        tesseract "$W/$1-status.png" stdout --psm 7 2>/dev/null | tr -s ' \n' ' '
    }
    wait_file() { # PATH within 20 s
        for _ in {1..100}; do [[ -s "$1" ]] && return 0; sleep 0.2; done
        return 1
    }
    open_dialog() { # SHOT
        pointer move 700 500 click
        sleep 0.4
        pointer move 320 104 right-click
        shot "$1-menu"
        click_last "$1-menu" Import
        shot "$1"
    }
    h="$W/home"
    card="$h/proj/card/DCIM/100CANON"
    month="$h/Pictures/2026/06"
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h/proj" >>"$W/app.log" 2>&1 &
    app=$!
    wait_for here "$h/proj" || fail "the app opens proj"
    sleep 2

    # --- The menu and the dialog -------------------------------------------------------------
    open_dialog e4-dialog
    said=$(words e4-dialog)
    [[ "$said" == *"2 photos and videos new"* || "$said" =~ 2\ photos.*new ]] ||
        fail "the dialog counts 2 new groups (read: $said)"
    pass "MAC-E4 a folder holding DCIM has Import Photos…, and the dialog counts what is new"

    # --- Import ------------------------------------------------------------------------------
    click_last e4-dialog Import
    wait_file "$month/IMG_0002.JPG" || fail "Import copies into Pictures/2026/06 (status: $(status e4-failed))"
    sleep 1
    for f in IMG_0001.JPG IMG_0001.CR3 IMG_0002.JPG; do
        cmp -s "$card/$f" "$month/$f" || fail "$f is copied byte for byte"
    done
    [[ -z "$(find "$h/Pictures" -name '.xxpart*')" ]] || fail "no hidden part is left"
    said=$(status e4-imported)
    [[ "$said" == *"Imported 2 photos and videos"* ]] || fail "the status says so (read: $said)"
    pass "MAC-E4 Import copies the pair and the photo into a folder for their month, and says so"

    # --- Again: nothing new ------------------------------------------------------------------
    open_dialog e4-again
    said=$(words e4-again)
    [[ "$said" =~ imported\ before ]] || fail "opened again, it says it was imported before (read: $said)"
    keys escape
    pass "MAC-E4 opened again, the dialog says everything was imported before"

    # --- A new photo, and delete from the card -----------------------------------------------
    magick -size 64x48 xc:green "$card/IMG_0003.JPG"
    touch -d 2026-06-04T10:00 "$card/IMG_0003.JPG"
    cp -p "$card/IMG_0003.JPG" "$W/IMG_0003.JPG"
    open_dialog e4-delete
    said=$(words e4-delete)
    [[ "$said" =~ 1\ photo\ or\ video\ new ]] || fail "the dialog counts 1 new photo (read: $said)"
    click_last e4-delete Delete
    shot e4-delete-checked
    click_last e4-delete-checked Import
    wait_file "$month/IMG_0003.JPG" || fail "the new photo is imported (status: $(status e4-delete-failed))"
    for _ in {1..50}; do [[ -z "$(ls "$card")" ]] && break; sleep 0.2; done
    [[ -z "$(ls "$card")" ]] || fail "the card's photos are deleted (left: $(ls "$card" | tr '\n' ' '))"
    cmp -s "$W/IMG_0003.JPG" "$month/IMG_0003.JPG" || fail "the new photo's copy matches"
    [[ "$(ls "$month" | wc -l)" == 4 ]] || fail "Pictures holds 4 files (has: $(ls "$month" | tr '\n' ' '))"
    said=$(status e4-deleted)
    [[ "$said" == *"deleted from the card"* ]] || fail "the status says what was deleted (read: $said)"
    pass "MAC-E4 with Delete checked, the new photo is imported and the card's matched photos are deleted"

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
# A card a camera wrote, copied into a folder: a JPEG with its RAW, and a photo alone.
c="$h/proj/card/DCIM/100CANON"
mkdir -p "$c" "$h/proj/card/MISC"
magick -size 64x48 xc:red "$c/IMG_0001.JPG"
head -c 300000 /dev/urandom > "$c/IMG_0001.CR3"
magick -size 64x48 xc:blue "$c/IMG_0002.JPG"
touch -d 2026-06-03T09:30 "$c"/*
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
echo "PASS MAC-E4 (captures in $out)"

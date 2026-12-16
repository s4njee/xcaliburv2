#!/usr/bin/env bash
# The Gallery (2026-12-03; design/Gallery.dc.html) on a private headless labwc and private bus,
# over a fixture ~/Pictures (two JPEGs with EXIF dates, plain images, a video, a Photos
# library bundle with an original and a preview, and a viewer's thumbs folder):
#   1. "Gallery" in the sidebar shows 6 items (`Locations`: `gallery:`): the bundle's preview
#      and the thumbs folder are skipped; the newest tile shows its real thumbnail,
#   2. the Trip album narrows it to 2, its beach album to 1; Back goes up album by album,
#   3. Videos shows the one video,
#   4. Ctrl+A then Delete on the Gallery trashes nothing,
#   5. a folder's item menu "Add to Gallery" adds it: config.toml lists it and the Gallery
#      shows its photo too (7).
# Captures OUT_DIR/gallery-*.png. Needs labwc, grim, magick, tesseract, python3, wayland-scanner,
# cc, qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/gallery.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    h="$W/home"
    pics="$h/Pictures"
    keys() { "$W/keyboard" "$@"; sleep 0.5; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.4; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/gallery-failed.png" || :
        cp "$W"/app.log "$out/" 2>/dev/null
        cp "$W/xdg/config/xxplorer/config.toml" "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null | head -1 || :
    }
    wait_line() {
        for _ in {1..150}; do
            locations | grep -qE "$1" && return
            sleep 0.1
        done
        return 1
    }
    shot() {
        grim "$out/$1.png"
        magick "$out/$1.png" -negate "$W/$1-neg.png"
        for img in "$out/$1.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }'
        done > "$W/$1.words"
    }
    at() { # SHOT REGEX [MIN_X] [MAX_X]
        local r
        r=$(awk -F '\t' -v w="^$2" -v x="${3:-0}" -v X="${4:-9999}" '$1 ~ w && $2 >= x && $2 <= X { print $2, $3; exit }' "$W/$1.words")
        [[ -n "$r" ]] && echo "$r"
    }
    find_word() { # SHOT REGEX MIN_X [MAX_X]: capture until OCR finds it (3 tries)
        for _ in 1 2 3; do
            shot "$1"
            at "$1" "$2" "$3" "${4:-9999}" && return
            sleep 0.5
        done
        return 1
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h" >"$W/app.log" 2>&1 &
    app=$!
    sleep 2.5
    wait_line "^$h"$'\t' || fail "home lists ($(locations))"
    pos=$(find_word gallery-home Gallery 0 219) || fail "the sidebar has Gallery"
    ptr move $pos click
    wait_line '^gallery:'$'\t''6$' || fail "the Gallery shows 6 items ($(locations))"
    pass "the Gallery shows 6 photos and videos; library previews and thumbs are skipped"

    # d.png is the newest: the first tile of the first month, drawn from its thumbnail.
    red=""
    for _ in {1..30}; do
        grim "$W/thumb.png"
        rgb=$(magick "$W/thumb.png" -format '%[fx:int(255*p{260,340}.r)] %[fx:int(255*p{260,340}.g)] %[fx:int(255*p{260,340}.b)]' info:)
        read -r r g b <<< "$rgb"
        if (( r > 180 && g < 90 && b < 90 )); then red=1; break; fi
        sleep 0.2
    done
    [[ -n "$red" ]] || fail "the newest tile shows d.png's thumbnail (got $rgb)"
    pass "tiles show thumbnails"

    pos=$(find_word gallery-top Trip 230) || fail "the Trip album"
    ptr move $pos click
    wait_line "^gallery:$pics/Trip"$'\t''2$' || fail "Trip shows 2 ($(locations))"
    pos=$(find_word gallery-trip beach 230) || fail "the beach album inside Trip"
    ptr move $pos click
    wait_line "^gallery:$pics/Trip/beach"$'\t''1$' || fail "beach shows 1 ($(locations))"
    keys alt-left
    wait_line "^gallery:$pics/Trip"$'\t''2$' || fail "Back goes up to Trip ($(locations))"
    keys alt-left
    wait_line '^gallery:'$'\t''6$' || fail "Back again goes to the whole Gallery ($(locations))"
    pass "albums narrow the Gallery; Back goes up album by album"

    read -r vx vy < <(find_word gallery-filter '.*Videos' 230) || fail "the Videos toggle"
    ptr move "$vx" "$vy" click
    wait_line '^gallery:'$'\t''1$' || fail "Videos shows the one video ($(locations))"
    # All sits two toggles to the left (OCR reads it poorly inside its highlight).
    ptr move $((vx - 102)) "$vy" click
    wait_line '^gallery:'$'\t''6$' || fail "All shows 6 again"
    pass "Videos shows only videos"

    keys ctrl-a delete
    sleep 1
    [[ -e "$pics/d.png" && -e "$pics/Trip/b.jpg" ]] || fail "Ctrl+A, Delete on the Gallery trashed files"
    wait_line '^gallery:' || fail "still on the Gallery"
    pass "Ctrl+A then Delete on the Gallery trashes nothing"

    pos=$(find_word gallery-again Home 0 219) || fail "Home in the sidebar"
    ptr move $pos click
    wait_line "^$h"$'\t' || fail "home lists again"
    sleep 0.5
    pos=$(find_word gallery-homelist more 230) || fail "the more folder"
    ptr move $pos right-click
    sleep 0.6
    # Add to Gallery is under Tools (backlog-ui.md UI-6).
    pos=$(find_word gallery-menu 'Tools' 230) || fail "the folder menu has Tools"
    ptr move $pos click
    sleep 0.5
    pos=$(find_word gallery-tools 'Gallery' 230) || fail "the folder menu's Tools offers Add to Gallery"
    ptr move $pos click
    sleep 0.5
    grep -q "$h/more" "$W/xdg/config/xxplorer/config.toml" ||
        fail "config.toml lists the added folder ($(tr '\n' '|' < "$W/xdg/config/xxplorer/config.toml"))"
    pos=$(at gallery-homelist Gallery 0 219)
    ptr move $pos click
    wait_line '^gallery:'$'\t''7$' || fail "the Gallery shows the added folder's photo too ($(locations))"
    find_word gallery-added '.*more' 230 >/dev/null || fail "the added folder shows in the Folders strip"
    pass "Add to Gallery adds a folder: saved in config.toml and scanned"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config/xxplorer}
chmod 700 "$W/runtime"
python3 -I - "$h" <<'PY'
import os, struct, sys, time
h = sys.argv[1]
def jpeg(when):
    tiff = b"II*\0" + struct.pack("<I", 8)
    tiff += struct.pack("<H", 1) + struct.pack("<HHII", 0x8769, 4, 1, 26) + struct.pack("<I", 0)
    tiff += struct.pack("<H", 1) + struct.pack("<HHII", 0x9003, 2, 20, 44) + struct.pack("<I", 0)
    tiff += when.encode() + b"\0"
    app1 = b"Exif\0\0" + tiff
    return b"\xff\xd8\xff\xe1" + struct.pack(">H", len(app1) + 2) + app1 + b"\xff\xd9"
def put(rel, data, days_ago):
    path = os.path.join(h, rel)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f:
        f.write(data)
    t = time.time() - days_ago * 86400
    os.utime(path, (t, t))
put("Pictures/Trip/beach/a.jpg", jpeg("2024:07:15 10:00:00"), 1)
put("Pictures/Trip/b.jpg", jpeg("2024:07:16 10:00:00"), 1)
put("Pictures/family/c.jpg", b"plain", 30)
def png(w, h, rgb):
    import zlib
    raw = b"".join(b"\0" + bytes(rgb) * w for _ in range(h))
    chunk = lambda t, d: struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xffffffff)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b""))
put("Pictures/d.png", png(64, 64, (220, 40, 40)), 0)
put("Pictures/clip.mp4", b"video", 2)
put("Pictures/Photos Library.photoslibrary/originals/0/e.jpg", b"original", 40)
put("Pictures/Photos Library.photoslibrary/resources/derivatives/e_1.jpg", b"preview", 40)
put("Pictures/Viewer Library/thumbs/ab/x.jpg", b"thumb", 5)
put("more/f.jpg", b"elsewhere", 3)
PY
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
    XXPLORER_THEME=high-contrast XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 180s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS Gallery (captures in $out)"

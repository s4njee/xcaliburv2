#!/usr/bin/env bash
# Polish backlog B17 (status bar finish) on a private headless labwc and private bus; the status
# bar is read back with tesseract (light theme, enlarged):
#   1. the selection summary: "1 selected · a.txt · 2.0 KB", then for everything
#      "All 4 items selected · 2 folders, 2 files · 3.0 KB" (UI-5),
#   2. the zoom slider at its right end zooms the list to its largest rows (saved as l5, the last of six),
#   3. "Copied 1 item to clipboard" shows, then clears itself,
#   4. a move (cut, paste into a folder) leaves a "Moved 1 item" card with Undo; Undo puts
#      the file back, and the card goes away by itself.
# The low-space colour (under 5 % or 1 GiB free) needs a nearly full filesystem and is
# covered by unit tests instead. Captures OUT_DIR/b17-*.png. Needs labwc, grim, magick,
# tesseract, wayland-scanner, cc, qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/polish-b17-status.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    H="$W/home"
    keys() { "$W/keyboard" "$@"; sleep 0.5; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.4; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/b17-failed.png" || :
        cp "$W/app.log" "$W/ocr.txt" "$out/" 2>/dev/null
        exit 1
    }
    location() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null | head -1 | cut -f1 || :
    }
    expect_location() {
        for _ in {1..30}; do [[ "$(location)" == "$1" ]] && return; sleep 0.1; done
        fail "$2 (location '$(location)', expected '$1')"
    }
    # The right half of the status bar (the bottom 28 px row) as text.
    status() { # NAME
        grim "$out/b17-$1.png"
        # Up to the zoom slider's size label ("16 px", UI-7), which would throw the read off.
        magick "$out/b17-$1.png" -crop "${B17_STATUS_W:-520}x26+${B17_STATUS_X:-600}+773" +repage \
            -resize 400% -colorspace gray "$W/ocr.png"
        tesseract "$W/ocr.png" - --psm 7 2>/dev/null | tee "$W/ocr.txt"
    }
    # OCR reads "·" as "-" and loses some dots and spaces: compare without them.
    squash() { sed 's/·/-/g' | tr -d ' .'; }
    expect_status() { # NAME TEXT WHAT
        local text want
        want=$(squash <<< "$2")
        for _ in {1..10}; do
            text=$(status "$1")
            grep -qF -- "$want" <<< "$(squash <<< "$text")" && return
            sleep 0.3
        done
        fail "$3: '$2' not in '$text'"
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$H" >"$W/app.log" 2>&1 &
    sleep 3
    # Rows (100 %): a.txt y 101, b.bin 133, docs 165, into 197 (files first? names sort
    # folders first: docs 101, into 133, a.txt 165, b.bin 197).
    ptr move 300 165 click
    expect_status one "1 selected · a.txt · 2.0 KB" "one file selected"
    keys ctrl-a
    expect_status all "All 4 items selected · 2 folders, 2 files · 3.0 KB" "everything selected"
    pass "B17 the status bar sums up the selection"
    if "${B17_PROBE:-false}"; then
        echo 0 > "$W/result"
        exit
    fi

    # The zoom slider sits at the status bar's right end (96 px wide).
    ptr move "${B17_ZOOM_RIGHT_X:-1262}" 786 click
    sleep 0.5
    grim "$out/b17-zoomed.png"
    for _ in {1..30}; do grep -qP "^list \S+ .* l5 " "$W/xdg/state/xxplorer/views" 2>/dev/null && break; sleep 0.1; done
    grep -qP "^list \S+ .* l5 " "$W/xdg/state/xxplorer/views" ||
        fail "the slider's right end zooms the list to its largest rows ($(cat "$W/xdg/state/xxplorer/views" 2>/dev/null))"
    ptr move "${B17_ZOOM_LEFT_X:-1172}" 786 click
    sleep 0.5
    pass "B17 the zoom slider zooms the view"

    # Select a.txt alone (rows are back at 32 px) and copy it.
    ptr move 300 165 click
    keys ctrl-c
    expect_status copied "Copied 1 item to clipboard" "copying confirms"
    sleep 4.5
    text=$(status cleared)
    grep -qF "Copied" <<< "$text" && fail "the confirmation clears itself ('$text')"
    pass "B17 the clipboard confirmation clears itself"

    keys ctrl-x
    ptr move 300 133 click
    keys enter
    expect_location "$H/into" "into opens"
    keys ctrl-v
    for _ in {1..30}; do [[ -e "$H/into/a.txt" ]] && break; sleep 0.1; done
    [[ -e "$H/into/a.txt" && ! -e "$H/a.txt" ]] || fail "pasting moves a.txt into into"
    sleep 0.5
    grim "$out/b17-moved.png"
    magick "$out/b17-moved.png" -crop 1060x40+220+760 +repage -resize 300% -colorspace gray "$W/ocr.png"
    text=$(tesseract "$W/ocr.png" - --psm 6 2>/dev/null)
    grep -q "Moved 1 \?item" <<< "$text" && grep -q "Undo" <<< "$text" ||
        fail "the finished move's card says so and offers Undo ('$text')"
    ptr move "${B17_UNDO_X:-1151}" "${B17_UNDO_Y:-780}" click
    for _ in {1..30}; do [[ -e "$H/a.txt" ]] && break; sleep 0.1; done
    [[ -e "$H/a.txt" && ! -e "$H/into/a.txt" ]] || fail "the card's Undo puts a.txt back"
    sleep 0.3
    grim "$out/b17-undone.png"
    pass "B17 a finished move offers Undo, which puts the file back"
    sleep 8.5
    grim "$out/b17-gone.png"
    # The card (below the status bar, at the window's foot) had Undo and Dismiss buttons.
    magick "$out/b17-gone.png" -crop 1060x40+220+760 +repage -resize 300% -colorspace gray "$W/ocr.png"
    text=$(tesseract "$W/ocr.png" - --psm 6 2>/dev/null)
    grep -q "Dismiss" <<< "$text" && fail "the finished card goes away by itself ('$text')"
    pass "B17 the finished card goes away by itself"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
H="$W/home"
mkdir -p "$H/docs" "$H/into" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config/xxplorer}
chmod 700 "$W/runtime"
head -c 2048 /dev/zero | tr '\0' a > "$H/a.txt"
head -c 1000 /dev/zero > "$H/b.bin"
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
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$H" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=shadcn-light LC_ALL=C
# The design's own sizes (the default is 85 %, B13), which the coordinates below assume.
export XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 150s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS B17 (captures in $out)"

#!/usr/bin/env bash
# backlog.md V1 (the path bar takes drops and can be dragged) on a private headless labwc and
# private bus, with virtual pointer input only. The window opens in Home › deep › inner, which
# holds sub/ and a.txt:
#   1. a.txt dropped on the "deep" crumb asks, then Move here moves it into deep;
#   2. a drag held over the "Home" crumb opens Home, and let go where nothing takes it, the
#      window returns to inner;
#   3. the current crumb ("inner") dragged onto the Documents place, then Link here, links the
#      folder there: a crumb drags its folder;
#   4. the "deep" crumb dropped into the view of inner (inside it) is refused, with no menu.
# Crumbs are found with tesseract. Captures OUT_DIR/v1-*.png. Needs labwc, grim, magick,
# tesseract, wayland-scanner, cc, qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/v1-path-bar-drag.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    H="$W/home"
    keys() { "$W/keyboard" "$@"; sleep 0.5; }
    ptr() { "$W/pointer" 1280 800 "$@"; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/v1-failed.png" || :
        cp "$W"/app*.log "$out/" 2>/dev/null
        exit 1
    }
    location() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null | head -1 | cut -f1 || :
    }
    expect() {
        for _ in {1..40}; do [[ "$(location)" == "$1" ]] && return; sleep 0.1; done
        fail "$2 (location '$(location)', expected '$1')"
    }
    shot() { # NAME: a capture, and its words with their centres in screen pixels
        grim "$out/$1.png"
        magick "$out/$1.png" -resize 200% -colorspace gray "$W/$1-big.png"
        tesseract "$W/$1-big.png" stdout --psm 11 tsv 2>/dev/null |
            awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int(($7 + $9 / 2) / 2) "\t" int(($8 + $10 / 2) / 2) }' \
                > "$W/$1.words"
    }
    # Where WORD is in SHOT, between rows TOP and BOTTOM (the header's crumbs: 0 to 50).
    at() { # SHOT WORD [TOP BOTTOM]
        awk -F '\t' -v w="$2" -v top="${3:-0}" -v bottom="${4:-800}" \
            '$1 == w && $3 >= top && $3 <= bottom { print $2, $3; exit }' "$W/$1.words"
    }
    glide() {
        local x=$1 y=$2 tx=$3 ty=$4 steps=10 i
        for ((i = 1; i <= steps; i++)); do
            printf 'move %d %d wait 20 ' $((x + (tx - x) * i / steps)) $((y + (ty - y) * i / steps))
        done
    }
    drag() { ptr "$@" & dragging=$!; }
    drag_done() { wait "$dragging" 2>/dev/null || :; sleep 0.4; }
    # After a drop that asks: pick CHOICE ("Move", "Link") from the menu.
    choose() { # CHOICE SHOT
        shot "$2"
        local pos
        pos=$(at "$2" "$1" 50 800)
        [[ -n "$pos" ]] || fail "the drop asks, with $1 here ($(cut -f1 "$W/$2.words" | tr '\n' ' '))"
        # shellcheck disable=SC2086
        ptr move $pos click
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$H/deep/inner" >"$W/app.log" 2>&1 &
    app=$!
    sleep 3
    expect "$H/deep/inner" "the app opened inner"
    shot v1-start
    read -r homex homey <<< "$(at v1-start Home 0 50)"
    read -r deepx deepy <<< "$(at v1-start deep 0 50)"
    read -r innerx innery <<< "$(at v1-start inner 0 50)"
    [[ -n "$homex" && -n "$deepx" && -n "$innerx" ]] ||
        fail "the path bar reads Home › deep › inner ($(awk -F '\t' '$3 < 50 { printf "%s ", $1 }' "$W/v1-start.words"))"
    read -r docx docy <<< "$(at v1-start Documents 50 400)"
    [[ -n "$docx" ]] || fail "Places has Documents"
    # Rows: sub (y 101), then a.txt (y 133).

    # 1. a.txt onto the "deep" crumb: asked, then moved.
    # shellcheck disable=SC2046
    drag move 290 133 down $(glide 290 133 "$deepx" "$deepy") wait 300 up
    drag_done
    choose Move v1-drop-menu
    for _ in {1..30}; do [[ -e "$H/deep/a.txt" ]] && break; sleep 0.1; done
    [[ -e "$H/deep/a.txt" && ! -e "$H/deep/inner/a.txt" ]] ||
        fail "Move here moves a.txt from inner into deep"
    expect "$H/deep/inner" "the window stays in inner"
    pass "V1 a file dropped on a crumb moves there"

    # 2. sub held over "Home": it springs open; let go on the header's empty strip, it returns.
    # shellcheck disable=SC2046
    drag move 290 101 down $(glide 290 101 "$homex" "$homey") wait 1300 \
        $(glide "$homex" "$homey" 900 24) wait 200 up
    expect "$H" "holding the drag over the Home crumb opens Home"
    drag_done
    expect "$H/deep/inner" "a cancelled drag returns to inner"
    [[ -d "$H/deep/inner/sub" ]] || fail "the cancelled drag moved nothing"
    pass "V1 a drag held over a crumb springs it open, and a cancelled one comes back"

    # 3. The current crumb onto the Documents place: Link here links the folder.
    sleep 0.5
    # shellcheck disable=SC2046
    drag move "$innerx" "$innery" down $(glide "$innerx" "$innery" "$docx" "$docy") wait 300 up
    drag_done
    choose Link v1-link-menu
    for _ in {1..30}; do [[ -L "$H/Documents/inner" ]] && break; sleep 0.1; done
    [[ "$(readlink "$H/Documents/inner")" == "$H/deep/inner" ]] ||
        fail "Link here links inner into Documents ($(ls -l "$H/Documents"))"
    pass "V1 a crumb drags its folder: onto a place, Link here links it there"

    # 4. "deep" dropped into inner's own view: refused, nothing asked.
    # shellcheck disable=SC2046
    drag move "$deepx" "$deepy" down $(glide "$deepx" "$deepy" 700 500) wait 300 up
    drag_done
    shot v1-into-itself
    [[ -n "$(at v1-into-itself itself 50 800)" ]] ||
        fail "a crumb dropped inside itself says it can't ($(cut -f1 "$W/v1-into-itself.words" | tr '\n' ' '))"
    [[ -z "$(at v1-into-itself Move 50 800)" ]] || fail "nothing is asked"
    [[ -d "$H/deep/inner" && ! -e "$H/deep/inner/deep" ]] || fail "nothing moved"
    pass "V1 a crumb dropped inside its own folder is refused"
    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
H="$W/home"
mkdir -p "$H/deep/inner/sub" "$H/Documents" "$W/config" "$W/runtime" \
    "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
echo a > "$H/deep/inner/a.txt"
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
    XXPLORER_THEME=dark
# The design's own sizes (the default is 85 %, B13), which the coordinates below assume.
export XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 150s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS V1 (captures in $out)"

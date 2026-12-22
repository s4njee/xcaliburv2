#!/usr/bin/env bash
# Polish backlog B18 (cursors) on a private headless labwc and private bus, metal light theme:
#   1. a folder that takes longer than 300 ms to list shows a busy strip at the top of the view,
#      filling from the left,
#      while it loads, and the strip goes when the listing is done; a quick folder never shows
#      it. The slow folder is made slow by strace, which delays each directory read in it (and
#      only in it) by 250 ms,
#   2. while dragging a file, the cursor says what a drop would do: not-allowed over the folder
#      the file is already in, then, over another folder, the ask-menu cursor with no modifier,
#      copy with Ctrl, link with Ctrl+Shift and the plain arrow (move) with Shift; each of the
#      five cursor captures differs from the others.
# Captures OUT_DIR/b18-*.png (cursor crops in b18-cursor-*.png, enlarged). Needs labwc, grim,
# magick, strace, wayland-scanner, cc, qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/polish-b18-cursors.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    H="$W/home"
    keys() { "$W/keyboard" "$@"; sleep 0.4; }
    ptr() { "$W/pointer" 1280 800 "$@"; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/b18-failed.png" || :
        cp "$W/app.log" "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null | head -1 || :
    }
    # "r,g,b" of the pixel at X Y in IMAGE.
    px() { magick "$1" -format "%[fx:int(255*p{$2,$3}.r)],%[fx:int(255*p{$2,$3}.g)],%[fx:int(255*p{$2,$3}.b)]" info:; }
    near() { # R,G,B WANT,WANT,WANT TOLERANCE
        awk -v a="$1" -v b="$2" -v t="$3" 'BEGIN { split(a, x, ","); split(b, y, ",");
            for (i = 1; i <= 3; i++) { d = x[i] - y[i]; if (d < 0) d = -d; if (d > t) exit 1 } }'
    }
    # The strip is 2 px along the view's top edge and fills from the left, so look down a short
    # column near the view's left edge rather than at one pixel.
    STRIP_X=${B18_STRIP_X:-272} STRIP_Y=${B18_STRIP_Y:-40} STRIP_H=${B18_STRIP_H:-24}
    strip() { # IMAGE: is the busy strip showing?
        local rgb
        while read -r rgb; do
            near "$rgb" 229,72,77 30 && return 0 # metal-light's accent, as copies' bars
        done < <(magick "$1" -crop "1x$STRIP_H+$STRIP_X+$STRIP_Y" +repage -depth 8 txt:- |
            sed -n 's/.*(\([0-9]*\),\([0-9]*\),\([0-9]*\).*/\1,\2,\3/p')
        return 1
    }
    # Glide from (X, Y) to (TX, TY) in small steps, as pointer commands.
    glide() {
        local x=$1 y=$2 tx=$3 ty=$4 steps=10 i
        for ((i = 1; i <= steps; i++)); do
            printf 'move %d %d wait 20 ' $((x + (tx - x) * i / steps)) $((y + (ty - y) * i / steps))
        done
    }
    # The cursor around (700, 500), from a capture with the cursor drawn in.
    cursor() { # NAME
        grim -c "$out/b18-drag-$1.png"
        magick "$out/b18-drag-$1.png" -crop 48x48+690+490 +repage "$W/cursor-$1.png"
        magick "$W/cursor-$1.png" -scale 400% "$out/b18-cursor-$1.png"
        # A cursor is drawn there at all (the view behind it is light grey).
        dark=$(magick "$W/cursor-$1.png" -colorspace gray -format '%[fx:int(100*minima)]' info:)
        [[ "$dark" -lt 50 ]] || fail "a $1 cursor shows at the pointer (darkest $dark %)"
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    strace -f -qq -o /dev/null -P "$H/big" -e trace=getdents64 \
        -e inject=getdents64:delay_enter=250000 \
        "$cargo_target/debug/xxplorer" "$H" >"$W/app.log" 2>&1 &
    sleep 3
    # Rows: big y 101, docs 133, a.txt 165.

    # 1. The small folder: no strip at any point.
    ptr move 300 133 click
    keys enter
    for i in 1 2 3 4 5 6; do
        grim "$W/small-$i.png"
        ! strip "$W/small-$i.png" || { cp "$W/small-$i.png" "$out/b18-small.png"; fail "a small folder shows no busy strip"; }
        sleep 0.15
    done
    [[ "$(locations | cut -f1)" == "$H/docs" ]] || fail "docs opened ($(locations))"
    keys alt-up
    sleep 0.8
    # The slow folder: the strip while loading, gone after.
    ptr move 300 101 click
    keys enter
    seen=false
    for i in {1..60}; do
        grim "$W/big.png"
        loading=$(locations | cut -f2)
        if [[ "$loading" == *… ]] && strip "$W/big.png"; then
            cp "$W/big.png" "$out/b18-loading.png"
            seen=true
            break
        fi
        sleep 0.1
    done
    "$seen" || fail "a slow folder shows the busy strip while it loads ($(locations | tr '\t' ' '))"
    for _ in {1..150}; do [[ "$(locations | cut -f2)" != *… ]] && break; sleep 0.2; done
    [[ "$(locations | cut -f2)" != *… ]] || fail "the slow folder finished loading ($(locations))"
    sleep 0.3
    grim "$out/b18-loaded.png"
    ! strip "$out/b18-loaded.png" || fail "the strip goes when the listing is done"
    pass "B18 a slow folder shows a busy strip while it loads; a quick one never does"
    keys alt-up
    sleep 1.5
    [[ "$(locations | cut -f1)" == "$H" ]] || fail "back home ($(locations))"
    if "${B18_PROBE:-false}"; then
        grim -c "$out/b18-home.png"
        echo 0 > "$W/result"
        exit
    fi

    # 2. Drag a.txt: first over the empty part of its own folder, then hold it over docs until
    #    that opens (B9), then over the empty part of docs, where the modifiers are tried.
    # shellcheck disable=SC2046
    ptr move 300 165 down $(glide 300 165 700 500) wait 1500 \
        $(glide 700 500 300 133) wait 1400 $(glide 300 133 700 500) wait 9000 \
        $(glide 700 500 640 24) wait 300 up &
    dragging=$!
    sleep 1.4
    cursor not-allowed
    for _ in {1..40}; do [[ "$(locations | cut -f1)" == "$H/docs" ]] && break; sleep 0.1; done
    [[ "$(locations | cut -f1)" == "$H/docs" ]] || fail "holding the drag over docs opens it ($(locations))"
    # It stays over docs ~700 ms more, then glides out to (700, 500).
    sleep 1.4
    cursor ask
    "$W/keyboard" hold-ctrl wait 1600 release &
    sleep 1.3
    cursor copy
    wait $!
    "$W/keyboard" hold-ctrl hold-shift wait 1600 release &
    sleep 1.4
    cursor link
    wait $!
    "$W/keyboard" hold-shift wait 1600 release &
    sleep 1.3
    cursor move
    wait $!
    wait "$dragging" 2>/dev/null || :
    sleep 0.5
    names=(not-allowed ask copy link move)
    for ((i = 0; i < ${#names[@]}; i++)); do
        for ((j = i + 1; j < ${#names[@]}; j++)); do
            a=${names[i]} b=${names[j]}
            diff=$(magick compare -metric AE "$W/cursor-$a.png" "$W/cursor-$b.png" null: 2>&1 || :)
            diff=${diff%% *}
            [[ "${diff%.*}" -gt 20 ]] || fail "the $a and $b drag cursors differ (AE $diff)"
        done
    done
    [[ ! -e "$H/docs/a.txt" && -e "$H/a.txt" ]] || fail "a cancelled drag moves nothing"
    pass "B18 drag cursors: not-allowed, ask, copy (Ctrl), link (Ctrl+Shift), move (Shift)"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
H="$W/home"
mkdir -p "$H/big" "$H/docs" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
echo a > "$H/a.txt"
(cd "$H/big" && seq -f 'file-%04g.txt' 1 5000 | xargs touch)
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
    XXPLORER_THEME=metal-light XXPLORER_SCALE=100 XCURSOR_THEME=breeze_cursors XCURSOR_SIZE=24
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 150s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS B18 (captures in $out)"

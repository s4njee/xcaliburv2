#!/usr/bin/env bash
# Polish backlog B26 (motion) on a private headless labwc and private bus, with Plasma's
# animation speed 8x slower so each transition is caught part way: F9 slides the sidebar out
# (the list's header moves left through it), Ctrl+= eases the rows to the next zoom (a row moves
# down through it), and Ctrl+2 fades the icon view in (fainter part way, then full).
# Captures OUT_DIR/b26-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/polish-b26-motion.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    h="$W/home"
    keys() { "$W/keyboard" "$@"; sleep 0.4; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.4; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/b26-failed.png" || :
        cp "$W"/app*.log "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    items() { locations | head -1 | cut -f2; }
    wait_for() { # COMMAND EXPECTED
        for _ in {1..80}; do [[ "$($1)" == "$2" ]] && return; sleep 0.1; done
        return 1
    }
    shot() {
        grim "$out/$1.png"
        # The negative too: OCR misses dark text on light buttons ("Show in Folder").
        # Twice the size: 13 px text is small for OCR.
        magick "$out/$1.png" -resize 200% "$W/$1-big.png"
        magick "$W/$1-big.png" -negate "$W/$1-neg.png"
        for img in "$W/$1-big.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int(($7 + $9 / 2) / 2) "\t" int(($8 + $10 / 2) / 2) }'
        done > "$W/$1.words"
    }
    # OCR sometimes adds punctuation ("Here|"); an empty result fails `read` (bash's read of
    # an empty string would otherwise succeed and click nowhere).
    at() {
        local r
        r=$(grep -m1 -E "^$2[|.,:;!]*"$'\t' "$W/$1.words" | cut -f2,3 | tr '\t' ' ')
        [[ -n "$r" ]] && echo "$r"
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h" >"$W/app.log" 2>&1 &
    app=$!
    sleep 3
    wait_for items 8 || fail "the home folder is listed ($(items))"
    # Transitions run 8x slower here (Plasma's animation speed), so `keys`' 0.4 s pause lands
    # about a third of the way through one: the "mid" capture is taken right after it.
    where() { # SHOT WORD -> "X Y"
        local r
        r=$(at "$1" "$2") || fail "$1 shows $2"
        echo "$r"
    }

    # 1. The sidebar slides out: the list's Name header moves left through the slide.
    shot b26-sidebar-before
    keys f9
    shot b26-sidebar-mid
    sleep 1.6
    shot b26-sidebar-after
    read -r x0 _ <<< "$(where b26-sidebar-before Name)"
    read -r xm _ <<< "$(where b26-sidebar-mid Name)"
    read -r x1 _ <<< "$(where b26-sidebar-after Name)"
    (( x1 < xm && xm < x0 )) || fail "the sidebar slides out: Name at x $x0, then $xm, then $x1"
    keys f9
    sleep 1.6
    pass "B26 the sidebar slides out (the Name header at x $x0, $xm, $x1)"

    # 2. Zoom eases: the sixth file's row moves down through the change.
    shot b26-zoom-before
    keys ctrl-equal
    shot b26-zoom-mid
    sleep 1.6
    shot b26-zoom-after
    read -r _ y0 <<< "$(where b26-zoom-before file-6.txt)"
    read -r _ ym <<< "$(where b26-zoom-mid file-6.txt)"
    read -r _ y1 <<< "$(where b26-zoom-after file-6.txt)"
    (( y0 < ym && ym < y1 )) || fail "zoom eases: file-6 at y $y0, then $ym, then $y1"
    pass "B26 zoom eases between row heights (file-6 at y $y0, $ym, $y1)"

    # 3. A view switch fades in: the new view is fainter part way, then full.
    contrast() { # IMAGE: the view's spread of grey, in thousandths
        magick "$1" -crop 900x500+300+150 +repage -colorspace gray \
            -format '%[fx:int(1000*standard_deviation)]' info:
    }
    # Straight after the key, without `keys`' pause: a fade is quickest to the eye.
    "$W/keyboard" ctrl-2
    sleep 0.15
    grim "$out/b26-view-mid.png"
    sleep 1.6
    grim "$out/b26-view-after.png"
    cm=$(contrast "$out/b26-view-mid.png")
    c1=$(contrast "$out/b26-view-after.png")
    (( cm * 10 < c1 * 9 )) || fail "the icon view fades in: contrast $cm part way, $c1 after"
    pass "B26 a view switch fades in (contrast $cm part way, $c1 after)"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
for i in 1 2 3 4 5 6 7 8; do printf %s "$i" > "$h/file-$i.txt"; done
mkdir -p "$W/xdg/config/xxplorer"
printf '[appearance]\ntheme = "dark"\n' > "$W/xdg/config/xxplorer/config.toml"
# Plasma's animation speed, 8x slower than normal, so the checks see transitions half done.
printf '[KDE]\nAnimationDurationFactor=8\n' > "$W/xdg/config/kdeglobals"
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
    XXPLORER_THEME=shadcn-dark XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 180s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS B26 motion (captures in $out)"

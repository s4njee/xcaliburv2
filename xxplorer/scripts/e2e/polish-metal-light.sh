#!/usr/bin/env bash
# The metal light theme (2026-11-30, the owner's request) on a private headless labwc and
# private bus, with XXPLORER_THEME=metal-light:
#   1. the header bar is a grey gradient, lighter at the top,
#   2. the sidebar is the cool grey, the listing white,
#   3. a selected row's bar is the accent blue,
# and captures the list, icon and settings views to look at (OUT_DIR/metal-*.png).
# Needs labwc, grim, magick, wayland-scanner, cc, qdbus6 and target/debug/{xxplorer,
# spike-set-scale}.
#   scripts/e2e/polish-metal-light.sh OUT_DIR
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
        cp "$W/app.log" "$out/" 2>/dev/null
        exit 1
    }
    # "r,g,b" of the pixel at X Y in IMAGE.
    px() { magick "$1" -format "%[fx:int(255*p{$2,$3}.r)],%[fx:int(255*p{$2,$3}.g)],%[fx:int(255*p{$2,$3}.b)]" info:; }
    near() { # R,G,B WANT,WANT,WANT TOLERANCE
        awk -v a="$1" -v b="$2" -v t="$3" 'BEGIN { split(a, x, ","); split(b, y, ",");
            for (i = 1; i <= 3; i++) { d = x[i] - y[i]; if (d < 0) d = -d; if (d > t) exit 1 } }'
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$H" >"$W/app.log" 2>&1 &
    sleep 3
    ptr move 1100 600
    shot="$out/metal-list.png"
    grim "$shot"
    top=$(px "$shot" 700 2) bottom=$(px "$shot" 700 45)
    awk -v a="$top" -v b="$bottom" 'BEGIN { split(a, x, ","); split(b, y, ","); exit !(x[1] > y[1] + 8) }' ||
        fail "the header is a gradient, lighter at the top ($top over $bottom)"
    pass "metal: the header bar is a grey gradient"
    near "$(px "$shot" 110 500)" 227,229,233 4 || fail "the sidebar is cool grey ($(px "$shot" 110 500))"
    near "$(px "$shot" 700 500)" 255,255,255 2 || fail "the listing is white ($(px "$shot" 700 500))"
    pass "metal: grey sidebar, white listing"
    ptr move 300 101 click
    ptr move 1100 600
    grim "$out/metal-selected.png"
    near "$(px "$out/metal-selected.png" 229 101)" 37,99,196 20 ||
        fail "a selected row's bar is the accent blue ($(px "$out/metal-selected.png" 229 101))"
    pass "metal: selections in the accent colour"
    keys ctrl-2
    sleep 0.8
    grim "$out/metal-icons.png"
    keys ctrl-1
    keys ctrl-shift-comma
    sleep 0.6
    grim "$out/metal-settings.png"
    keys escape
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
H="$W/home"
mkdir -p "$H/Documents" "$H/Projects" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config/xxplorer}
printf '[appearance]\naccent = "theme"\n' > "$W/xdg/config/xxplorer/config.toml"
chmod 700 "$W/runtime"
echo notes > "$H/notes.txt"
magick -size 640x480 gradient:steelblue-orange "$H/photo.png"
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
    XXPLORER_THEME=metal-light XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 90s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS metal light (captures in $out)"

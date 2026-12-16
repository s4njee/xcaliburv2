#!/usr/bin/env bash
# Custom accent colours (2026-11-30, the owner's request) on a private headless labwc and private
# bus, in the metal light theme:
#   1. clicking the red swatch in Settings → Appearance turns a selected row's bar red, and
#      saves accent = "#e5484d",
#   2. typing a colour code (#c1a3b2) applies it,
#   3. choosing Theme in the accent select goes back to the theme's blue.
# Captures OUT_DIR/accent-*.png. Needs labwc, grim, magick, wayland-scanner, cc, qdbus6 and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/polish-accent-colours.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    H="$W/home"
    C="$W/xdg/config/xxplorer/config.toml"
    keys() { "$W/keyboard" "$@"; sleep 0.4; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.4; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/accent-failed.png" || :
        cp "$W/app.log" "$C" "$out/" 2>/dev/null
        exit 1
    }
    # The selected first row's bar (x 229, y 101), once the dialog is closed.
    bar() {
        grim "$W/now.png"
        magick "$W/now.png" -format '%[fx:int(255*p{229,101}.r)],%[fx:int(255*p{229,101}.g)],%[fx:int(255*p{229,101}.b)]' info:
    }
    expect_bar() { # R,G,B WHAT
        local got
        for _ in {1..20}; do
            got=$(bar)
            awk -v a="$got" -v b="$1" 'BEGIN { split(a, x, ","); split(b, y, ",");
                for (i = 1; i <= 3; i++) { d = x[i] - y[i]; if (d < 0) d = -d; if (d > 24) exit 1 } }' && return
            sleep 0.1
        done
        fail "$2 (bar $got, expected about $1)"
    }
    settings() { keys ctrl-shift-comma; sleep 0.5; }
    close() { ptr move "${ACCENT_CLOSE_X:-1035}" "${ACCENT_CLOSE_Y:-104}" click; sleep 0.4; }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$H" >"$W/app.log" 2>&1 &
    sleep 3
    ptr move 300 101 click
    ptr move 1100 600
    expect_bar 37,99,196 "metal light's own accent is blue"
    settings
    grim "$out/accent-settings.png"
    if "${ACCENT_PROBE:-false}"; then
        echo 0 > "$W/result"
        exit
    fi
    # Swatches: Blue, Purple, Pink, Red, … 26 px apart.
    ptr move "${ACCENT_RED_X:-673}" "${ACCENT_SWATCH_Y:-475}" click
    grim "$out/accent-red.png"
    close
    expect_bar 229,72,77 "the red swatch makes the accent red"
    grep -q '^accent = "#e5484d"$' "$C" || fail "the red accent is saved ($(tr '\n' '|' < "$C"))"
    pass "accent: a swatch sets the accent colour, and is saved"

    settings
    ptr move "${ACCENT_HEX_X:-845}" "${ACCENT_SWATCH_Y:-475}" click
    keys ctrl-a
    keys shift-3 c 1 a 3 b 2
    grim "$out/accent-typed.png"
    close
    expect_bar 193,163,178 "a typed colour code applies"
    pass "accent: a typed colour code sets the accent"

    settings
    ptr move "${ACCENT_SELECT_X:-811}" "${ACCENT_SELECT_Y:-431}" click
    sleep 0.3
    ptr move "${ACCENT_SELECT_X:-811}" "${ACCENT_THEME_Y:-510}" click
    close
    expect_bar 37,99,196 "Theme goes back to the theme's own blue"
    pass "accent: Theme goes back to the theme's colour"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
H="$W/home"
mkdir -p "$H/Documents" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config/xxplorer}
chmod 700 "$W/runtime"
echo notes > "$H/notes.txt"
# The default is red, which this picks.
printf '[appearance]\naccent = "theme"\n' > "$W/xdg/config/xxplorer/config.toml"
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
echo "PASS accent colours (captures in $out)"

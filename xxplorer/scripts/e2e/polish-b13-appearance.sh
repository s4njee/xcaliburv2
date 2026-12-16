#!/usr/bin/env bash
# Polish backlog B13 (follow Plasma's appearance) on a private headless labwc and private bus,
# with a fixture kdeglobals in a private XDG_CONFIG_HOME, a fake desktop portal for the
# light/dark preference, and XXPLORER_THEME unset:
#   1. the colour scheme's selection colour (red) is the accent: the active sidebar row's bar,
#   2. switching the portal's colour scheme to light repaints the window without a restart,
#   3. an AccentColor written to kdeglobals (green) applies live,
#   4. Settings → Appearance → Accent colour → Theme goes back to the theme's own colours and
#      is saved to config.toml.
# Captures OUT_DIR/b13-*.png. Needs labwc, grim, magick, wayland-scanner, cc, qdbus6 and
# target/debug/{xxplorer,spike-set-scale} and target/debug/examples/fake_portal.
#   scripts/e2e/polish-b13-appearance.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    H="$W/home"
    K="$W/xdg/config/kdeglobals"
    C="$W/xdg/config/xxplorer/config.toml"
    keys() { "$W/keyboard" "$@"; sleep 0.5; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.6; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/b13-failed.png" || :
        cp "$W/app.log" "$W/portal.log" "$C" "$out/" 2>/dev/null
        exit 1
    }
    capture() { grim "$W/now.png"; }
    # The active sidebar row (Home) has a 2 px bar on its left edge.
    bar() { magick "$W/now.png" -format '%[fx:int(255*p{9,160}.r)],%[fx:int(255*p{9,160}.g)],%[fx:int(255*p{9,160}.b)]' info:; }
    shade() { magick "$W/now.png" -crop 40x40+700+500 +repage -colorspace gray -format '%[fx:mean]' info:; }
    # Wait for the bar to be near R,G,B (each channel within 24).
    expect_bar() { # R,G,B WHAT
        local want=$1 got
        for _ in {1..30}; do
            capture
            got=$(bar)
            awk -v a="$got" -v b="$want" 'BEGIN { split(a, x, ","); split(b, y, ",");
                for (i = 1; i <= 3; i++) { d = x[i] - y[i]; if (d < 0) d = -d; if (d > 24) exit 1 } }' &&
                return
            sleep 0.1
        done
        fail "$2 (bar $got, expected about $want)"
    }
    expect_shade() { # OP LEVEL WHAT
        local s
        for _ in {1..30}; do
            capture
            s=$(shade)
            awk -v s="$s" -v l="$2" -v op="$1" 'BEGIN { exit !(op == ">" ? s > l : s < l) }' && return
            sleep 0.1
        done
        fail "$3 (background $s)"
    }
    mkfifo "$W/portal.in"
    "$cargo_target/debug/examples/fake_portal" < "$W/portal.in" > "$W/portal.log" 2>&1 &
    exec 3> "$W/portal.in"
    for _ in {1..30}; do grep -q ready "$W/portal.log" && break; sleep 0.1; done
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$H" >"$W/app.log" 2>&1 &
    sleep 3
    grim "$out/b13-start.png"
    expect_shade "<" 0.15 "the portal's dark preference applies at startup"
    # Dark marks its selections in grey, so the accent's bar is looked for in Light.

    echo light >&3
    expect_shade ">" 0.85 "switching the portal to light repaints the window"
    expect_bar 200,40,40 "the colour scheme's selection colour is the accent"
    pass "B13 Plasma's selection colour is the accent"
    grim "$out/b13-light.png"
    pass "B13 a light/dark switch applies without a restart"

    # System Settings picks an accent colour: KConfig replaces the file.
    printf '[Colors:Selection]\nBackgroundNormal=200,40,40\n\n[General]\nAccentColor=40,160,60\n' > "$K.new"
    mv "$K.new" "$K"
    expect_bar 40,160,60 "an AccentColor written to kdeglobals applies live"
    pass "B13 accent colour changes in kdeglobals apply live"

    keys ctrl-shift-comma
    sleep 0.6
    grim "$out/b13-settings.png"
    if "${B13_PROBE:-false}"; then
        echo 0 > "$W/result"
        exit
    fi
    ptr move "${B13_ACCENT_X:-811}" "${B13_ACCENT_Y:-431}" click
    sleep 0.4
    grim "$out/b13-accent-open.png"
    ptr move "${B13_ACCENT_X:-811}" "${B13_THEME_Y:-510}" click
    sleep 0.5
    keys escape
    # The theme's own bar: metal light (System's light theme) selects in its own blue.
    expect_bar 37,99,196 "choosing the theme's accent goes back to its own colours"
    grep -q '^accent = "theme"$' "$C" || fail "the accent choice is saved ($(tr '\n' '|' < "$C" 2>/dev/null))"
    pass "B13 the accent can be switched back to the theme's, and is saved"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
H="$W/home"
mkdir -p "$H/folder" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,sysconfig} "$W/xdg/config/xxplorer"
chmod 700 "$W/runtime"
echo a > "$H/a.txt"
printf '[Colors:Selection]\nBackgroundNormal=200,40,40\n' > "$W/xdg/config/kdeglobals"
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
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" XDG_CONFIG_DIRS="$W/xdg/sysconfig" \
    HOME="$H" W WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman \
    XDG_CURRENT_DESKTOP=labwc
# The design's own sizes (the default is 85 %, B13), which the coordinates below assume.
export XXPLORER_SCALE=100
# Follow the desktop; Blackbird with a red accent is the default.
mkdir -p "$W/xdg/config/xxplorer"
printf '[appearance]\ntheme = "system"\naccent = "plasma"\n' > "$W/xdg/config/xxplorer/config.toml"
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE XXPLORER_THEME
printf -v startup '%q --nested %q' "$0" "$out"
timeout 90s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS B13 (captures in $out)"

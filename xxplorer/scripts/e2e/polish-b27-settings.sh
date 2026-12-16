#!/usr/bin/env bash
# Polish backlog B27 (settings pane, Appearance) on a private headless labwc and private bus,
# with a fixture config.toml in a private XDG_CONFIG_HOME and XXPLORER_THEME unset:
#   1. the theme saved in config.toml applies at startup (dark),
#   2. Ctrl+Shift+, opens Settings; picking Light repaints every open window at once and is
#      saved to config.toml with the owner's comment kept,
#   3. a hand edit of config.toml applies live (high contrast),
#   4. with a broken config.toml, a pick still applies but the file is left as it is.
# Two windows of one process: `a` fills the screen, `b` sits on top of its right part.
# Captures OUT_DIR/b27-*.png. Needs labwc, grim, magick, wayland-scanner, cc, qdbus6 and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/polish-b27-settings.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    H="$W/home"
    C="$W/xdg/config/xxplorer/config.toml"
    keys() { "$W/keyboard" "$@"; sleep 0.5; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.6; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/b27-failed.png" || :
        cp "$W/app.log" "$C" "$out/" 2>/dev/null
        exit 1
    }
    # Mean brightness of a 40 px square at X Y of a fresh capture.
    shade() {
        grim "$W/now.png"
        magick "$W/now.png" -crop "40x40+$1+$2" +repage -colorspace gray -format '%[fx:mean]' info:
    }
    # Wait until both windows' listings are lighter (>) or darker (<) than LEVEL. Window b
    # holds the settings dialog, whose scrim dims a light window to about half.
    expect_shade() { # OP LEVEL WHAT
        local a b
        for _ in {1..30}; do
            a=$(shade 260 600)
            b=$(shade 1200 700)
            awk -v a="$a" -v b="$b" -v l="$2" -v op="$1" \
                'BEGIN { exit !(op == ">" ? a > l && b > l * 0.55 : a < l && b < l) }' && return
            sleep 0.1
        done
        fail "$3 (window a $a, window b $b)"
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$H/a" >"$W/app.log" 2>&1 &
    sleep 3
    # A second launch opens a window in the running process.
    "$cargo_target/debug/xxplorer" --new-window "$H/b" >>"$W/app.log" 2>&1 || :
    sleep 2
    grim "$out/b27-start.png"
    expect_shade "<" 0.15 "config.toml's dark theme applies at startup"
    pass "B27 the saved theme applies at startup"

    keys ctrl-shift-comma
    sleep 0.6
    grim "$out/b27-settings.png"
    if "${B27_PROBE:-false}"; then
        "$W/titles" > "$out/titles.txt" || :
        cp "$W/app.log" "$out/"
        echo 0 > "$W/result"
        exit
    fi
    # Open the Theme select (window b's dialog) and pick Light, the fifth option.
    ptr move "${B27_SELECT_X:-1011}" "${B27_SELECT_Y:-222}" click
    sleep 0.4
    grim "$out/b27-select-open.png"
    ptr move "${B27_SELECT_X:-1011}" "${B27_LIGHT_Y:-373}" click
    expect_shade ">" 0.85 "picking Light repaints both windows"
    grim "$out/b27-light.png"
    grep -q '^theme = "light" # picked by hand$' "$C" ||
        fail "Light is saved, keeping the comment ($(tr '\n' '|' < "$C"))"
    grep -q '^# my settings$' "$C" || fail "the file's own comment is kept"
    pass "B27 picking a theme applies to every window at once and is saved"

    # A hand edit applies live; the open pane follows.
    sed -i 's/^theme = .*/theme = "high-contrast"/' "$C"
    expect_shade "<" 0.02 "a hand edit to high contrast applies live"
    grim "$out/b27-hand-edit.png"
    pass "B27 hand edits to config.toml apply without a restart"

    # A broken file: the current theme stays, a pick applies but doesn't overwrite the file.
    printf '[appearance\ntheme = "light"\n' > "$C"
    sleep 1
    expect_shade "<" 0.02 "a broken file keeps the theme in effect"
    ptr move "${B27_SELECT_X:-1011}" "${B27_HC_Y:-217}" click
    sleep 0.4
    grim "$out/b27-hc-open.png"
    ptr move "${B27_SELECT_X:-1011}" "${B27_DARK_Y:-360}" click
    sleep 1
    grim "$out/b27-broken.png"
    a=$(shade 260 600)
    awk -v a="$a" 'BEGIN { exit !(a > 0.02 && a < 0.15) }' ||
        fail "picking Dark with a broken file still applies it ($a)"
    [[ "$(cat "$C")" == $'[appearance\ntheme = "light"' ]] ||
        fail "a broken config.toml is not overwritten"
    pass "B27 a broken config.toml is never overwritten"
    keys escape
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
H="$W/home"
mkdir -p "$H/a" "$H/b" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data} "$W/xdg/config/xxplorer"
chmod 700 "$W/runtime"
for i in 1 2 3; do echo "$i" > "$H/a/file$i.txt"; echo "$i" > "$H/b/file$i.txt"; done
printf '# my settings\n[appearance]\ntheme = "dark" # picked by hand\n' \
    > "$W/xdg/config/xxplorer/config.toml"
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
build titles toplevel-titles.c wlr-foreign-toplevel-management-unstable-v1.xml toplevel -lwayland-client
cat > "$W/config/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="dev.xxplorer.Xxplorer" title="a — xxplorer"><action name="Maximize"/></windowRule>
    <windowRule identifier="dev.xxplorer.Xxplorer" title="b — xxplorer">
      <action name="ResizeTo" width="880" height="700"/><action name="MoveTo" x="400" y="100"/>
    </windowRule>
  </windowRules>
</labwc_config>
XML
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$W/xdg/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$H" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc
# The design's own sizes (the default is 85 %, B13), which the coordinates below assume.
export XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE XXPLORER_THEME
printf -v startup '%q --nested %q' "$0" "$out"
timeout 90s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS B27 (captures in $out)"

#!/usr/bin/env bash
# Application icons in a file's Open with ▸ submenu, on a private headless labwc and private bus.
# The system's apps and icon themes (/usr/share) are visible, plus two fixture apps for
# text/plain whose icons are flat colours no theme uses:
#   Magenta: Icon= an absolute path to a magenta PNG (the default app, so listed first),
#   Cyan:    Icon=xx-e2e-cyan, a cyan PNG in the user's hicolor theme.
# Checks that both colours are drawn once the submenu is open, and not before.
# Captures OUT_DIR/open-with-{menu,submenu}.png. Needs labwc, grim, magick, wayland-scanner, cc
# and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/open-with-icons.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    H="$W/home"
    keys() { "$W/keyboard" "$@"; sleep 0.4; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.4; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/open-with-failed.png" || :
        cp "$W/app.log" "$out/" 2>/dev/null
        exit 1
    }
    # Pixels within 10% of COLOUR in IMAGE.
    count() {
        magick "$1" -fuzz 10% -fill black +opaque "$2" -fill white -opaque "$2" \
            -format '%[fx:int(mean*w*h)]' info:
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$H" >"$W/app.log" 2>&1 &
    sleep 3
    # The only row: a.txt at y 101.
    ptr move 300 101 right-click
    sleep 0.3
    grim "$out/open-with-menu.png"
    # The menu opens on Open; Down moves to Open with, and Right opens its submenu.
    keys down right
    sleep 0.5
    grim "$out/open-with-submenu.png"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    before_m=$(count "$out/open-with-menu.png" '#ff00ff')
    before_c=$(count "$out/open-with-menu.png" '#00ffff')
    m=$(count "$out/open-with-submenu.png" '#ff00ff')
    c=$(count "$out/open-with-submenu.png" '#00ffff')
    ((before_m < 20 && before_c < 20)) ||
        fail "no fixture colours before the submenu opens (magenta $before_m, cyan $before_c px)"
    ((m >= 100)) || fail "Magenta's icon (absolute Icon= path) is drawn ($m px)"
    pass "Magenta's icon (absolute Icon= path) is drawn ($m px)"
    ((c >= 100)) || fail "Cyan's icon (hicolor theme name) is drawn ($c px)"
    pass "Cyan's icon (hicolor theme name) is drawn ($c px)"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
H="$W/home"
apps="$W/xdg/data/applications"
mkdir -p "$H" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,config} "$apps" \
    "$W/xdg/data/icons/hicolor/48x48/apps"
chmod 700 "$W/runtime"
echo a > "$H/a.txt"
magick -size 48x48 xc:'#ff00ff' "$W/magenta.png"
magick -size 48x48 xc:'#00ffff' "$W/xdg/data/icons/hicolor/48x48/apps/xx-e2e-cyan.png"
printf '[Desktop Entry]\nType=Application\nName=Magenta\nExec=true %%F\nIcon=%s\nMimeType=text/plain;\n' \
    "$W/magenta.png" > "$apps/xx-e2e-magenta.desktop"
printf '[Desktop Entry]\nType=Application\nName=Cyan\nExec=true %%F\nIcon=xx-e2e-cyan\nMimeType=text/plain;\n' \
    > "$apps/xx-e2e-cyan.desktop"
printf '[Default Applications]\ntext/plain=xx-e2e-magenta.desktop\n[Added Associations]\ntext/plain=xx-e2e-cyan.desktop;\n' \
    > "$W/xdg/config/mimeapps.list"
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
    XDG_DATA_HOME="$W/xdg/data" XDG_DATA_DIRS="/usr/local/share:/usr/share" \
    XDG_CONFIG_HOME="$W/xdg/config" HOME="$H" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=high-contrast XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 120s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS Open with icons (captures in $out)"

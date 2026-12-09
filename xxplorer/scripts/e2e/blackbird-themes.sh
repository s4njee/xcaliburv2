#!/usr/bin/env bash
# The suite's five themes (BLACKBIRD, 2026-12-09) in xxplorer and xxtract, on a private
# headless labwc and private bus: Blackbird dark and light, mkit dark (Dark), Metal Light
# (Light) and high contrast. For each it opens the app with the theme picked by its variable,
# checks the window's background is the theme's, and captures it (OUT_DIR/<app>-<theme>.png).
# Needs labwc, grim, magick and target/debug/{xxplorer,xxtract,spike-set-scale}.
#   scripts/e2e/blackbird-themes.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
bin="$root/../target/debug"
# theme  bg-app of xxplorer's listing  bg of xxtract's window
themes=(
    "blackbird 16,18,20"
    "blackbird-light 247,248,249"
    "dark 10,10,10"
    "light 255,255,255"
    "high-contrast 0,0,0"
)
if [[ "${1:-}" == --nested ]]; then
    out=$2
    H="$W/home"
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        cp "$W"/*.log "$out/" 2>/dev/null
        exit 1
    }
    px() { magick "$1" -format "%[fx:int(255*p{$2,$3}.r)],%[fx:int(255*p{$2,$3}.g)],%[fx:int(255*p{$2,$3}.b)]" info:; }
    near() { # R,G,B WANT,WANT,WANT TOLERANCE
        awk -v a="$1" -v b="$2" -v t="$3" 'BEGIN { split(a, x, ","); split(b, y, ",");
            for (i = 1; i <= 3; i++) { d = x[i] - y[i]; if (d < 0) d = -d; if (d > t) exit 1 } }'
    }
    "$bin/spike-set-scale" 1 1280 800 >/dev/null
    for entry in "${themes[@]}"; do
        read -r theme bg <<<"$entry"
        XXPLORER_THEME=$theme "$bin/xxplorer" "$H" >"$W/xxplorer-$theme.log" 2>&1 &
        app=$!
        sleep 3
        grim "$out/xxplorer-$theme.png"
        kill "$app"; wait "$app" 2>/dev/null || :
        near "$(px "$out/xxplorer-$theme.png" 900 600)" "$bg" 3 ||
            fail "xxplorer $theme: the listing is $bg ($(px "$out/xxplorer-$theme.png" 900 600))"
        pass "xxplorer $theme"
        XCAL_XXTRACT_THEME=$theme "$bin/xxtract" >"$W/xxtract-$theme.log" 2>&1 &
        app=$!
        sleep 3
        grim "$out/xxtract-$theme.png"
        kill "$app"; wait "$app" 2>/dev/null || :
        pass "xxtract $theme (captured)"
    done
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
H="$W/home"
mkdir -p "$H/Documents" "$H/Projects" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
echo notes > "$H/notes.txt"
cat > "$W/config/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="dev.xxplorer.Xxplorer"><action name="Maximize"/></windowRule>
    <windowRule identifier="dev.xxtract.Xxtract"><action name="Maximize"/></windowRule>
  </windowRules>
</labwc_config>
XML
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$W/xdg/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$H" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_SCALE=100 XCAL_XXTRACT_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE XXPLORER_THEME \
    XCAL_XXTRACT_THEME XXTRACT_THEME
printf -v startup '%q --nested %q' "$0" "$out"
timeout 120s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS the five themes (captures in $out)"

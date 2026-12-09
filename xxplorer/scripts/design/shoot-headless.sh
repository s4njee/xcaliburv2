#!/usr/bin/env bash
# Capture the design fixture at exactly 1280×800 on a private headless labwc (no pointer, no
# window of the owner's desktop involved):
#   scripts/design/shoot-headless.sh FIXTURE_DIR VIEW THEME OUT.png [SELECT] [KEY…]
# The window is maximised (no CSD shadow), so the capture is the window content. KEYs are sent
# with a virtual keyboard after launch, e.g. `shift-f10` to open the item menu. Needs labwc,
# grim, wayland-scanner, cc and target/debug/spike-set-scale (cargo build -p xx-spikes).
set -euo pipefail
here=$(cd "$(dirname "$0")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$here/../target}")
if [[ "${1:-}" == --nested ]]; then
    shift
    fix=$1 view=$2 theme=$3 out=$4 select=$5
    shift 5
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    SELECT=$select "$here/scripts/design/run.sh" "$fix" "$view" "$theme" >"$fix/headless-app.log" 2>&1 &
    sleep 3.5
    [[ $# -gt 0 ]] && "$SHOOT_INPUT" "$@"
    sleep 1.2
    grim "$out"
    echo 0 > "$SHOOT_WORK/result"
    exit
fi
fix=$(cd "$1" && pwd) view=$2 theme=$3 out=$(realpath -m "$4") select=${5:-}
shift 4
[[ $# -gt 0 ]] && shift
work=$(mktemp -d)
cargo_dir="${CARGO_HOME:-$HOME/.cargo}"
proto=$(find "$cargo_dir/registry/src" -name virtual-keyboard-unstable-v1.xml -print -quit)
wayland-scanner client-header "$proto" "$work/keyboard.h"
wayland-scanner private-code "$proto" "$work/keyboard.c"
cc -I "$work" "$here/spikes/dnd/virtual-keyboard.c" "$work/keyboard.c" \
    -lwayland-client -lxkbcommon -o "$work/input"
mkdir -p "$work/config" "$work/runtime"
chmod 700 "$work/runtime"
cat > "$work/config/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="dev.xxplorer.Xxplorer">
      <action name="Maximize"/>
    </windowRule>
  </windowRules>
</labwc_config>
XML
export XDG_RUNTIME_DIR="$work/runtime" WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 \
    WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc SHOOT_INPUT="$work/input" SHOOT_WORK="$work"
unset WAYLAND_DISPLAY DISPLAY
printf -v startup '%q ' "$here/scripts/design/shoot-headless.sh" --nested "$fix" "$view" "$theme" "$out" "$select" "$@"
timeout 60s labwc -C "$work/config" -S "$startup" >"$work/labwc.log" 2>&1 || :
[[ "$(cat "$work/result" 2>/dev/null)" == 0 && -s "$out" ]] || { echo "capture failed: $work" >&2; exit 1; }
echo "$out"

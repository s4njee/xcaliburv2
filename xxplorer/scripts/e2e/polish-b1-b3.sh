#!/usr/bin/env bash
# Polish backlog B1–B3 on a private headless labwc (virtual keyboard and pointer only; nothing
# on the owner's desktop is touched):
#   B1 the window title follows the focused folder,
#   B3 mouse thumb buttons go back (over the listing) and forward (over the shared toolbar),
#   B2 a tooltip appears below the Back button after the hover delay (OUT_DIR/b2-tooltip.png).
# Needs labwc, grim, wayland-scanner, cc, and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/polish-b1-b3.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    keys() { "$W/keyboard" "$@"; sleep 0.6; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.6; }
    title() { "$W/titles" | awk -F '\t' '$1 == "dev.xxplorer.Xxplorer" { print $2 }'; }
    expect() {
        local want=$1 got
        for _ in {1..20}; do
            got=$(title)
            [[ "$got" == "$want" ]] && return
            sleep 0.1
        done
        echo "FAIL $2: title is '$got', expected '$want'" | tee -a "$W/report"
        exit 1
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$W/files" >"$W/app.log" 2>&1 &
    sleep 3
    expect "files — xxplorer" "initial title"
    echo "PASS B1 title names the opened folder" >> "$W/report"
    keys f o l
    keys enter
    expect "folder — xxplorer" "after opening a folder"
    echo "PASS B1 title follows navigation" >> "$W/report"
    ptr move 640 400 back
    expect "files — xxplorer" "thumb Back over the listing"
    echo "PASS B3 Back button over the listing" >> "$W/report"
    ptr move 700 24 forward
    expect "folder — xxplorer" "thumb Forward over the toolbar"
    echo "PASS B3 Forward button over the shared toolbar" >> "$W/report"
    # Back is the first header button after the 220 px sidebar.
    ptr move 245 20 wait 100 move 247 22 wait 100 move 249 24 wait 1500
    grim "$out/b2-tooltip.png"
    # shadcn dark draws the tooltip as a light pill on the dark header; nothing is there without it.
    fill=$(magick "$out/b2-tooltip.png" -crop 60x14+262+36 -colorspace gray -format '%[fx:mean]' info:)
    if awk -v f="$fill" 'BEGIN { exit !(f > 0.6) }'; then
        echo "PASS B2 Back shows its tooltip after the hover delay" >> "$W/report"
    else
        echo "FAIL B2 no tooltip under Back (mean $fill)" >> "$W/report"
        exit 1
    fi
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
mkdir -p "$W/files/folder" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
echo hi > "$W/files/a.txt"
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
    <windowRule identifier="dev.xxplorer.Xxplorer"><action name="Maximize"/></windowRule>
  </windowRules>
</labwc_config>
XML
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$W/xdg/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=shadcn-dark XXPLORER_MULTI_INSTANCE=1
# The design's own sizes (the default is 90 %, B13), which the coordinates below assume.
export XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1
printf -v startup '%q --nested %q' "$0" "$out"
timeout 60s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS B1–B3 (tooltip capture: $out/b2-tooltip.png)"

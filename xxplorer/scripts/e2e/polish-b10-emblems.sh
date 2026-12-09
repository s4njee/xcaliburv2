#!/usr/bin/env bash
# Polish backlog B10 (hidden files and emblems) on a private headless labwc and private bus:
#   - with hidden files shown (Ctrl+H), a dotfile and a name listed in `.hidden` are drawn at
#     reduced opacity,
#   - a symbolic link, an unreadable folder and an unreadable file carry emblems on their icons,
#     in the list and icon views (OUT_DIR/b10-list.png, OUT_DIR/b10-icons.png),
#   - mount points carry the drive emblem: `/` is listed read-only, where /proc and /sys are
#     mounts on every Linux system (OUT_DIR/b10-root.png).
# Each check compares the icon's pixels with a plain file's.
# Needs labwc, grim, magick, wayland-scanner, cc, qdbus6 and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/polish-b10-emblems.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    H="$W/home"
    keys() { "$W/keyboard" "$@"; sleep 0.6; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        cp "$W/app.log" "$out/" 2>/dev/null
        exit 1
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$H/files" >"$W/app.log" 2>&1 &
    sleep 3
    keys ctrl-h
    sleep 0.5
    grim "$out/b10-list.png"
    keys ctrl-2
    sleep 0.8
    grim "$out/b10-icons.png"
    keys ctrl-1
    keys ctrl-l
    keys slash enter
    sleep 1.5
    grim "$out/b10-root.png"
    "${B10_PROBE:-false}" && { echo 0 > "$W/result"; exit; }

    # List rows (32 px, first at y 101): locked .dot .hidden a.txt link-to-a listed plain secret.
    # The 16 px icon sits at x 241-257; a 26 px square around it catches the badge too.
    icon_at() { magick "$1" -crop "26x26+236+$(($2 - 13))" +repage "$W/$3.png"; }
    differs() { magick compare -metric AE -fuzz 10% "$W/$1.png" "$W/$2.png" null: 2>&1 | cut -d' ' -f1 || :; }
    mean() { magick "$W/$1.png" -colorspace gray -format '%[fx:mean]' info:; }
    list="$out/b10-list.png"
    icon_at "$list" 197 a; icon_at "$list" 229 link; icon_at "$list" 261 listed
    icon_at "$list" 293 plain; icon_at "$list" 325 secret
    awk -v d="$(differs plain secret)" 'BEGIN { exit !(d > 8) }' ||
        fail "the unreadable file carries an emblem ($(differs plain secret) px differ)"
    awk -v d="$(differs a link)" 'BEGIN { exit !(d > 8) }' ||
        fail "the link carries an emblem ($(differs a link) px differ)"
    pass "B10 links and unreadable items carry emblems in the list view"
    awk -v h="$(mean listed)" -v p="$(mean plain)" 'BEGIN { exit !(h < p * 0.8) }' ||
        fail "a name listed in .hidden is drawn translucent ($(mean listed) vs $(mean plain))"
    pass "B10 hidden items are drawn translucent when shown"

    # Icon view tiles (129 px apart, first icon centred at x 296): the badge sits at the
    # bottom-right of the 64 px glyph.
    corner() { magick "$out/b10-icons.png" -crop "28x28+$(($2 + 14))+112" +repage "$W/$1.png"; }
    corner a 668; corner link 797; corner plain 1055; corner secret 1184
    awk -v l="$(mean link)" -v a="$(mean a)" 'BEGIN { exit !(l > a + 0.05) }' ||
        fail "the icon view's link tile has an emblem ($(mean link) vs $(mean a))"
    awk -v s="$(mean secret)" -v p="$(mean plain)" 'BEGIN { exit !(s > p + 0.05) }' ||
        fail "the icon view's unreadable tile has an emblem ($(mean secret) vs $(mean plain))"
    pass "B10 emblems sit on the icon view's tiles too"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'chmod -R u+rwx "$W" 2>/dev/null; rm -rf "$W"' EXIT
F="$W/home/files"
mkdir -p "$F/locked" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
echo a > "$F/a.txt"
echo dot > "$F/.dot"
echo listed > "$F/listed"
echo plain > "$F/plain"
printf 'listed\n' > "$F/.hidden"
echo secret > "$F/secret"
ln -s a.txt "$F/link-to-a"
chmod 000 "$F/locked" "$F/secret"
reg="${CARGO_HOME:-$HOME/.cargo}/registry/src"
build() { # NAME SOURCE PROTOCOL HEADER LIBS...
    local name=$1 source=$2 xml header=$4
    xml=$(find "$reg" -name "$3" -print -quit)
    wayland-scanner client-header "$xml" "$W/$header.h"
    wayland-scanner private-code "$xml" "$W/$header.c"
    cc -I "$W" "$root/spikes/dnd/$source" "$W/$header.c" "${@:5}" -o "$W/$name"
}
build keyboard virtual-keyboard.c virtual-keyboard-unstable-v1.xml keyboard -lwayland-client -lxkbcommon
cat > "$W/config/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="dev.xxplorer.Xxplorer"><action name="Maximize"/></windowRule>
  </windowRules>
</labwc_config>
XML
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$W/xdg/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$W/home" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=shadcn-dark
# The design's own sizes (the default is 90 %, B13), which the coordinates below assume.
export XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 90s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS B10 (captures in $out)"

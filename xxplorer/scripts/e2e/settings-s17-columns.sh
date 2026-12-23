#!/usr/bin/env bash
# S17 (columns for new folders) on a private headless labwc and private bus: Settings ▸ View ▸
# New folders lists the chosen columns in order and the header menu's others to tick.
#   1. Dragging Kind onto Date modified puts it first; config.toml follows.
#   2. Ticking Owner adds it last; unticking Size takes it away.
#   3. A folder with no view of its own then shows Kind, Date modified and Owner, in that order.
# Captures OUT_DIR/s17-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/settings-s17-columns.sh OUT_DIR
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
        grim "$out/s17-failed.png" || :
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
    "$cargo_target/debug/xxplorer" "$h/work" >"$W/app.log" 2>&1 &
    app=$!
    sleep 3
    wait_for items 2 || fail "the folder is listed ($(items))"
    sleep 1
    conf="$W/xdg/config/xxplorer/config.toml"
    here() { locations | head -1 | cut -f1; }
    words() { cut -f1 "$W/$1.words" | tr '\n' ' '; }
    columns() { sed -n 's/^default_columns = //p' "$conf"; }
    until_columns() { # EXPECTED
        for _ in {1..40}; do [[ "$(columns)" == "$1" ]] && return; sleep 0.1; done
        return 1
    }

    keys ctrl-shift-comma
    sleep 1
    keys n e w space f o l d e r s
    sleep 1
    shot s17-before
    read -r kx ky <<< "$(at s17-before Kind)"
    read -r mx my <<< "$(at s17-before modified)"
    [[ -n "$kx" && -n "$mx" ]] || fail "the list shows Kind and Date modified (read: $(words s17-before))"
    (( ky > my )) || fail "Kind starts below Date modified"

    # 1. Drag Kind's row (to the right of its label) onto Date modified's.
    # Pointer commands for a glide from (X, Y) to (TX, TY) in small steps, as B9's check does.
    glide() {
        local x=$1 y=$2 tx=$3 ty=$4 steps=10 i
        for ((i = 1; i <= steps; i++)); do
            printf 'move %d %d wait 20 ' $((x + (tx - x) * i / steps)) $((y + (ty - y) * i / steps))
        done
    }
    # shellcheck disable=SC2046
    ptr move "$((kx + 160))" "$ky" down $(glide "$((kx + 160))" "$ky" "$((kx + 160))" "$my") wait 300 up
    until_columns '["kind", "modified", "size"]' || fail "dragging puts Kind first ($(columns))"
    pass "S17 dragging Kind onto Date modified puts it first: $(columns)"

    # 2. Tick Owner among the others; untick Size.
    sleep 0.5
    shot s17-dragged
    read -r ox oy <<< "$(at s17-dragged "[Oo]wner")"
    [[ -n "$ox" ]] || fail "Owner is offered (read: $(words s17-dragged))"
    ptr move "$ox" "$oy" click
    until_columns '["kind", "modified", "size", "owner"]' || fail "ticking Owner adds it last ($(columns))"
    sleep 0.5
    shot s17-owner
    read -r sx sy <<< "$(at s17-owner "[Ss]ize")"
    [[ -n "$sx" ]] || fail "Size is listed (read: $(words s17-owner))"
    ptr move "$sx" "$sy" click
    until_columns '["kind", "modified", "owner"]' || fail "unticking Size takes it away ($(columns))"
    sleep 0.5
    shot s17-after
    read -r _ k2 <<< "$(at s17-after "[Kk]ind")"
    read -r _ o2 <<< "$(at s17-after "[Oo]wner")"
    [[ -n "$k2" && -n "$o2" ]] && (( k2 < o2 )) || fail "the list shows the new order (read: $(words s17-after))"
    pass "S17 ticking Owner adds it last and unticking Size takes it away"
    keys escape
    sleep 0.5

    # 3. A new folder's list shows them in that order.
    keys f r e enter
    wait_for here "$h/work/fresh" || fail "opens fresh ($(here))"
    sleep 1
    shot s17-fresh
    read -r hk _ <<< "$(at s17-fresh "[Kk]ind")"
    read -r hm _ <<< "$(at s17-fresh modified)"
    read -r ho _ <<< "$(at s17-fresh "[Oo]wner")"
    [[ -n "$hk" && -n "$hm" && -n "$ho" ]] || fail "the header has Kind, Date modified and Owner (read: $(words s17-fresh))"
    (( hk < hm && hm < ho )) || fail "the header's order is Kind, Date modified, Owner ($hk $hm $ho)"
    grep -qE "^[Ss]ize"$'\t' "$W/s17-fresh.words" && fail "Size was taken away"
    pass "S17 a new folder shows Kind, Date modified and Owner, in that order"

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
mkdir -p "$h/work/fresh" "$W/xdg/config/xxplorer" "$W/xdg/state/xxplorer"
printf '[appearance]\ntheme = "dark"\n\n[view]\ndefault_mode = "list"\ndefault_columns = ["modified", "size", "kind"]\n' \
    > "$W/xdg/config/xxplorer/config.toml"
printf 1 > "$h/work/fresh/file.txt"
printf 1 > "$h/work/a.txt"
printf 'list\t\nlist\t%s\n' "$h/work" > "$W/xdg/state/xxplorer/views"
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
echo "PASS S17 columns (captures in $out)"

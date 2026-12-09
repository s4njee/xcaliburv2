#!/usr/bin/env bash
# M7 tags (plan §6.9) on a private headless labwc and private bus:
#   - Tags ▸ New tag… on a selected file writes `user.xdg.tags` (what Dolphin reads),
#   - the tag appears in the sidebar's Tags section,
#   - clicking it shows the tagged file at once, plus a file another app tagged, found by a
#     search of the home folder; `Locations` reports `search:HOME?tag:invoice`,
#   - unticking it in Tags ▸ removes it from the file.
# Captures OUT_DIR/m7-tags-*.png. Needs labwc, grim, magick, tesseract, setfattr, getfattr,
# wayland-scanner, cc, qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/m7-tags.sh OUT_DIR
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
        grim "$out/m7-tags-failed.png" || :
        cp "$W"/app.log "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null | head -1 || :
    }
    shot() {
        grim "$out/$1.png"
        magick "$out/$1.png" -negate "$W/$1-neg.png"
        for img in "$out/$1.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }'
        done > "$W/$1.words"
    }
    at() { # SHOT WORD [MIN_X]: the first OCR word starting with WORD, right of MIN_X
        local r
        r=$(awk -F '\t' -v w="$2" -v x="${3:-0}" 'index($1, w) == 1 && $2 >= x { print $2, $3; exit }' "$W/$1.words")
        [[ -n "$r" ]] && echo "$r"
    }
    wait_count() {
        for _ in {1..100}; do
            [[ "$(locations | cut -f1,2)" == "$1"$'\t'"$2" ]] && return
            sleep 0.1
        done
        return 1
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h/work" >"$W/app.log" 2>&1 &
    app=$!
    sleep 2.5
    wait_count "$h/work" 2 || fail "the folder lists its 2 files ($(locations))"
    sleep 1

    # Select alpha.txt (type-ahead), open its menu, Tags ▸ New tag….
    keys a
    sleep 0.3
    keys shift-f10
    sleep 0.6
    shot m7-tags-menu
    pos=$(at m7-tags-menu Tags 230) || fail "the item menu has Tags"
    ptr move $pos click
    sleep 0.6
    shot m7-tags-sub
    pos=$(at m7-tags-sub New) || fail "Tags ▸ offers New tag…"
    ptr move $pos click
    sleep 0.6
    keys i n v o i c e
    keys enter
    sleep 0.6
    getfattr --only-values -n user.xdg.tags "$h/work/alpha.txt" 2>/dev/null | grep -qx invoice ||
        fail "alpha.txt carries user.xdg.tags=invoice ($(getfattr -d "$h/work/alpha.txt" 2>&1))"
    pass "Tags ▸ New tag… writes user.xdg.tags on the file"

    shot m7-tags-sidebar
    read -r tx ty < <(awk -F '\t' '$1 ~ /^Tags/ && $2 < 220 { print $2, $3; exit }' "$W/m7-tags-sidebar.words") ||
        fail "the sidebar has a Tags section"
    pass "the tag appears in the sidebar"
    ptr move $((tx + 30)) $((ty + 30)) click
    wait_count "search:$h?tag:invoice" 2 || fail "the tag shows both tagged files ($(locations))"
    sleep 0.5
    shot m7-tags-view
    pass "clicking the tag shows the file tagged here and the one another app tagged"

    # Untick it: Escape ends the tag view (at home), then open work and Tags ▸ invoice.
    keys ctrl-f
    keys escape
    wait_count "$h" 2 || fail "Escape ends the tag view at home ($(locations))"
    keys down
    keys w
    keys enter
    wait_count "$h/work" 2 || fail "back in the work folder ($(locations))"
    keys a
    sleep 0.3
    keys shift-f10
    sleep 0.6
    shot m7-tags-menu2
    pos=$(at m7-tags-menu2 Tags 230) || fail "the item menu has Tags again"
    ptr move $pos click
    sleep 0.6
    shot m7-tags-sub2
    # The ticked row sits above "New tag…" (OCR often misses the highlighted row's text).
    if ! pos=$(at m7-tags-sub2 invoice 400); then
        read -r nx ny < <(at m7-tags-sub2 New 400) || fail "Tags ▸ lists invoice and New tag…"
        pos="$nx $((ny - 41))"
    fi
    ptr move $pos click
    sleep 0.6
    getfattr --only-values -n user.xdg.tags "$h/work/alpha.txt" >/dev/null 2>&1 &&
        fail "unticking removes the tag ($(getfattr -d "$h/work/alpha.txt" 2>&1))"
    pass "unticking it in Tags ▸ removes it from the file"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h/work" "$h/old" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
printf 'a\n' > "$h/work/alpha.txt"
printf 'b\n' > "$h/work/beta.txt"
# Tagged by another app (Dolphin writes the same attribute): found by the tag's search.
printf 'c\n' > "$h/old/gamma.txt"
setfattr -n user.xdg.tags -v "invoice,2026" "$h/old/gamma.txt" ||
    { echo "SKIP: this filesystem keeps no user xattrs"; exit 0; }
cat > "$W/config/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="dev.xxplorer.Xxplorer"><action name="Maximize"/></windowRule>
  </windowRules>
</labwc_config>
XML
reg="${CARGO_HOME:-$HOME/.cargo}/registry/src"
xml=$(find "$reg" -name virtual-keyboard-unstable-v1.xml -print -quit)
wayland-scanner client-header "$xml" "$W/keyboard.h"
wayland-scanner private-code "$xml" "$W/keyboard.c"
cc -I "$W" "$root/spikes/dnd/virtual-keyboard.c" "$W/keyboard.c" -lwayland-client -lxkbcommon -o "$W/keyboard"
xml=$(find "$reg" -name wlr-virtual-pointer-unstable-v1.xml -print -quit)
wayland-scanner client-header "$xml" "$W/pointer.h"
wayland-scanner private-code "$xml" "$W/pointer.c"
cc -I "$W" "$root/spikes/dnd/virtual-pointer.c" "$W/pointer.c" -lwayland-client -o "$W/pointer"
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
echo "PASS M7 tags (captures in $out)"

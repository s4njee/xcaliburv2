#!/usr/bin/env bash
# V4 (Show Original and Open File Location on Linux) on a private headless labwc and private
# bus: Ctrl+Alt+R on a link goes to its original, selected; a broken link's menu repoints it,
# and Undo puts it back; a search result's menu opens its folder with it selected.
# Captures OUT_DIR/v4-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/v4-show-original.sh OUT_DIR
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
        grim "$out/v4-failed.png" || :
        cp "$W"/app*.log "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    items() { locations | head -1 | cut -f2; }
    where_selected() { locations | head -1 | cut -f1,3; }
    type_text() {
        local text=$1 i c args=()
        for ((i = 0; i < ${#text}; i++)); do
            c=${text:i:1}
            case $c in
                /) args+=(slash) ;;
                .) args+=(dot) ;;
                *) args+=("$c") ;;
            esac
        done
        keys "${args[@]}"
    }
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
    d="$h/work"
    wait_for items 3 || fail "the folder is listed ($(items))"
    sleep 0.5

    # The key on a link: its original, in its folder, selected.
    keys g
    keys ctrl-alt-r
    wait_for where_selected "$d/docs"$'\t'"$d/docs/report.txt" ||
        fail "Ctrl+Alt+R on a link selects its original ($(where_selected))"
    pass "V4 Ctrl+Alt+R on a link goes to its original, selected"
    keys alt-left
    wait_for items 3 || fail "Back lists the folder again ($(locations))"
    sleep 0.5

    # A broken link's menu: Repoint link…, then Undo.
    keys b
    sleep 0.3
    shot v4-list
    read -r x y <<< "$(at v4-list broken)" || fail "broken is on screen"
    ptr move "$x" "$y" right-click
    sleep 1
    shot v4-link-menu
    read -r mx my <<< "$(at v4-link-menu Repoint)" || fail "a link's menu has Repoint link…"
    ptr move "$mx" "$my" click
    sleep 1
    shot v4-repoint
    keys ctrl-a
    type_text docs/report.txt
    keys enter
    for _ in {1..50}; do [[ "$(readlink "$d/broken")" == docs/report.txt ]] && break; sleep 0.1; done
    [[ "$(readlink "$d/broken")" == docs/report.txt ]] ||
        fail "the link points where it was told ($(readlink "$d/broken"))"
    pass "V4 a broken link's menu repoints it"
    sleep 0.5
    keys ctrl-z
    for _ in {1..50}; do [[ "$(readlink "$d/broken")" == /nowhere ]] && break; sleep 0.1; done
    [[ "$(readlink "$d/broken")" == /nowhere ]] || fail "Undo puts the old link back ($(readlink "$d/broken"))"
    pass "V4 Undo puts the old link back"

    # A search result's menu: Open file location.
    keys ctrl-f
    type_text report
    keys enter
    wait_for items 1 || fail "the search finds the one report ($(locations))"
    sleep 1
    shot v4-results
    read -r x y <<< "$(at v4-results report.txt)" || fail "the result is on screen"
    ptr move "$x" "$y" right-click
    sleep 1
    shot v4-result-menu
    read -r mx my <<< "$(at v4-result-menu location)" || fail "a result's menu has Open file location"
    ptr move "$mx" "$my" click
    wait_for where_selected "$d/docs"$'\t'"$d/docs/report.txt" ||
        fail "Open file location selects the item in its folder ($(where_selected))"
    pass "V4 a search result's Open file location shows it in its folder"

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
mkdir -p "$h/work/docs" "$W/xdg/config/xxplorer"
printf '[appearance]\ntheme = "dark"\n' > "$W/xdg/config/xxplorer/config.toml"
printf 1 > "$h/work/docs/report.txt"
ln -s docs/report.txt "$h/work/good"
ln -s /nowhere "$h/work/broken"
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
echo "PASS V4 Show Original and Open File Location (captures in $out)"

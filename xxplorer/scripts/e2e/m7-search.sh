#!/usr/bin/env bash
# M7 recursive search on a private headless labwc and private bus:
#   - typing in the header field still filters the folder (unchanged),
#   - Enter searches every level below it: results stream into a list with a Path column, and
#     `Locations` reports `search:FOLDER?QUERY`,
#   - filters work (kind:image, content:WORD),
#   - the ⋯ menu saves it under a name (searches.toml); the sidebar's Searches reruns it,
#   - Escape ends the search and the folder comes back with its own view.
# Captures OUT_DIR/m7-search-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc,
# qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/m7-search.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    h="$W/home"
    keys() { "$W/keyboard" "$@"; sleep 0.4; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.4; }
    at() {
        local r
        r=$(grep -m1 -E "^$2[|.,:;!…]*"$'\t' "$W/$1.words" | cut -f2,3 | tr '\t' ' ')
        [[ -n "$r" ]] && echo "$r"
    }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/m7-search-failed.png" || :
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
    type_text() {
        local text=$1 i c args=()
        for ((i = 0; i < ${#text}; i++)); do
            c=${text:i:1}
            case $c in
                :) args+=(shift-semicolon) ;;
                /) args+=(slash) ;;
                .) args+=(dot) ;;
                ' ') args+=(space) ;;
                '>') args+=(shift-dot) ;;
                *) args+=("$c") ;;
            esac
        done
        keys "${args[@]}"
    }
    wait_count() { # PREFIX COUNT: the first Locations field starts with PREFIX, COUNT items, done
        for _ in {1..100}; do
            [[ "$(locations | cut -f1,2)" == "$1"$'\t'"$2" ]] && return
            sleep 0.1
        done
        return 1
    }
    search() { # QUERY: clear the field, type, Enter
        keys ctrl-f
        keys ctrl-a backspace
        type_text "$1"
        keys enter
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h/work" >"$W/app.log" 2>&1 &
    app=$!
    sleep 2.5
    wait_count "$h/work" 3 || fail "the folder lists its 3 items ($(locations))"
    sleep 1

    # Typing filters the folder, as before.
    keys ctrl-f
    type_text report
    sleep 0.5
    [[ "$(locations | cut -f1,2)" == "$h/work"$'\t'1 ]] || fail "typing filters to the one top-level match ($(locations))"
    pass "typing in the field still filters the current folder"

    # Enter searches every level.
    keys enter
    wait_count "search:$h/work?report" 3 || fail "Enter finds report at every level ($(locations))"
    sleep 0.5
    shot m7-search-report
    grep -q "^Path" "$W/m7-search-report.words" || fail "the results show a Path column"
    pass "Enter searches below the folder: 3 reports at three levels, with a Path column"

    search "kind:image"
    wait_count "search:$h/work?kind:image" 2 || fail "kind:image finds the two pictures ($(locations))"
    pass "kind:image finds the two pictures"

    search "content:invoice"
    wait_count "search:$h/work?content:invoice" 1 || fail "content:invoice finds the one file mentioning it ($(locations))"
    pass "content:invoice finds the one file that mentions it"

    # Save it from the ⋯ menu under a name; it appears in the sidebar and reruns from there.
    ptr move 1147 24 click
    sleep 0.6
    shot m7-search-menu
    grep -qiE "^(Save|search)" "$W/m7-search-menu.words" || fail "the ⋯ menu offers Save search while searching"
    # It is the menu's first row (OCR often misses the word beside the icon).
    pos=$(at m7-search-menu Save) || pos="1078 45"
    ptr move $pos click
    sleep 0.6
    keys ctrl-a backspace
    type_text invoices
    keys enter
    sleep 0.6
    grep -q 'name = "invoices"' "$XDG_DATA_HOME/xxplorer/searches.toml" ||
        fail "the search is saved ($(cat "$XDG_DATA_HOME/xxplorer/searches.toml" 2>&1))"
    grep -q 'query = "content:invoice"' "$XDG_DATA_HOME/xxplorer/searches.toml" ||
        fail "the saved search keeps its query"
    pass "Save search keeps the query under a name in searches.toml"

    # Escape ends the search; the folder's own icon view is back.
    keys ctrl-f
    keys escape
    wait_count "$h/work" 3 || fail "Escape returns to the folder ($(locations))"
    sleep 0.5
    shot m7-search-back
    grep -q "^Path" "$W/m7-search-back.words" && fail "the Path column is gone again"
    pass "Escape returns to the folder with its own view"

    # Anywhere in a word: OCR may fuse it with the row's icon.
    # In the sidebar (x < 220): the status bar also says "Saved “invoices”".
    # Its row is the one under the "Searches" label (OCR reads the label more reliably than
    # the row, whose text sits beside an icon).
    read -r sx sy < <(awk -F '\t' '$1 ~ /^Searches/ && $2 < 220 { print $2, $3; exit }' "$W/m7-search-back.words") ||
        fail "the sidebar has a Searches section"
    pos="$((sx + 20)) $((sy + 30))"
    ptr move $pos click
    wait_count "search:$h/work?content:invoice" 1 || fail "clicking it reruns the search ($(locations))"
    pass "the saved search in the sidebar reruns it"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h/work/docs/2026" "$h/work/photos" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
printf 'quarterly\n' > "$h/work/report.txt"
printf 'draft\n' > "$h/work/docs/report-draft.md"
printf 'Invoice 2026\nTotal 120\n' > "$h/work/docs/2026/report-final.txt"
head -c 2000 /dev/urandom > "$h/work/photos/one.jpg"
head -c 2000 /dev/urandom > "$h/work/photos/two.png"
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
echo "PASS M7 search (captures in $out)"

#!/usr/bin/env bash
# plan-ncdu.md D2 on a private headless labwc and private bus. A fixture folder "data" (videos,
# music, docs, many small files) in the scratch home:
#   - selecting it and pressing Ctrl+Shift+U opens a disk usage tab whose scan finishes
#     (`Locations`' `du` line: du, root, state, bytes, items, zoom root, selection),
#   - the treemap draws in colour (a chroma check on the map region),
#   - clicking the biggest tile selects the biggest file, and the list shows it,
#   - double-clicking zooms into its folder, Backspace zooms back out,
#   - Down in the list moves the selection to the next row.
#   D3: folder names on header strips; a legend row's click dims the other classes; Age
#   recolours the map; the Largest files tab lists the biggest file with its folder.
#   D4: the map's context menu ▸ Move to Trash frees the space; Ctrl+Z restores it; a file
#   changed after the scan is refused (nothing moves); reopening shows the cached scan; the
#   settings pane has a Disk usage tab.
# Captures OUT_DIR/du-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# and target/debug/{xxplorer,spike-set-scale}. Needs labwc, grim, magick, tesseract, 7z, wayland-scanner, cc,
# qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/du-view.sh OUT_DIR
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
        grim "$out/du-failed.png" || :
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
        magick "$out/$1.png" -negate "$W/$1-neg.png"
        for img in "$out/$1.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }'
        done > "$W/$1.words"
    }
    # OCR sometimes adds punctuation ("Here|"); an empty result fails `read` (bash's read of
    # an empty string would otherwise succeed and click nowhere).
    at() {
        local r
        # OCR sometimes adds punctuation or a space around a word (" Age", "Here|").
        r=$(grep -m1 -E "^[^[:alnum:]]*$2[|.,:;!]*"$'\t' "$W/$1.words" | cut -f2,3 | tr '\t' ' ')
        [[ -n "$r" ]] && echo "$r"
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    # Info logs carry the time to the first map (§11's 100 ms budget).
    XXPLORER_LOG=warn,xx_ui=info "$cargo_target/debug/xxplorer" "$h" >"$W/app.log" 2>&1 &
    app=$!
    sleep 3
    du() { locations | grep "^du"$'\t' | head -1; }
    field() { du | cut -f"$1"; }
    wait_for items 1 || fail "data is listed ($(items))"
    ptr move 400 101 click
    keys ctrl-shift-u
    for _ in {1..100}; do [[ "$(field 3)" == done ]] && break; sleep 0.1; done
    [[ "$(field 3)" == done ]] || fail "the scan finishes ($(du))"
    [[ "$(field 2)" == "$h/data" ]] || fail "the tab scans data ($(du))"
    (( $(field 5) >= 200 )) || fail "the scan counted the items ($(du))"
    pass "Ctrl+Shift+U opens a disk usage tab; the scan finishes ($(field 5) items, $(field 4) bytes)"
    ms=$(grep -o "first map of .* after [0-9]* ms" "$W/app.log" | head -1 | sed -E 's/.* after ([0-9]+) ms/\1/' || :)
    [[ -n "$ms" ]] || fail "the app logs its first map's time"
    (( ms <= 100 )) || fail "the first map is in within 100 ms (took $ms ms)"
    pass "the first map is in after $ms ms (budget 100)"
    sleep 0.8
    shot du-map
    # The map: the left part of the content area. Its mean saturation is well above grey chrome.
    sat=$(magick "$out/du-map.png" -crop 600x400+260+200 -colorspace HSL -channel G -separate -format '%[fx:mean]' info:)
    awk -v s="$sat" 'BEGIN { exit !(s > 0.2) }' || fail "the treemap draws in colour (saturation $sat)"
    pass "the treemap draws in colour (mean saturation $sat)"

    # The biggest item (videos/film.mkv) is laid out first, at the map's top left.
    ptr move 300 210 click
    sleep 0.8
    [[ "$(field 7)" == "$h/data/videos/film.mkv" ]] || fail "clicking the biggest tile selects film.mkv ($(field 7))"
    shot du-selected
    grep -qE "^film" "$W/du-selected.words" || fail "the list shows film.mkv (expanded to it)"
    pass "clicking the biggest tile selects film.mkv, and the list expands to it"

    ptr move 300 210 click click
    for _ in {1..30}; do [[ "$(field 6)" == "$h/data/videos" ]] && break; sleep 0.1; done
    [[ "$(field 6)" == "$h/data/videos" ]] || fail "double-click zooms into videos ($(field 6))"
    sleep 0.6
    shot du-zoomed
    grep -q "^videos"$'\t' "$W/du-zoomed.words" || fail "the breadcrumb shows videos"
    keys backspace
    for _ in {1..30}; do [[ "$(field 6)" == "$h/data" ]] && break; sleep 0.1; done
    [[ "$(field 6)" == "$h/data" ]] || fail "Backspace zooms back out ($(field 6))"
    [[ "$(field 7)" == "$h/data/videos" ]] || fail "zooming out selects the folder left ($(field 7))"
    pass "double-click zooms into videos; Backspace zooms out and selects it"

    keys down
    sleep 0.4
    # videos is still expanded (from the click), so its first child is next.
    [[ "$(field 7)" == "$h/data/videos/film.mkv" ]] || fail "Down selects the next row, film.mkv ($(field 7))"
    keys k
    sleep 0.4
    [[ "$(field 7)" == "$h/data/videos" ]] || fail "k (ncdu) selects the row above ($(field 7))"
    pass "Down and ncdu's k move the selection between rows"
    shot du-final

    # D3. Header strips name the folders on the map (left of the list, x < 900).
    awk -F '\t' '$1 ~ /^music/ && $2 < 900 { f = 1 } END { exit !f }' "$W/du-final.words" ||
        fail "the map's header strip names music (small text: OCR misreads videos)"
    pass "header strips name the folders on the map"
    px() { magick "$out/$1.png" -crop 1x1+"$2"+"$3" -depth 8 -format '%[fx:int(255*r)],%[fx:int(255*g)],%[fx:int(255*b)]' info:; }
    before=$(px du-final 420 420)
    pos=$(at du-final Audio) || fail "the legend lists Audio"
    read -r x y <<< "$pos"
    ptr move "$x" "$y" click
    ptr move 700 790
    sleep 0.8
    shot du-filter
    after=$(px du-filter 420 420)
    sum() { IFS=, read -r r g b <<< "$1"; echo $((r + g + b)); }
    (( $(sum "$after") < $(sum "$before") )) || fail "filtering to Audio dims the video tile ($before → $after)"
    pass "clicking Audio in the legend dims the other classes ($before → $after)"
    ptr move "$x" "$y" click
    ptr move 700 790
    sleep 0.6
    pos=$(at du-filter Age) || fail "the toolbar has Age"
    read -r x y <<< "$pos"
    ptr move "$x" "$y" click
    sleep 0.8
    shot du-age
    age=$(px du-age 420 420)
    [[ "$age" != "$before" ]] || fail "Age recolours the map ($age)"
    pass "Age recolours the map ($before → $age)"
    pos=$(at du-age Largest) || fail "the list has a Largest files tab"
    read -r x y <<< "$pos"
    ptr move "$x" "$y" click
    sleep 0.8
    shot du-largest
    grep -qE "^film" "$W/du-largest.words" || fail "Largest files lists film.mkv"
    pass "the Largest files tab lists film.mkv first"

    # D4. Trash film.mkv from the map (right-click its tile), then Undo.
    before=$(field 4)
    ptr move 300 400 right-click
    sleep 0.6
    shot du-menu
    grep -qE "^(Open|Properties)" "$W/du-menu.words" || fail "the tile's menu opens"
    # Move to Trash is second from the bottom (Delete permanently… is last).
    keys end up enter
    for _ in {1..40}; do [[ ! -e "$h/data/videos/film.mkv" ]] && break; sleep 0.1; done
    [[ ! -e "$h/data/videos/film.mkv" ]] || fail "Move to Trash moved film.mkv"
    ls "$W/xdg/data/Trash/files/film.mkv" >/dev/null || fail "film.mkv is in the Trash"
    for _ in {1..30}; do (( $(field 4) < before - 20000000 )) && break; sleep 0.1; done
    after=$(field 4)
    (( after < before - 20000000 )) || fail "the scan's total dropped by film.mkv ($before → $after)"
    shot du-trashed
    pass "Move to Trash from the map frees the space ($before → $after bytes)"
    keys ctrl-z
    for _ in {1..50}; do [[ -e "$h/data/videos/film.mkv" ]] && break; sleep 0.1; done
    [[ -e "$h/data/videos/film.mkv" ]] || fail "Ctrl+Z puts film.mkv back"
    for _ in {1..50}; do (( $(field 4) >= before )) && break; sleep 0.1; done
    (( $(field 4) >= before )) || fail "the total is back after Undo ($(field 4), was $before)"
    pass "Ctrl+Z restores film.mkv and the total ($(field 4) bytes)"

    # A file changed after the scan: Move to Trash refuses, nothing moves.
    printf more >> "$h/data/music/album.flac"
    ptr move 760 300 right-click
    sleep 0.6
    shot du-menu2
    grep -qE "^(Open|Properties)" "$W/du-menu2.words" || fail "the music tile's menu opens"
    # Move to Trash is second from the bottom (Delete permanently… is last).
    keys end up enter
    sleep 1.5
    shot du-refused
    [[ -e "$h/data/music/album.flac" ]] || fail "a file changed after the scan was left alone"
    grep -q "^Nothing" "$W/du-refused.words" || fail "the status bar says why"
    pass "a file changed after the scan is refused and stays"

    # The scan was cached: closing the tab and analyzing again shows it at once.
    keys ctrl-w
    sleep 0.6
    ptr move 400 101 click
    keys ctrl-shift-u
    for _ in {1..30}; do [[ "$(field 3)" == cached ]] && break; sleep 0.1; done
    [[ "$(field 3)" == cached ]] || fail "reopening shows the cached scan ($(du))"
    ls "$W"/xdg/cache/xxplorer/du/*.ncdu.zst >/dev/null || fail "the cache file is in ~/.cache/xxplorer/du"
    sleep 0.6
    shot du-cached
    grep -q "^scanned" "$W/du-cached.words" || fail "the status bar gives the cached scan's age"
    pass "reopening shows the cached scan with its age"

    keys ctrl-shift-comma
    sleep 1
    shot du-settings
    # The settings dialog's own tab list (not the tab strip's "Disk usage — data").
    pos=$(awk -F '\t' '$1 ~ /^Disk/ && $3 > 150 { print $2, $3; exit }' "$W/du-settings.words")
    [[ -n "$pos" ]] || fail "Settings has a Disk usage tab"
    read -r x y <<< "$pos"
    ptr move "$x" "$y" click
    sleep 0.8
    shot du-settings-tab
    for word in Sizes Colours Smallest Scans Skip; do
        grep -q "^$word" "$W/du-settings-tab.words" || fail "the Disk usage tab shows $word"
    done
    pass "Settings → Disk usage lists its settings"
    keys escape

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
src="$W/src"
mkdir -p "$h" "$src/tree" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
d="$h/data"
mkdir -p "$d/videos" "$d/music" "$d/docs/small"
head -c 24M /dev/urandom > "$d/videos/film.mkv"
head -c 3M /dev/urandom > "$d/videos/clip.mp4"
head -c 9M /dev/urandom > "$d/music/album.flac"
head -c 2M /dev/urandom > "$d/docs/report.pdf"
for i in $(seq 1 200); do head -c $((i * 300)) /dev/urandom > "$d/docs/small/n$i.txt"; done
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
    XXPLORER_THEME=high-contrast XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 180s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS D2 disk usage view (captures in $out)"

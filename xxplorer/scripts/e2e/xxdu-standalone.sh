#!/usr/bin/env bash
# plan-ncdu.md D5 on a private headless labwc and private bus: `xxdu` as an app of its own.
#   - `xxdu DIR` opens a window with app id dev.xxplorer.DiskUsage, titled "Disk usage — DIR",
#     and its scan finishes (dev.xxplorer.DiskUsage1.Locations),
#   - its map's menu ▸ Show in file manager reaches xxplorer through FileManager1 (xxplorer owns it
#     on this private bus only), which shows the item selected,
#   - a second `xxdu` launch hands its folder to the running instance and exits,
#   - scan flags survive handoff and use a fresh scan even when a cached scan exists,
#   - `xxdu --import FILE.json` opens an ncdu export in a window.
# Captures OUT_DIR/xxdu-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# and target/debug/{xxplorer,xxdu,spike-set-scale}.
#   scripts/e2e/xxdu-standalone.sh OUT_DIR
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
        grim "$out/xxdu-failed.png" || :
        cp "$W/app.log" "$W/xxdu.log" "$out/" 2>/dev/null || :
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
        r=$(grep -m1 -E "^$2[|.,:;!]*"$'\t' "$W/$1.words" | cut -f2,3 | tr '\t' ' ')
        [[ -n "$r" ]] && echo "$r"
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h" >"$W/app.log" 2>&1 &
    app=$!
    sleep 2.5
    "$cargo_target/debug/xxplorer" --service --claim-file-manager1 >>"$W/app.log" 2>&1
    sleep 0.5
    owner=$(busctl --user status org.freedesktop.FileManager1 2>/dev/null | sed -n 's/^Comm=//p')
    [[ "$owner" == xxplorer ]] || fail "xxplorer owns FileManager1 on the private bus ($owner)"

    du_lines() { qdbus6 dev.xxplorer.DiskUsage /dev/xxplorer/DiskUsage dev.xxplorer.DiskUsage1.Locations 2>/dev/null || :; }
    "$cargo_target/debug/xxdu" "$h/data" >"$W/xxdu.log" 2>&1 &
    xxdu=$!
    for _ in {1..80}; do du_lines | grep -q "^du"$'\t'"$h/data"$'\t'done && break; sleep 0.1; done
    du_lines | grep -q "^du"$'\t'"$h/data"$'\t'done || fail "xxdu's scan finishes ($(du_lines))"
    bytes_for_data() {
        du_lines | awk -F '\t' -v root="$h/data" '$1 == "du" && $2 == root && $3 == "done" {print $4}'
    }
    original_bytes=$(bytes_for_data)
    for _ in {1..80}; do compgen -G "$XDG_CACHE_HOME/xxplorer/du/*.ncdu.zst" >/dev/null && break; sleep 0.1; done
    caches=("$XDG_CACHE_HOME"/xxplorer/du/*.ncdu.zst)
    [[ -f "${caches[0]}" ]] || fail "the first scan was cached"
    sha256sum "${caches[0]}" > "$W/data-cache.sha256"
    "$W/titles" > "$W/titles.txt"
    grep -qP "^dev\.xxplorer\.DiskUsage\tDisk usage — data$" "$W/titles.txt" ||
        fail "the window has app id dev.xxplorer.DiskUsage ($(cat "$W/titles.txt" | tr '\n' '|'))"
    pass "xxdu opens its own window (app id dev.xxplorer.DiskUsage) and scans"
    sleep 0.8
    shot xxdu-window

    # Show in file manager: right-click the biggest tile (film.mkv, top left of the map), then
    # the third item (Open, Open with, Show in file manager).
    ptr move 300 400 right-click
    sleep 0.6
    shot xxdu-menu
    grep -qE "^(Show|Copy|Properties)" "$W/xxdu-menu.words" || fail "the item menu opens"
    grep -q "manager" "$W/xxdu-menu.words" || fail "the menu says Show in file manager"
    grep -q "xxplorer" "$W/xxdu-menu.words" && fail "the menu doesn't name xxplorer"
    keys down down enter
    for _ in {1..60}; do locations | grep -qP "^$h/data/videos\t\d+\t$h/data/videos/film\.mkv$" && break; sleep 0.1; done
    locations | grep -qP "^$h/data/videos\t\d+\t$h/data/videos/film\.mkv$" ||
        fail "xxplorer shows film.mkv selected ($(locations | head -2 | tr '\n' '|'))"
    pass "Show in file manager reaches xxplorer through FileManager1, film.mkv selected"

    # A second launch: handed to the running instance, which opens a second window.
    timeout 10 "$cargo_target/debug/xxdu" "$h/data/music" >>"$W/xxdu.log" 2>&1 ||
        fail "the second xxdu launch exits after handing its folder over"
    for _ in {1..60}; do [[ $(du_lines | grep -c "^du") == 2 ]] && break; sleep 0.1; done
    du_lines | grep -q "^du"$'\t'"$h/data/music"$'\t' || fail "the running instance opened music ($(du_lines | tr '\n' '|'))"
    pass "a second launch opens its window in the running instance"

    # The existing cache includes videos. A forwarded exclusion must scan and omit their bytes.
    timeout 10 "$cargo_target/debug/xxdu" --exclude videos "$h/data" >>"$W/xxdu.log" 2>&1 ||
        fail "a launch with scan flags exits after forwarding"
    filtered_bytes() { bytes_for_data | awk -v original="$original_bytes" '$1 > 0 && $1 < original'; }
    for _ in {1..60}; do [[ -n "$(filtered_bytes)" ]] && break; sleep 0.1; done
    [[ -n "$(filtered_bytes)" ]] || fail "the forwarded exclusion changes the scan ($(du_lines | tr '\n' '|'))"
    pass "a forwarded exclusion bypasses the shared cache"

    # --import: an ncdu export in a window, no scan.
    "$cargo_target/debug/xxdu" --export "$W/data.json" "$h/data" 2>>"$W/xxdu.log" || fail "xxdu --export"
    "$cargo_target/debug/xxdu" --import "$W/data.json" >>"$W/xxdu.log" 2>&1 &
    imp=$!
    for _ in {1..60}; do [[ $("$W/titles" | grep -c "^dev.xxplorer.DiskUsage") == 4 ]] && break; sleep 0.1; done
    [[ $("$W/titles" | grep -c "^dev.xxplorer.DiskUsage") == 4 ]] || fail "--import opens a window"
    sleep 0.8
    shot xxdu-import
    grep -q "^export" "$W/xxdu-import.words" || fail "the imported window says it's from an ncdu export"
    pass "xxdu --import opens the export in a window"
    sha256sum --check --status "$W/data-cache.sha256" || fail "the shared cache keeps the unfiltered scan"
    kill "$imp" "$xxdu" 2>/dev/null || :
    grep -q panicked "$W/xxdu.log" && fail "xxdu panicked"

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
mkdir -p "$d/videos" "$d/music" "$d/docs"
head -c 24M /dev/urandom > "$d/videos/film.mkv"
head -c 3M /dev/urandom > "$d/videos/clip.mp4"
head -c 9M /dev/urandom > "$d/music/album.flac"
head -c 2M /dev/urandom > "$d/docs/report.pdf"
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
    <windowRule identifier="dev.xxplorer.DiskUsage"><action name="Maximize"/></windowRule>
  </windowRules>
</labwc_config>
XML
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$W/xdg/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$h" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=dark XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE XXDU_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 180s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS D5 xxdu standalone (captures in $out)"

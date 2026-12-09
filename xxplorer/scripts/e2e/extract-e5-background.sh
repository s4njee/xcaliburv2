#!/usr/bin/env bash
# plan-extract.md E5 on a private headless labwc and private bus, with a real archive (copied
# into the scratch home; the original is only read): Extract Here, watch the console stream,
# Run in Background (the dialog closes, the job card carries on), and the output matches
# 7-Zip's own extraction. Then a second Extract Here of the same archive runs to the end in the
# dialog, whose console ends with “published”.
# Captures OUT_DIR/e5-bg-*.png. Needs labwc, grim, magick, tesseract, 7z, wayland-scanner, cc,
# qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/extract-e5-background.sh OUT_DIR ARCHIVE.7z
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
        grim "$out/e5-bg-failed.png" || :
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
        r=$(grep -m1 -E "^$2[|.,:;!]*"$'\t' "$W/$1.words" | cut -f2,3 | tr '\t' ' ')
        [[ -n "$r" ]] && echo "$r"
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h" >"$W/app.log" 2>&1 &
    app=$!
    sleep 3
    wait_for items 1 || fail "the archive is listed ($(items))"
    name=$(basename "$ARCHIVE")
    out1="$h/${name%.7z}"
    ptr move 400 101 click
    ptr move 400 101 right-click
    sleep 0.5
    shot e5-bg-menu
    pos=$(at e5-bg-menu Here) || fail "the menu has Extract Here"
    read -r x y <<< "$pos"
    ptr move "$x" "$y" click
    sleep 2.5
    shot e5-bg-running
    [[ -e "$out1" ]] && fail "still running when Run in Background is clicked (the archive is too small)"
    grep -q "^ok"$'\t' "$W/e5-bg-running.words" || fail "the console streams per-file lines"
    pos=$(at e5-bg-running Background) || fail "Run in Background while running"
    read -r x y <<< "$pos"
    ptr move "$x" "$y" click
    sleep 0.8
    shot e5-bg-closed
    grep -q "^Extracting"$'\t' "$W/e5-bg-closed.words" && fail "Run in Background closes the dialog"
    pass "Run in Background closes the dialog while the job runs"
    for _ in {1..600}; do
        [[ -e "$out1" ]] && ! compgen -G "$h/.xxpart-archive-*" >/dev/null && break
        sleep 0.5
    done
    [[ -e "$out1" ]] || fail "the background job finished ($(ls -A "$h" | tr '\n' ' '))"
    7z x "$h/$name" -o"$W/ref" -bso0 -bsp0
    diff -r "$W/ref" "$out1" >/dev/null || fail "the output matches 7-Zip's"
    rm -rf "$W/ref"
    pass "the background job finished; output identical to 7-Zip's ($(find "$out1" -type f | wc -l) files)"
    rm -rf "$out1"
    wait_for items 1 || fail "listing settled ($(items))"

    ptr move 400 101 click
    ptr move 400 101 right-click
    sleep 0.5
    shot e5-bg-menu2
    pos=$(at e5-bg-menu2 Here) || fail "the menu has Extract Here (again)"
    read -r x y <<< "$pos"
    ptr move "$x" "$y" click
    for _ in {1..600}; do
        [[ -e "$out1" ]] && ! compgen -G "$h/.xxpart-archive-*" >/dev/null && break
        sleep 0.5
    done
    sleep 1.5
    shot e5-bg-done
    grep -q "^published" "$W/e5-bg-done.words" || fail "the console runs to “published”"
    grep -q "^Done" "$W/e5-bg-done.words" || fail "the dialog says Done"
    pass "watched to the end, the console ends with “published” and the dialog says Done"
    rm -rf "$out1"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
ARCHIVE=${2:?usage: $0 OUT_DIR ARCHIVE.7z}
export ARCHIVE
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
src="$W/src"
mkdir -p "$h" "$src/tree" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
cp -- "$ARCHIVE" "$h/"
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
timeout 300s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS E5 Run in Background (captures in $out)"

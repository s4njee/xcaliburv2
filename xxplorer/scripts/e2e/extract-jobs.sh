#!/usr/bin/env bash
# Backlog EXT-JOBS (plan-extract.md §4.5) on a private headless labwc and private bus, with
# "Close when done" off and two small 7z archives, alpha.7z and beta.7z:
#   1. both selected ▸ Extract Here shows two Extract dialogs, stacked,
#   2. Escape hides them one at a time, and their jobs' cards stay,
#   3. clicking a card shows its dialog again, with its console.
# Captures OUT_DIR/ej-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/extract-jobs.sh OUT_DIR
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
        grim "$out/ej-failed.png" || :
        cp "$W"/app*.log "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    shot() {
        grim "$out/$1.png"
        magick "$out/$1.png" -negate "$W/$1-neg.png"
        for img in "$out/$1.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }'
        done > "$W/$1.words"
    }
    words() { cut -f1 "$W/$1.words" | sort -u | tr '\n' ' ' | cut -c1-400; }
    # The first word matching WORD (a regex) below y=MIN_Y, as "x y".
    at() { # SHOT WORD [MIN_Y]
        awk -F '\t' -v w="^[^[:alnum:]]*$2[|.,:;!…]*$" -v m="${3:-0}" \
            '$1 ~ w && $3 >= m { print $2, $3; f = 1; exit } END { exit !f }' "$W/$1.words"
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h" >"$W/app.log" 2>&1 &
    app=$!
    for _ in {1..150}; do [[ "$(locations | head -1 | cut -f2)" == 2 ]] && break; sleep 0.1; done
    sleep 1.5
    # How many Extract dialogs show: their titles, "Extracting “….7z”".
    count() { # SHOT: distinct titles (each is OCR'd twice, from the shot and its negative)
        awk -F '\t' '$1 ~ /^Extracting$/ { print int($3 / 10) }' "$W/$1.words" | sort -u | wc -l
    }

    # 1. Both archives selected ▸ Extract Here: two dialogs, stacked.
    ptr move 400 101 click
    keys ctrl-a
    ptr move 400 101 right-click
    sleep 0.5
    shot ej-menu
    read -r x y < <(at ej-menu Here 240) || fail "the menu has Extract Here ($(words ej-menu))"
    ptr move "$x" "$y" click
    for _ in {1..100}; do [[ -d "$h/alpha" && -d "$h/beta" ]] && break; sleep 0.1; done
    [[ -d "$h/alpha" && -d "$h/beta" ]] || fail "both archives extract ($(ls "$h" | tr '\n' ' '))"
    sleep 1.5
    shot ej-two
    (( $(count ej-two) == 2 )) || fail "two Extract dialogs show ($(count ej-two): $(words ej-two))"
    pass "EXT-JOBS Extract Here on two archives shows two dialogs, stacked"

    # 2. Escape hides the top one (beta's), then the other.
    keys escape
    sleep 0.8
    shot ej-one
    (( $(count ej-one) == 1 )) || fail "Escape hides one dialog ($(count ej-one))"
    grep -qE "alpha" "$W/ej-one.words" || fail "alpha's dialog is left ($(words ej-one))"
    keys escape
    sleep 0.8
    shot ej-none
    (( $(count ej-none) == 0 )) || fail "a second Escape hides the other ($(count ej-none))"
    pass "EXT-JOBS Escape hides the dialogs one at a time; the jobs' cards stay"

    # 3. A card brings its dialog back, its console as it was.
    read -r x y < <(at ej-none 'Extracted' 600) || fail "the cards say Extracted ($(words ej-none))"
    ptr move "$x" "$y" click
    sleep 1
    shot ej-again
    (( $(count ej-again) == 1 )) || fail "clicking a card shows its dialog ($(count ej-again))"
    grep -qE "^published" "$W/ej-again.words" || fail "with its console ($(words ej-again))"
    pass "EXT-JOBS clicking a job's card shows its dialog again, console and all"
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
for n in alpha beta; do
    mkdir -p "$src/$n"
    for i in 1 2 3; do echo "$n $i" > "$src/$n/$i.txt"; done
    (cd "$src" && 7z a -bso0 -bsp0 "$h/$n.7z" "$n")
done
mkdir -p "$W/xdg/config/xxplorer"
printf '[archives]\nclose_when_done = false\n' > "$W/xdg/config/xxplorer/config.toml"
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
timeout 150s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS EXT-JOBS (captures in $out)"

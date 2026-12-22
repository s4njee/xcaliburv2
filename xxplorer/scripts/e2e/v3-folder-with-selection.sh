#!/usr/bin/env bash
# V3 (New Folder with Selection on Linux) on a private headless labwc and private bus: two of
# three files selected, Ctrl+Alt+N moves them into "New Folder With Items" and starts renaming
# it; Escape keeps the name and one Undo puts the files back and takes the folder away. Then the
# selection's menu item does the same, and the name typed is the folder's.
# Captures OUT_DIR/v3-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/v3-folder-with-selection.sh OUT_DIR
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
        grim "$out/v3-failed.png" || :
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
    wait_for items 3 || fail "the folder is listed ($(items))"
    d="$h/work"
    made="$d/New Folder With Items"
    there() { [[ -e "$1" ]] && echo yes || echo no; }

    # The key: type-ahead selects alpha, Shift+Down adds beta.
    keys a
    keys shift-down
    keys ctrl-alt-n
    for _ in {1..50}; do [[ -e "$made/alpha.txt" ]] && break; sleep 0.1; done
    [[ -e "$made/alpha.txt" && -e "$made/beta.txt" && -e "$d/gamma.txt" ]] ||
        fail "Ctrl+Alt+N moved the selection into a new folder ($(ls "$d" | tr '\n' ' '))"
    sleep 1
    shot v3-renaming
    keys escape
    sleep 0.5
    [[ -d "$made" ]] || fail "Escape kept the folder's name"
    pass "V3 Ctrl+Alt+N moves the selection into a new folder and starts renaming it"
    keys ctrl-z
    for _ in {1..50}; do [[ ! -e "$made" ]] && break; sleep 0.1; done
    [[ ! -e "$made" && -e "$d/alpha.txt" && -e "$d/beta.txt" ]] ||
        fail "one Undo put the files back ($(ls "$d" | tr '\n' ' '))"
    pass "V3 one Undo puts the files back and takes the folder away"

    # The menu: the same two, then a name.
    wait_for items 3 || fail "the three files are listed again ($(items))"
    keys a
    keys shift-down
    sleep 0.5
    shot v3-list
    read -r x y <<< "$(at v3-list beta.txt)" || fail "beta.txt is on screen"
    ptr move "$x" "$y" right-click
    sleep 1
    shot v3-menu
    read -r mx my <<< "$(at v3-menu selection)" || fail "the menu has New folder with selection"
    ptr move "$mx" "$my" click
    for _ in {1..50}; do [[ -e "$made/beta.txt" ]] && break; sleep 0.1; done
    [[ -e "$made/alpha.txt" && -e "$made/beta.txt" ]] || fail "the menu item moved both"
    sleep 1
    keys ctrl-a p i c s enter
    for _ in {1..50}; do [[ -e "$d/pics/alpha.txt" ]] && break; sleep 0.1; done
    [[ -e "$d/pics/alpha.txt" && -e "$d/pics/beta.txt" && ! -e "$made" ]] ||
        fail "the name typed is the folder's ($(ls "$d" | tr '\n' ' '))"
    pass "V3 the menu item does the same, and the name typed is kept"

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
mkdir -p "$h/work" "$W/xdg/config/xxplorer"
printf '[appearance]\ntheme = "dark"\n' > "$W/xdg/config/xxplorer/config.toml"
for f in alpha beta gamma; do printf 1 > "$h/work/$f.txt"; done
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
echo "PASS V3 New Folder with Selection (captures in $out)"

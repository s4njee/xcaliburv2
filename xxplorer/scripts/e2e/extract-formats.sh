#!/usr/bin/env bash
# Backlog EXT-FMT (plan-extract.md question 3) on a private headless labwc and private bus,
# with 7-Zip: a self-extracting setup.exe (7-Zip's console stub) and a plain program renamed
# tool.exe.
#   1. setup.exe's menu has Extract ▸ but no top-level Extract Here, and no Test Archive;
#      Extract ▸ Extract Here extracts the folder it carries,
#   2. tool.exe's Extract Here is refused as a program, and nothing is published.
# Disk images and AppImages are checked on real files by xx-ops' `real_disk_images_extract`.
# Captures OUT_DIR/fmt-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/extract-formats.sh OUT_DIR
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
        grim "$out/fmt-failed.png" || :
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

    # Rows: setup.exe 101, tool.exe 133.
    menu_on() { # ROW_Y SHOT
        ptr move 400 "$1" click
        ptr move 400 "$1" right-click
        sleep 0.5
        shot "$2"
    }
    # 1. A self-extracting setup.exe: Extract ▸ only (no Extract Here at the top), and no Test
    #    Archive in it; its Extract Here extracts the folder inside.
    menu_on 101 fmt-menu
    read -r x y < <(at fmt-menu Extract 200) || fail "the menu has Extract ▸ ($(words fmt-menu))"
    awk -F '\t' '$1 == "Here" && $3 > 200' "$W/fmt-menu.words" | grep -q . &&
        fail "a program has no Extract Here at the menu's top level ($(words fmt-menu))"
    ptr move "$x" "$y" click
    sleep 0.6
    shot fmt-sub
    grep -qE "^Test"$'\t' "$W/fmt-sub.words" && fail "no Test Archive for a program ($(words fmt-sub))"
    # The submenu opens on its first row, Extract Here (highlighted, which OCR misses).
    grep -qE "^setup/"$'\t'"|“setup/”" "$W/fmt-sub.words" || fail "Extract ▸ is open ($(words fmt-sub))"
    pass "EXT-FMT a setup .exe has Extract ▸ Extract Here, and no Test Archive"
    keys enter
    for _ in {1..80}; do [[ -f "$h/pack/sub/b.txt" ]] && break; sleep 0.1; done
    [[ "$(cat "$h/pack/sub/b.txt" 2>/dev/null)" == two ]] ||
        fail "Extract Here on setup.exe gives pack/ ($(ls "$h" | tr '\n' ' '))"
    [[ -f "$h/setup.exe" ]] || fail "setup.exe stays where it was"
    sleep 1
    shot fmt-done
    pass "EXT-FMT Extract Here on a self-extracting .exe extracts what it carries"
    keys escape
    sleep 0.8

    # 2. A plain program: refused, nothing written. Rows now: pack 101, setup.exe 133, tool.exe 165.
    menu_on 165 fmt-menu2
    read -r x y < <(at fmt-menu2 Extract 200) || fail "tool.exe's menu has Extract ▸"
    ptr move "$x" "$y" click
    sleep 0.6
    shot fmt-sub2
    grep -qE "tool/" "$W/fmt-sub2.words" || fail "Extract ▸ is open ($(words fmt-sub2))"
    keys enter
    sleep 2
    shot fmt-refused
    grep -qE "^program" "$W/fmt-refused.words" ||
        fail "the dialog says it is a program ($(words fmt-refused))"
    [[ -e "$h/tool" ]] && fail "nothing is published for a program"
    pass "EXT-FMT a plain program named .exe is refused, and nothing is written"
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
mkdir -p "$src/pack/sub"
echo one > "$src/pack/a.txt"
echo two > "$src/pack/sub/b.txt"
(cd "$src" && 7z a -bso0 -bsp0 -sfx7zCon.sfx "$h/setup.exe" pack)
cp /usr/bin/true "$h/tool.exe"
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
echo "PASS EXT-FMT (captures in $out)"

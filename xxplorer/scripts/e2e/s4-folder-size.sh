#!/usr/bin/env bash
# backlog.md S4 on a private headless labwc and private bus: what folders show in the Size
# column, `[files] folder_size` in config.toml (edited by hand here; it applies live).
#   - items (the default): "3 items"; sorting by Size puts the files' bytes first, then the
#     folders by count.
#   - size: the size of everything inside, measured in the background; sorting by Size mixes
#     folders and files by bytes. A file growing deep inside shows after F5 (sizes are cached
#     until the folder itself changes).
#   - none: a dash, and folders sort by name after the files.
#   - Settings ▸ View has the choice.
# proj holds empty/ (nothing), photos/ (a.bin 2 MB, b.bin 1 MB, sub/c.bin 0.5 MB) and notes.txt
# (2.6 MB). Rows and Size cells are read back with tesseract. Captures go to OUT_DIR/s4*.png.
# Needs labwc, grim, tesseract, magick, wayland-scanner, cc, qdbus6 and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/s4-folder-size.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    keys() { "$W/keyboard" "$@"; sleep 0.5; }
    pointer() { "$W/pointer" 1280 800 "$@"; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() { echo "FAIL $1" >> "$W/report"; cp "$W"/app*.log "$out/" 2>/dev/null; exit 1; }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    here() { locations | head -1 | cut -f1; }
    wait_for() { # COMMAND EXPECTED
        for _ in {1..50}; do [[ "$($1)" == "$2" ]] && return; sleep 0.1; done
        return 1
    }
    config() { printf '%s\n' "$@" > "$W/xdg/config/xxplorer/config.toml"; }
    # The three rows, top to bottom, as "name=size" read from enlarged crops of the Name and
    # Size columns, without spaces ("photos=3items").
    rows() {
        grim "$W/rows.png"
        local y name size line=""
        for y in 104 134 164; do
            magick "$W/rows.png" -crop 300x26+285+$((y - 13)) +repage -resize 300% -colorspace gray \
                -negate "$W/name.png"
            magick "$W/rows.png" -crop 140x26+955+$((y - 13)) +repage -resize 300% -colorspace gray \
                -negate "$W/size.png"
            name=$(tesseract "$W/name.png" stdout --psm 7 2>/dev/null | tr -d ' \n')
            size=$(tesseract "$W/size.png" stdout --psm 7 2>/dev/null | tr -d ' \n')
            line+="$name=$size;"
        done
        echo "$line"
    }
    # Until the rows read EXPECTED (within 15 s); the last reading otherwise.
    expect_rows() { # EXPECTED SHOT
        local got
        for _ in {1..30}; do
            got=$(rows)
            [[ "$got" == "$1" ]] && { cp "$W/rows.png" "$out/$2.png"; return 0; }
            sleep 0.5
        done
        cp "$W/rows.png" "$out/$2.png"
        echo "$got"
        return 1
    }
    h="$W/home"
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h/proj" >>"$W/app.log" 2>&1 &
    app=$!
    wait_for here "$h/proj" || fail "the app opens proj"
    sleep 2

    # --- items, the default --------------------------------------------------------------------
    got=$(expect_rows "empty=0items;photos=3items;notes.txt=2.6MB;" s4-items) ||
        fail "folders show their item count by default (read: $got)"
    pass "S4 by default, folders show how many items they hold"

    # Size, largest first: the file's bytes, then the folders by count.
    pointer move 1075 73 click
    got=$(expect_rows "notes.txt=2.6MB;photos=3items;empty=0items;" s4-items-sorted) ||
        fail "sorting by Size puts bytes first, then folders by count (read: $got)"
    pass "S4 sorting by Size: the files' bytes, then folders by how many items they hold"

    # --- size ------------------------------------------------------------------------------------
    config '[files]' 'folder_size = "size"'
    got=$(expect_rows "photos=3.5MB;notes.txt=2.6MB;empty=0B;" s4-size) ||
        fail "folders show the size of what is inside, sorted with the files (read: $got)"
    pass "S4 folder_size = \"size\": 3.5 MB for photos, sorted among the files by bytes"

    # A file deep inside grows: the cached size stays until F5 measures again.
    head -c 2000000 /dev/zero >> "$h/proj/photos/sub/c.bin"
    sleep 2
    got=$(rows)
    [[ "$got" == "photos=3.5MB;notes.txt=2.6MB;empty=0B;" ]] ||
        fail "a size is kept while the folder itself is unchanged (read: $got)"
    pointer move 700 500 click
    keys f5
    got=$(expect_rows "photos=5.5MB;notes.txt=2.6MB;empty=0B;" s4-size-refreshed) ||
        fail "F5 measures again (read: $got)"
    pass "S4 sizes are cached until the folder changes, and F5 measures again"

    # --- none, then back to items --------------------------------------------------------------
    config '[files]' 'folder_size = "none"'
    got=$(expect_rows "notes.txt=2.6MB;empty=—;photos=—;" s4-none) ||
        fail "with none, folders show a dash and sort by name after the files (read: $got)"
    pass "S4 folder_size = \"none\": a dash, folders after the files by name"
    config '[files]' 'folder_size = "items"'
    got=$(expect_rows "notes.txt=2.6MB;photos=3items;empty=0items;" s4-items-again) ||
        fail "back to items, the counts come back (read: $got)"
    pass "S4 switching back to items counts again"

    # --- the setting in the pane ---------------------------------------------------------------
    keys ctrl-shift-comma
    sleep 1
    grim "$out/s4-settings.png"
    magick "$out/s4-settings.png" -resize 200% -colorspace gray "$W/settings-big.png"
    pos=$(tesseract "$W/settings-big.png" stdout --psm 11 tsv 2>/dev/null |
        awk -F '\t' '{ x = int(($7 + $9 / 2) / 2) }
            $12 == "View" && x > 240 && x < 430 { print x, int(($8 + $10 / 2) / 2); exit }')
    # The pane's sections, not the window's View menu or the list's words.
    [[ -n "$pos" ]] || fail "Settings has a View section"
    pointer move $pos click
    sleep 1
    grim "$out/s4-settings-view.png"
    magick "$out/s4-settings-view.png" -resize 200% -colorspace gray "$W/view-big.png"
    words=$(tesseract "$W/view-big.png" stdout 2>/dev/null | tr -s ' \n' ' ')
    [[ "$words" == *"Folder sizes"* && "$words" == *"Number of items"* ]] ||
        fail "View has Folder sizes, set to Number of items (read: $words)"
    pass "S4 Settings ▸ View has Folder sizes"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h"/proj "$W/config" "$W/runtime" \
    "$W/xdg/"{cache,state,data,config}
mkdir -p "$h/proj/photos/sub" "$h/proj/empty" "$W/xdg/config/xxplorer"
head -c 2000000 /dev/zero > "$h/proj/photos/a.bin"
head -c 1000000 /dev/zero > "$h/proj/photos/b.bin"
head -c 500000 /dev/zero > "$h/proj/photos/sub/c.bin"
head -c 2600000 /dev/zero > "$h/proj/notes.txt"
chmod 700 "$W/runtime"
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
    XXPLORER_THEME=dark
export XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 240s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ -n "${KEEP_LOG:-}" ]] && cp "$W/labwc.log" "$KEEP_LOG"
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS S4 (captures in $out)"

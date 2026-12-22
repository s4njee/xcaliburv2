#!/usr/bin/env bash
# S16 (the view for new folders) on a private headless labwc and private bus:
#   1. With `[view] default_mode = "list"`, 22 px icons and Size and Date created as columns, a
#      folder with no view of its own opens that way, and isn't given one by opening it.
#   2. A folder with a view of its own keeps it.
#   3. Editing config.toml to icons at 128 px applies at once.
#   4. View ▸ "Use as default for new folders" writes the folder in front's view to config.toml.
#   5. Settings ▸ View has the New folders row.
# The view is read from the column headers and the status bar's zoom label ("128 px").
# Captures OUT_DIR/s16-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/settings-s16-new-folders.sh OUT_DIR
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
        grim "$out/s16-failed.png" || :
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
    wait_for items 4 || fail "the folder is listed ($(items))"
    sleep 1
    conf="$W/xdg/config/xxplorer/config.toml"
    views="$W/xdg/state/xxplorer/views"
    mode_of() { # FOLDER: its own view's mode in the views file, or nothing
        awk -F '\t' -v p="$1" '$2 == p { split($1, w, " "); print w[1] }' "$views"
    }
    here() { locations | head -1 | cut -f1; }
    # open NAME: from the work folder, into NAME (typed to select it).
    open() {
        local name=$1
        [[ "$(here)" == "$h/work" ]] || { keys backspace; wait_for here "$h/work" || fail "back up to work"; }
        # shellcheck disable=SC2046
        keys $(sed 's/./& /g' <<< "$name")
        keys enter
        wait_for here "$h/work/$name" || fail "opens $name ($(here))"
        sleep 1
    }
    words() { cut -f1 "$W/$1.words" | sort -u | tr '\n' ' '; }
    # The zoom label of the status bar: "22 px", read as "22px" or "22 px".
    zoom_is() { grep -qE "^$2(px)?[|.,]*"$'\t' "$W/$1.words"; } # SHOT SIZE
    has() { grep -qE "^$2[|.,:;]*"$'\t' "$W/$1.words"; } # SHOT WORD

    # 1. A folder with no view of its own opens in the chosen list.
    open fresh
    shot s16-fresh
    zoom_is s16-fresh 22 || fail "the chosen 22 px list icons (read: $(words s16-fresh))"
    has s16-fresh created && has s16-fresh Size || fail "the chosen columns (read: $(words s16-fresh))"
    has s16-fresh modified && fail "Date modified isn't one of the chosen columns"
    has s16-fresh Kind && fail "Kind isn't one of the chosen columns"
    [[ -z "$(mode_of "$h/work/fresh")" ]] || fail "opening a folder gives it no view of its own"
    pass "S16 a new folder opens in the chosen list: 22 px icons, Size and Date created"

    # 2. A folder with a view of its own keeps it.
    open own
    shot s16-own
    zoom_is s16-own 64 || fail "own keeps its 64 px icon view (read: $(words s16-own))"
    has s16-own Size && fail "own's icon view has no column headers"
    [[ "$(mode_of "$h/work/own")" == icons ]] || fail "own's entry is untouched ($(cat "$views"))"
    pass "S16 a folder with a view of its own keeps it"

    # 3. Edited by hand, the choice applies at once.
    sed -i 's/^default_mode = .*/default_mode = "icons"/; s/^default_icon_size = .*/default_icon_size = 128/' "$conf"
    sleep 1.5
    open fresh
    shot s16-icons
    zoom_is s16-icons 128 || fail "fresh now opens in 128 px icons (read: $(words s16-icons))"
    pass "S16 editing config.toml to 128 px icons applies at once"

    # 4. View ▸ Use as default for new folders, in own (icons, 64 px).
    open own
    for try in 1 2 3; do
        ptr move 700 600 right-click
        sleep 1
        shot s16-menu
        read -r vx vy <<< "$(at s16-menu View)"
        if [[ -n "$vx" ]]; then
            ptr move "$vx" "$vy"
            sleep 1
            shot s16-view
            read -r ax ay <<< "$(at s16-view default)"
            [[ -n "$ax" ]] && break
        fi
        keys escape
        (( try < 3 )) || fail "the empty space's View menu has Use as default for new folders"
    done
    ptr move "$((vx + 40))" "$vy"
    ptr move "$ax" "$ay" click
    for _ in {1..30}; do grep -q '^default_icon_size = 64$' "$conf" && break; sleep 0.1; done
    grep -q '^default_mode = "icons"$' "$conf" && grep -q '^default_icon_size = 64$' "$conf" ||
        fail "Use as default writes own's view ($(cat "$conf"))"
    grep -q '^default_columns = \["modified", "size", "kind"\]$' "$conf" ||
        fail "Use as default writes own's columns ($(cat "$conf"))"
    open tree
    shot s16-tree
    zoom_is s16-tree 64 || fail "a new folder now opens at 64 px (read: $(words s16-tree))"
    pass "S16 View ▸ Use as default for new folders writes this folder's view, and new folders follow"

    # 5. Settings has the row.
    keys ctrl-shift-comma
    sleep 1
    keys n e w space f o l d e r s
    sleep 1
    shot s16-settings
    seen=$(words s16-settings)
    has s16-settings Icons && [[ "$seen" == *" 64 "* && "$seen" == *Lists* ]] ||
        fail "Settings ▸ View ▸ New folders shows Icons, Icon view at 64 px and Lists at (read: $seen)"
    pass "S16 Settings ▸ View has the New folders row"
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
mkdir -p "$h" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
mkdir -p "$h/work/"{fresh,own,tree/a} "$W/xdg/config/xxplorer" "$W/xdg/state/xxplorer"
printf '[appearance]\ntheme = "dark"\n\n[view]\ndefault_mode = "list"\ndefault_icon_size = 96\ndefault_list_icon_size = 22\ndefault_columns = ["size", "created"]\n' \
    > "$W/xdg/config/xxplorer/config.toml"
for d in fresh own tree; do printf 1 > "$h/work/$d/file.txt"; done
printf 1 > "$h/work/a.txt"
# The last-used view is a plain list; own has icons of its own.
printf 'list\t\nlist\t%s\nicons\t%s\n' "$h/work" "$h/work/own" > "$W/xdg/state/xxplorer/views"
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
echo "PASS S16 new folders (captures in $out)"

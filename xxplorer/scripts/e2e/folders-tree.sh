#!/usr/bin/env bash
# The Folders tree (F7; plan §11 2026-12-03) on a private headless labwc and private bus, over a
# fixture home (Data/{Photos/raw,Projects/xxp}, Music, .config/kde) with the sidebar left in
# Folders mode and the window opened on ~/Data/Photos:
#   1. the sidebar shows the tree: Home open down to Data, Photos and Projects under it, Music
#      beside it, the hidden .config left out, Root closed,
#   2. clicking the Projects row opens ~/Data/Projects; its chevron then shows xxp,
#   3. F7 switches to Places (Gallery shows, the title reads Files) and F7 again back to the
#      tree; the choice is saved in the state file,
#   4. with the keyboard in the tree, Up moves to Photos and the view follows, Right opens it,
#      Down and Enter open raw.
# Captures OUT_DIR/folders-*.png. Needs labwc, grim, magick, tesseract, python3,
# wayland-scanner, cc, qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/folders-tree.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    h="$W/home"
    keys() { "$W/keyboard" "$@"; sleep 0.6; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.5; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/folders-failed.png" || :
        cp "$W"/app.log "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null | head -1 || :
    }
    wait_line() {
        for _ in {1..150}; do
            locations | grep -qE "$1" && return
            sleep 0.1
        done
        return 1
    }
    shot() { # OCR the sidebar (x < 230) at 2x; words with their centre and left edge.
        grim "$out/$1.png"
        magick "$out/$1.png" -crop 230x800+0+0 +repage -resize 200% "$W/$1-2x.png"
        magick "$W/$1-2x.png" -negate "$W/$1-neg.png"
        for img in "$W/$1-2x.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int(($7 + $9 / 2) / 2) "\t" int(($8 + $10 / 2) / 2) "\t" int($7 / 2) }'
        done > "$W/$1.words"
    }
    at() { # SHOT REGEX: "x y" of the first match
        local r
        r=$(awk -F '\t' -v w="^$2" '$1 ~ w { print $2, $3; exit }' "$W/$1.words")
        [[ -n "$r" ]] && echo "$r"
    }
    left() { awk -F '\t' -v w="^$2" '$1 ~ w { print $4, $3; exit }' "$W/$1.words"; }
    seen() { [[ -n "$(at "$1" "$2")" ]]; }
    find_word() { # SHOT REGEX: capture until OCR finds it (5 tries)
        for _ in 1 2 3 4 5; do
            shot "$1"
            at "$1" "$2" && return
            sleep 0.5
        done
        return 1
    }
    y_of() { at "$1" "$2" | cut -d' ' -f2; }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h/Data/Photos" >"$W/app.log" 2>&1 &
    app=$!
    sleep 2.5
    wait_line "^$h/Data/Photos"$'\t' || fail "~/Data/Photos lists ($(locations))"

    find_word folders-tree 'Projects' >/dev/null || fail "the tree lists Projects"
    for w in Folders Home Data Photos Music Root; do
        seen folders-tree "$w" || fail "the tree shows $w"
    done
    seen folders-tree '\.config' && fail ".config is hidden in ~"
    seen folders-tree 'raw' && fail "Photos (the current folder) stays closed"
    (( $(y_of folders-tree Home) < $(y_of folders-tree Data) &&
       $(y_of folders-tree Data) < $(y_of folders-tree Photos) &&
       $(y_of folders-tree Photos) < $(y_of folders-tree Projects) &&
       $(y_of folders-tree Projects) < $(y_of folders-tree Music) &&
       $(y_of folders-tree Music) < $(y_of folders-tree Root) )) ||
        fail "rows in tree order: Home, Data, Photos, Projects, Music, Root"
    (( $(left folders-tree Photos | cut -d' ' -f1) > $(left folders-tree Data | cut -d' ' -f1) )) ||
        fail "Photos is indented under Data"
    pass "Folders mode shows the tree open down to the current folder"

    ptr move $(at folders-tree Projects) click
    wait_line "^$h/Data/Projects"$'\t' || fail "clicking Projects opens it ($(locations))"
    shot folders-projects
    read -r x y < <(left folders-projects Projects)
    # The chevron sits 38 px left of the label: 16 px chevron, folder icon, gaps.
    ptr move $((x - 38)) "$y" click
    find_word folders-expanded 'xxp' >/dev/null || fail "Projects' chevron shows xxp"
    wait_line "^$h/Data/Projects"$'\t' || fail "the chevron doesn't navigate ($(locations))"
    pass "a row opens its folder; its chevron expands it"

    keys f7
    find_word folders-places 'Gallery' >/dev/null || fail "F7 shows Places"
    seen folders-places 'Folders' && fail "the sidebar's title reads Files in Places"
    keys f7
    find_word folders-back 'Root' >/dev/null || fail "F7 again shows the tree"
    [[ "$(cat "$W/xdg/state/xxplorer/sidebar")" == folders ]] || fail "the mode is saved"
    pass "F7 switches between Places and Folders, and the choice is saved"

    # F7 gave the tree the keyboard: Up moves to Photos and the view follows; Right opens it.
    keys up
    wait_line "^$h/Data/Photos"$'\t' || fail "Up moves to Photos and the view follows ($(locations))"
    keys right
    find_word folders-keys 'raw' >/dev/null || fail "Right opens Photos (raw shows)"
    keys down enter
    wait_line "^$h/Data/Photos/raw"$'\t' || fail "Down, Enter opens raw ($(locations))"
    pass "arrow keys move through the tree and Enter opens a folder"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$W/config" "$W/runtime" "$W/xdg/"{cache,state/xxplorer,data,config/xxplorer} \
    "$h/Data/Photos/raw" "$h/Data/Projects/xxp" "$h/Music" "$h/.config/kde"
chmod 700 "$W/runtime"
echo folders > "$W/xdg/state/xxplorer/sidebar"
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
timeout 120s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS Folders tree (captures in $out)"

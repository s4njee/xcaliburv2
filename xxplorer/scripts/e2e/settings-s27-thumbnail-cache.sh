#!/usr/bin/env bash
# S27 (the thumbnail cache) on a private headless labwc and private bus, with a private
# XDG_CACHE_HOME holding four thumbnails in the freedesktop folders and files beside them:
#   1. Settings ▸ Previews ▸ Cache shows the size of the four (worked out in the background).
#   2. Clear Thumbnails… asks first; Cancel keeps them.
#   3. Clear deletes the four, and nothing else: not the folders, not other files under
#      thumbnails/, not xxplorer's own cache.
# Captures OUT_DIR/s27-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/settings-s27-thumbnail-cache.sh OUT_DIR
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
        grim "$out/s27-failed.png" || :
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
    conf="$W/xdg/config/xxplorer/config.toml"
    words() { cut -f1 "$W/$1.words" | sort -u | tr '\n' ' '; }
    has() { grep -qE "^$2[|.,:;]*"$'\t' "$W/$1.words"; } # SHOT WORD
    launch() {
        "$cargo_target/debug/xxplorer" "$h/work" >>"$W/app.log" 2>&1 &
        app=$!
        sleep 3
        wait_for items 3 || fail "the folder is listed ($(items))"
        sleep 1
    }
    launch
    cache="$W/xdg/cache"
    # click SHOT WORD: the WORD tesseract reads lowest on screen (the pane's button).
    # find SHOT WORD: sets cx and cy.
    find_word() {
        local r
        r=$(grep -E "^$2[|.,:;!…]*"$'\t' "$W/$1.words" | sort -t$'\t' -k3,3n | tail -1 | cut -f2,3 | tr '\t' ' ' || :)
        [[ -n "$r" ]] || fail "$2 is on screen in $1 (read: $(words "$1"))"
        read -r cx cy <<< "$r"
    }
    click() {
        find_word "$1" "$2"
        ptr move "$cx" "$cy" click
    }
    # How many of the four seeded thumbnails are left (the app may make its own meanwhile).
    thumbs() {
        local n=0 f
        for f in normal/a.png normal/b.png large/c.png fail/gnome-thumbnail-factory/d.png; do
            [[ -f "$cache/thumbnails/$f" ]] && n=$((n + 1))
        done
        echo "$n"
    }

    # 1. The size.
    keys ctrl-shift-comma
    sleep 1
    keys c a c h e
    sleep 2
    shot s27-size
    grep -qE "^thumbnails"$'\t' "$W/s27-size.words" && has s27-size 4 ||
        fail "Cache shows 4 thumbnails (read: $(words s27-size))"
    has s27-size Clear || fail "Cache offers Clear Thumbnails (read: $(words s27-size))"
    pass "S27 Settings shows the cache: 4 thumbnails"

    # 2. It asks; Cancel keeps them.
    click s27-size Clear
    sleep 1
    shot s27-ask
    has s27-ask Delete || fail "Clear asks first (read: $(words s27-ask))"
    # OCR reads neither button; under the question, Clear starts it and Cancel follows.
    find_word s27-ask Delete
    ptr move "$((cx + 78))" "$((cy + 32))" click
    sleep 1
    [[ "$(thumbs)" == 4 ]] || fail "Cancel keeps the thumbnails ($(thumbs) left)"
    pass "S27 Clear Thumbnails asks first, and Cancel keeps them"

    # 3. Clear.
    shot s27-again
    click s27-again Clear
    sleep 1
    shot s27-confirm
    find_word s27-confirm Delete
    ptr move "$((cx + 6))" "$((cy + 32))" click
    for _ in {1..30}; do [[ "$(thumbs)" == 0 ]] && break; sleep 0.1; done
    [[ "$(thumbs)" == 0 ]] || fail "Clear deletes the thumbnails ($(thumbs) left)"
    for kept in thumbnails/notes.txt thumbnails/normal/partial.tmp thumbnails/other/a.png \
        xxplorer/full/z.png; do
        [[ -f "$cache/$kept" ]] || fail "Clear leaves $kept alone"
    done
    for folder in normal large fail/gnome-thumbnail-factory; do
        [[ -d "$cache/thumbnails/$folder" ]] || fail "Clear keeps the folder $folder"
    done
    sleep 1
    shot s27-cleared
    has s27-cleared Cleared || fail "the row says what was cleared (read: $(words s27-cleared))"
    pass "S27 Clear deletes the four thumbnails and nothing else"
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
mkdir -p "$h/work" "$W/xdg/config/xxplorer" "$W/xdg/state/xxplorer"
printf '[appearance]\ntheme = "dark"\n' > "$W/xdg/config/xxplorer/config.toml"
for n in alpha bravo charlie; do printf 'some text\n' > "$h/work/$n.txt"; done
c="$W/xdg/cache"
mkdir -p "$c/thumbnails/"{normal,large,other,fail/gnome-thumbnail-factory} "$c/xxplorer/full"
for f in normal/a.png normal/b.png large/c.png fail/gnome-thumbnail-factory/d.png; do
    head -c 100000 /dev/zero > "$c/thumbnails/$f"
done
for f in thumbnails/notes.txt thumbnails/normal/partial.tmp thumbnails/other/a.png xxplorer/full/z.png; do
    printf x > "$c/$f"
done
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
echo "PASS S27 thumbnail cache (captures in $out)"

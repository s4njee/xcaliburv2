#!/usr/bin/env bash
# S15 (per-folder or global views) on a private headless labwc and private bus: View ▸ "Apply to
# all sub-folders" gives a sub-folder with a view of its own this folder's; Settings ▸ View ▸
# Folder views forgets every folder's view after asking, and Undo brings them back.
# Captures OUT_DIR/s15-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/settings-s15-folder-views.sh OUT_DIR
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
        grim "$out/s15-failed.png" || :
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
    wait_for items 2 || fail "the folder is listed ($(items))"
    sleep 1
    views="$W/xdg/state/xxplorer/views"
    mode_of() { # FOLDER: its own view's mode in the views file, or nothing
        awk -F '\t' -v p="$1" '$2 == p { split($1, w, " "); print w[1] }' "$views"
    }
    folders() { awk -F '\t' '$2 ~ /^\// { n++ } END { print n + 0 }' "$views"; }
    [[ "$(mode_of "$h/work/sub/deep")" == icons ]] || fail "the deep folder starts with icons ($(cat "$views"))"

    # View ▸ Apply to all sub-folders, from the empty space's menu.
    # The first right-click after the window appears is sometimes lost: try again.
    for try in 1 2 3; do
        ptr move 700 600 right-click
        sleep 1
        shot s15-menu
        read -r vx vy <<< "$(at s15-menu View)"
        if [[ -n "$vx" ]]; then
            ptr move "$vx" "$vy"
            sleep 1
            shot s15-view
            read -r ax ay <<< "$(at s15-view sub-folders)"
            [[ -n "$ax" ]] && break
        fi
        keys escape
        (( try < 3 )) || fail "the empty space's View menu has Apply to all sub-folders"
    done
    ptr move "$((vx + 40))" "$vy"
    ptr move "$ax" "$ay" click
    for _ in {1..30}; do [[ "$(mode_of "$h/work/sub/deep")" == list ]] && break; sleep 0.1; done
    [[ "$(mode_of "$h/work/sub/deep")" == list ]] ||
        fail "Apply to all sub-folders gives the deep folder this view ($(cat "$views"))"
    [[ "$(mode_of "$h/other")" == icons ]] || fail "a folder elsewhere keeps its own view"
    pass "S15 Apply to all sub-folders gives the folders below this one's view, and none elsewhere"

    # Settings: forget, after asking; then Undo.
    before=$(folders)
    keys ctrl-shift-comma
    sleep 1
    keys f o r g e t
    sleep 1
    shot s15-settings
    read -r fx fy <<< "$(at s15-settings Forget)"
    [[ -n "$fx" ]] || fail "Settings has Forget All Folders' Views…"
    ptr move "$fx" "$fy" click
    sleep 0.8
    shot s15-confirm
    [[ "$(folders)" == "$before" ]] || fail "asking changes nothing"
    # OCR reads neither button here (white on red, and Cancel): the Forget button is right
    # under the question's first word.
    read -r qx qy <<< "$(at s15-confirm Forget)"
    [[ -n "$qx" ]] || fail "the confirmation asks to forget"
    ptr move "$((qx + 8))" "$((qy + 30))" click
    for _ in {1..30}; do [[ "$(folders)" == 0 ]] && break; sleep 0.1; done
    [[ "$(folders)" == 0 ]] || fail "Forget leaves no folder with a view ($(cat "$views"))"
    pass "S15 Forget asks first, then forgets all $before folders' views"
    sleep 0.5
    shot s15-forgotten
    read -r ux uy <<< "$(at s15-forgotten Undo)"
    [[ -n "$ux" ]] || fail "Undo is offered"
    ptr move "$ux" "$uy" click
    for _ in {1..30}; do [[ "$(folders)" == "$before" ]] && break; sleep 0.1; done
    [[ "$(folders)" == "$before" && "$(mode_of "$h/other")" == icons ]] ||
        fail "Undo brings the views back ($(cat "$views"))"
    pass "S15 Undo brings the $before views back"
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
mkdir -p "$h/work/sub/deep" "$h/other" "$W/xdg/config/xxplorer" "$W/xdg/state/xxplorer"
printf '[appearance]\ntheme = "dark"\n' > "$W/xdg/config/xxplorer/config.toml"
printf 1 > "$h/work/a.txt"
printf 'list\t\nlist\t%s\nicons\t%s\nicons\t%s\n' "$h/work" "$h/work/sub/deep" "$h/other" \
    > "$W/xdg/state/xxplorer/views"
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
echo "PASS S15 folder views (captures in $out)"

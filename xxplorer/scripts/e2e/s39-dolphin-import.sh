#!/usr/bin/env bash
# backlog S39 on a private headless labwc and private bus: with Dolphin's dolphinrc, kiorc,
# global view properties and kservicemenurc in the private XDG folders, Settings ▸ Advanced ▸
# "Import Dolphin's Settings" writes the mapped keys to config.toml (keeping its comment and a
# config.toml.bak) and says what changed and what has no equivalent.
# Captures OUT_DIR/s39-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/s39-dolphin-import.sh OUT_DIR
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
        grim "$out/s39-failed.png" || :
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
    "$cargo_target/debug/xxplorer" "$h" >"$W/app.log" 2>&1 &
    app=$!
    sleep 3
    wait_for items 2 || fail "the home folder is listed ($(items))"
    conf="$W/xdg/config/xxplorer/config.toml"

    keys ctrl-shift-comma
    sleep 1
    keys d o l p h i n enter
    sleep 0.8
    shot s39-advanced
    pos=$(at s39-advanced Import) || fail "Advanced has Import Dolphin's Settings"
    read -r x y <<< "$pos"
    ptr move "$x" "$y" click
    for _ in {1..30}; do grep -q '^startup_split = true' "$conf" 2>/dev/null && break; sleep 0.1; done
    sleep 0.6
    shot s39-imported
    for line in 'startup_split = true' 'tooltips = false' 'natural_sort = false' \
        'case_sensitive = true' 'show_hidden = true' 'delete = false' 'open = "app"' \
        "startup = \"$h/Work\""; do
        grep -qF "$line" "$conf" || fail "config.toml has $line ($(cat "$conf"))"
    done
    grep -q '^# mine' "$conf" || fail "comments stay"
    [[ -f "$conf.bak" ]] || fail "the file as it was is kept"
    grep -q "^Changed:" "$W/s39-imported.words" || fail "the pane says what changed"
    grep -q "^equivalent" "$W/s39-imported.words" || fail "the pane says what had no match"
    pass "Import Dolphin's Settings maps dolphinrc, kiorc and the global view, and reports"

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
printf a > "$h/a.txt"
mkdir -p "$W/xdg/config/xxplorer" "$h/Work" "$W/xdg/data/dolphin/view_properties/global"
printf '# mine\n[appearance]\ntheme = "dark"\n' > "$W/xdg/config/xxplorer/config.toml"
cat > "$W/xdg/config/dolphinrc" <<INI
[General]
RememberOpenedTabs=false
HomeUrl=file://$h/Work
SplitView=true
ShowToolTips=false
SortingChoice=CaseSensitiveSorting
BrowseThroughArchives=false
ShowStatusBar=false
INI
printf '[Confirmations]\nConfirmDelete=false\n' > "$W/xdg/config/kiorc"
printf '[Dolphin]\nHiddenFilesShown=true\n' > "$W/xdg/data/dolphin/view_properties/global/.directory"
printf '[Show]\ncompressfileitemaction=false\n' > "$W/xdg/config/kservicemenurc"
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
echo "PASS S39 Dolphin import (captures in $out)"

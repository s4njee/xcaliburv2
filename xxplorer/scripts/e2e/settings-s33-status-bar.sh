#!/usr/bin/env bash
# Settings backlog S33 (status bar) on a private headless labwc and private bus, switching
# `[statusbar] mode` in config.toml as Settings would: the full bar has the path, counts and zoom
# slider; the compact one only the counts and selection; with it hidden the window title says
# the selection, and a notice (Ctrl+C's "Copied") still shows in a slim bar.
# Captures OUT_DIR/s33-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/settings-s33-status-bar.sh OUT_DIR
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
        grim "$out/s33-failed.png" || :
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
    title() { "$W/titles" | awk -F '\t' '$1 == "dev.xxplorer.Xxplorer" { print $2 }'; }
    # The words OCR finds in the bottom 40 px, where the status bar is.
    bottom() { # SHOT
        shot "$1"
        awk -F '\t' '$3 > 760 { print $1 }' "$W/$1.words" | sort -u | tr '\n' ' '
    }
    mode() { # MODE: the setting, as Settings would save it; the app reads the file again.
        printf '[statusbar]\nmode = "%s"\n' "$1" > "$W/xdg/config/xxplorer/config.toml"
        sleep 1.5
    }
    keys a

    words=$(bottom s33-full)
    [[ "$words" == *items* && "$words" == *home* && "$words" == *px* ]] ||
        fail "the full bar has the path, the counts and the zoom size: $words"
    pass "S33 the full bar shows the path, the counts and the zoom slider"

    mode compact
    words=$(bottom s33-compact)
    [[ "$words" == *items* && "$words" == *selected* ]] ||
        fail "the compact bar has the counts and selection: $words"
    [[ "$words" != *home* && "$words" != *px* ]] ||
        fail "the compact bar has no path or zoom slider: $words"
    pass "S33 the compact bar keeps the counts and selection, without the path or zoom"

    mode hidden
    words=$(bottom s33-hidden)
    [[ "$words" != *items* && "$words" != *selected* ]] || fail "no status bar: $words"
    got=$(title)
    [[ "$got" == "Home — 1 selected · a.txt · 2.3 KB — xxplorer" ]] ||
        fail "the title has the selection: '$got'"
    pass "S33 with the bar hidden, the title says the selection ('$got')"
    keys ctrl-c
    words=$(bottom s33-notice)
    [[ "$words" == *Copied* ]] || fail "a notice still shows: $words"
    pass "S33 with the bar hidden, a notice still shows in a slim bar"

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
printf '%*s' 2300 '' > "$h/a.txt"
printf b > "$h/b.txt"
mkdir -p "$W/xdg/config/xxplorer"
printf '[statusbar]\nmode = "full"\n' > "$W/xdg/config/xxplorer/config.toml"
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
build titles toplevel-titles.c wlr-foreign-toplevel-management-unstable-v1.xml toplevel -lwayland-client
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
echo "PASS S33 status bar (captures in $out)"

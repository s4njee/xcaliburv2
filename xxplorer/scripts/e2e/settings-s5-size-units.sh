#!/usr/bin/env bash
# backlog.md S5 on a private headless labwc and private bus: the units sizes are written in,
# `[files] size_units` in config.toml (edited by hand here; it applies live).
#   - decimal (the default): 5,242,880 bytes are "5.2 MB".
#   - binary: "5.0 MiB".
#   - plasma: as kdeglobals' `[Locale] BinaryUnitDialect` (KFormat's): 1 (JEDEC) is "5.0 MB",
#     0 is "5.0 MiB"; a change to kdeglobals applies live.
#   - Settings ▸ View ▸ Size units picks one and saves it.
# proj holds a.bin (5 MiB) and b.txt (1.5 KiB). Size cells are read back with tesseract.
# Captures go to OUT_DIR/s5*.png. Needs labwc, grim, tesseract, magick, wayland-scanner, cc,
# qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/settings-s5-size-units.sh OUT_DIR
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
    # Plasma's unit dialect, as System Settings would write kdeglobals: by rename.
    plasma() { # DIALECT
        printf '[Locale]\nBinaryUnitDialect=%s\n' "$1" > "$W/xdg/config/kdeglobals.new"
        mv "$W/xdg/config/kdeglobals.new" "$W/xdg/config/kdeglobals"
    }
    big() { # SHOT: the screen enlarged and in grey, for words in Settings
        grim "$out/$1.png"
        magick "$out/$1.png" -resize 200% -colorspace gray "$W/$1-big.png"
    }
    at() { # SHOT WORD: where WORD is, in screen pixels
        tesseract "$W/$1-big.png" stdout --psm 11 tsv 2>/dev/null |
            awk -F '\t' -v w="$2" '$12 == w { print int(($7 + $9 / 2) / 2), int(($8 + $10 / 2) / 2); exit }'
    }
    # The two rows, top to bottom, as "name=size" read from enlarged crops of the Name and
    # Size columns, without spaces ("a.bin=5.2MB").
    rows() {
        grim "$W/rows.png"
        local y name size line=""
        for y in 104 134; do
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

    got=$(expect_rows "a.bin=5.2MB;b.txt=1.5KB;" s5-decimal) ||
        fail "sizes are decimal by default (read: $got)"
    pass "S5 by default sizes are decimal: 5.2 MB"
    config '[files]' 'size_units = "binary"'
    got=$(expect_rows "a.bin=5.0MiB;b.txt=1.5KiB;" s5-binary) ||
        fail "size_units = binary writes KiB and MiB (read: $got)"
    pass "S5 size_units = \"binary\": 5.0 MiB, live"
    plasma 1
    config '[files]' 'size_units = "plasma"'
    got=$(expect_rows "a.bin=5.0MB;b.txt=1.5KB;" s5-plasma-jedec) ||
        fail "Plasma's JEDEC dialect writes KB of 1,024 bytes (read: $got)"
    pass "S5 size_units = \"plasma\" follows kdeglobals' BinaryUnitDialect=1: 5.0 MB"
    plasma 0
    got=$(expect_rows "a.bin=5.0MiB;b.txt=1.5KiB;" s5-plasma-iec) ||
        fail "a change to kdeglobals applies live (read: $got)"
    pass "S5 Plasma's dialect changing to binary applies live: 5.0 MiB"

    # --- the setting in the pane ---------------------------------------------------------------
    keys ctrl-shift-comma
    sleep 1
    keys u n i t s
    sleep 1
    big s5-settings
    pos=$(at s5-settings Plasma)
    [[ -n "$pos" ]] || fail "Settings has Size units, set to As Plasma"
    pointer move $pos click
    sleep 0.8
    big s5-settings-open
    pos=$(at s5-settings-open Decimal)
    [[ -n "$pos" ]] || fail "the choices include Decimal"
    pointer move $pos click
    sleep 0.5
    keys escape
    got=$(expect_rows "a.bin=5.2MB;b.txt=1.5KB;" s5-picked) ||
        fail "picking Decimal in Settings applies (read: $got)"
    grep -q '^size_units = "decimal"' "$W/xdg/config/xxplorer/config.toml" ||
        fail "picking Decimal saves it ($(cat "$W/xdg/config/xxplorer/config.toml"))"
    pass "S5 Settings ▸ View ▸ Size units: picking Decimal applies and is saved"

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
mkdir -p "$h/proj" "$W/xdg/config/xxplorer"
head -c 5242880 /dev/zero > "$h/proj/a.bin"
head -c 1536 /dev/zero > "$h/proj/b.txt"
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
echo "PASS S5 (captures in $out)"

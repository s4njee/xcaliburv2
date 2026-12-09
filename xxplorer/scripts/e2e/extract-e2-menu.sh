#!/usr/bin/env bash
# plan-extract.md E2 on a private headless labwc and private bus: right-click each archive →
# Extract Here, for 7z, RAR, zip, tar.zst and tar.gz. Each archive holds one folder, "tree", so
# Extract Here publishes "tree", then "tree (2)"… (never into a wrapper folder, never over an
# existing one). Then Ctrl+Z undoes the last extraction, and Extract ▸ Extract to "e/" makes a
# folder named after the archive.
# Captures OUT_DIR/e2-*.png. Needs labwc, grim, tesseract, bsdtar, 7z, python3,
# wayland-scanner, cc, qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/extract-e2-menu.sh OUT_DIR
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
        grim "$out/e2-failed.png" || :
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
        magick "$out/$1.png" -negate "$W/$1-neg.png"
        for img in "$out/$1.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }'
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
    # Archives sort after folders: a.7z b.rar c.zip d.tar.zst e.tar.gz. Each extraction adds a
    # folder above them, so row i of n folders is at y = 101 + 32 × (n + i).
    wait_for items 5 || fail "the five archives are listed ($(items))"
    n=0
    for archive in a.7z b.rar c.zip d.tar.zst e.tar.gz; do
        i=$(( $(printf '%s\n' a.7z b.rar c.zip d.tar.zst e.tar.gz | grep -n "^$archive$" | cut -d: -f1) - 1 ))
        y=$((101 + 32 * (n + i)))
        ptr move 400 "$y" click
        ptr move 400 "$y" right-click
        sleep 0.5
        shot "e2-menu-$archive"
        pos=$(at "e2-menu-$archive" Here) || fail "$archive: the menu has Extract Here"
        read -r x yy <<< "$pos"
        ptr move "$x" "$yy" click
        expected=$([[ $n == 0 ]] && echo tree || echo "tree ($((n + 1)))")
        for _ in {1..80}; do [[ -f "$h/$expected/a.txt" ]] && break; sleep 0.1; done
        [[ "$(cat "$h/$expected/a.txt" 2>/dev/null)" == "from $archive" ]] ||
            fail "$archive: Extract Here made “$expected” ($(ls "$h" | tr '\n' ' '))"
        n=$((n + 1))
        wait_for items $((5 + n)) || fail "$archive: the new folder is listed ($(items))"
        # The Extract dialog (E3) stays open over the list: close it.
        sleep 0.6
        keys escape
        pass "Extract Here on $archive → “$expected”"
    done
    [[ ! -e "$h/a" && ! -e "$h/b" ]] || fail "no wrapper folders named after the archives"

    keys ctrl-z
    for _ in {1..50}; do [[ ! -e "$h/tree (5)" ]] && break; sleep 0.1; done
    [[ ! -e "$h/tree (5)" ]] || fail "Ctrl+Z undoes the last extraction"
    pass "Ctrl+Z moves the last extraction's output to the Trash"
    n=$((n - 1))

    # Extract ▸ Extract to "e/" on e.tar.gz (the last archive).
    wait_for items $((5 + n)) || fail "listing settled after undo ($(items))"
    y=$((101 + 32 * (n + 4)))
    ptr move 400 "$y" click
    ptr move 400 "$y" right-click
    sleep 0.5
    shot e2-submenu
    pos=$(at e2-submenu Extract) || fail "the menu has Extract ▸"
    read -r x yy <<< "$pos"
    # The second "Extract" word on screen is the submenu row (the first is Extract Here).
    # Extract ▸ is the lower of the two "Extract" rows (Extract Here is above it).
            pos=$(grep "^Extract"$'\t' "$W/e2-submenu.words" | sort -t$'\t' -k3,3n | tail -1 | cut -f2,3 | tr '\t' ' ')
            [[ -n "$pos" ]] || fail "the Extract ▸ row"
            read -r x yy <<< "$pos"
    ptr move "$x" "$yy" click
    sleep 0.5
    shot e2-submenu-open
    pos=$(grep "^to"$'\t' "$W/e2-submenu-open.words" | head -1 | cut -f2,3 | tr '\t' ' ') && [[ -n "$pos" ]] || fail "the submenu has Extract to “e/”"
    read -r x yy <<< "$pos"
    ptr move "$x" "$yy" click
    for _ in {1..80}; do [[ -f "$h/e/tree/a.txt" ]] && break; sleep 0.1; done
    [[ -f "$h/e/tree/a.txt" ]] || fail "Extract to “e/” made e/tree ($(ls "$h" | tr '\n' ' '))"
    sleep 0.6
    keys escape
    pass "Extract ▸ Extract to “e/” makes a folder named after the archive"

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
mkdir -p "$h" "$src" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
pack() { # ARCHIVE: a tree/a.txt saying which archive it came from
    rm -rf "$src/tree"
    mkdir -p "$src/tree"
    printf 'from %s' "$1" > "$src/tree/a.txt"
}
pack a.7z && (cd "$src" && 7z a -t7z -bd "$h/a.7z" tree >/dev/null)
pack c.zip && (cd "$src" && bsdtar -cf "$h/c.zip" --format zip tree)
pack d.tar.zst && (cd "$src" && bsdtar -cf "$h/d.tar.zst" --zstd tree)
pack e.tar.gz && (cd "$src" && bsdtar -czf "$h/e.tar.gz" tree)
# RAR: no free writer; a stored RAR 4 archive, built here.
python3 - "$h/b.rar" <<'PY'
import struct, sys, zlib
def block(body):
    return struct.pack('<H', zlib.crc32(body) & 0xffff) + body
out = b'Rar!\x1a\x07\x00' + block(b'\x73' + struct.pack('<HH', 0, 13) + b'\0' * 6)
for name, data, mode, flags in [(b'tree', b'', 0o040755, 0x80e0), (b'tree/a.txt', b'from b.rar', 0o100644, 0x8000)]:
    h = b'\x74' + struct.pack('<HH', flags, 32 + len(name))
    h += struct.pack('<IIBIIBBHI', len(data), len(data), 3, zlib.crc32(data), 0x5a210000, 20, 0x30, len(name), mode)
    out += block(h + name) + data
out += block(b'\x7b' + struct.pack('<HH', 0x4000, 7))
open(sys.argv[1], 'wb').write(out)
PY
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
echo "PASS E2 extract menu (captures in $out)"

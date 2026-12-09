#!/usr/bin/env bash
# plan-extract.md E4's exit, from the menu, on a private headless labwc and private bus:
# Shift+F10 ▸ Extract Here on
#   - an encrypted RAR 5 (the dialog asks; the password is typed),
#   - the middle volume of a split RAR 5 set (set.part2.rar),
#   - the second volume of a split 7z (s7.7z.002).
# RAR fixtures come from scripts/e2e/make-rar5.py (no free RAR writer exists).
# Captures OUT_DIR/e4-rar-*.png. Needs labwc, grim, magick, tesseract, 7z, unrar, python3 with cryptography, wayland-scanner, cc,
# qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/extract-e4-rar.sh OUT_DIR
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
        grim "$out/e4-rar-failed.png" || :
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
    wait_for items 7 || fail "the archives are listed ($(items))"
    here() { # ARCHIVE: select it, Shift+F10, Extract Here
        "$cargo_target/debug/xxplorer" --select "$h/$1" >/dev/null 2>&1
        sleep 0.8
        keys shift-f10
        sleep 0.5
        shot "e4-rar-menu-$1"
        pos=$(at "e4-rar-menu-$1" Here) || fail "$1: the menu has Extract Here"
        read -r x y <<< "$pos"
        ptr move "$x" "$y" click
    }

    here enc.rar
    sleep 1.5
    shot e4-rar-asked
    grep -q "^encrypted" "$W/e4-rar-asked.words" || fail "enc.rar: the dialog asks for the password"
    keys h o r s e enter
    for _ in {1..80}; do [[ -f "$h/tree/a.txt" ]] && break; sleep 0.1; done
    [[ "$(cat "$h/tree/a.txt" 2>/dev/null)" == "from rar" ]] || fail "enc.rar extracts tree/a.txt ($(ls "$h" | tr '\n' ' '))"
    sleep 0.5
    keys escape
    pass "an encrypted RAR extracts from the menu with the password typed in the dialog"

    here set.part2.rar
    for _ in {1..80}; do [[ -f "$h/big.bin" ]] && break; sleep 0.1; done
    sleep 0.5
    cmp -s "$h/big.bin" "$W/big.bin" || fail "set.part2.rar extracts the whole big.bin"
    keys escape
    pass "a split RAR set extracts from its middle volume"

    here s7.7z.002
    for _ in {1..80}; do [[ -f "$h/seven.bin" ]] && break; sleep 0.1; done
    sleep 0.5
    cmp -s "$h/seven.bin" "$W/seven.bin" || fail "s7.7z.002 extracts the whole seven.bin"
    keys escape
    pass "a split 7z extracts from its second volume"
    ! grep -rqa horse "$W/xdg" "$W/app.log" || fail "the password was written somewhere"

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
rar5="$root/scripts/e2e/make-rar5.py"
python3 -I "$rar5" enc "$h/enc.rar" horse "tree/a.txt=from rar"
python3 -I "$rar5" split "$h/set" 3 big.bin 300000
python3 -I "$rar5" split "$W/one" 1 big.bin 300000 && unrar p -inul "$W/one.part1.rar" > "$W/big.bin"
head -c 300000 /dev/urandom > "$src/seven.bin"
cp "$src/seven.bin" "$W/seven.bin"
(cd "$src" && 7z a -t7z -mx0 -v128k -bd "$h/s7.7z" seven.bin >/dev/null)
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
echo "PASS E4 RAR and split sets from the menu (captures in $out)"

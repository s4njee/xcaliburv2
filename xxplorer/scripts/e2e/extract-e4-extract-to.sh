#!/usr/bin/env bash
# plan-extract.md E4 on a private headless labwc and private bus: Extract ▸ Extract To… on an
# AES zip opens the options dialog with a password field (the archive is encrypted); the folder
# is renamed to "out", the password typed, Enter: out/tree/a.txt appears, and "Open the
# destination when done" shows it in the file view.
# Captures OUT_DIR/e4-to-*.png. Needs labwc, grim, magick, tesseract, 7z, wayland-scanner, cc,
# qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/extract-e4-extract-to.sh OUT_DIR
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
        grim "$out/e4-to-failed.png" || :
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
    wait_for items 1 || fail "the archive is listed ($(items))"
    ptr move 400 101 click
    ptr move 400 101 right-click
    sleep 0.5
    shot e4-to-menu
    pos=$(grep "^Extract"$'\t' "$W/e4-to-menu.words" | sort -t$'\t' -k3,3n | tail -1 | cut -f2,3 | tr '\t' ' ')
    [[ -n "$pos" ]] || fail "the Extract ▸ row"
    read -r x y <<< "$pos"
    ptr move "$x" "$y" click
    sleep 0.5
    shot e4-to-sub
    pos=$(at e4-to-sub 'To(…|\.\.\.)?') || fail "the submenu has Extract To…"
    read -r x y <<< "$pos"
    ptr move "$x" "$y" click
    sleep 1.5
    shot e4-to-options
    grep -q "^encrypted" "$W/e4-to-options.words" || fail "the options dialog asks for the password"
    grep -q "^encoding" "$W/e4-to-options.words" || fail "a zip offers the filename encoding"
    pass "Extract To… opens the options dialog, with a password field and the encoding"

    pos=$(at e4-to-options secret) || fail "the folder name field shows “secret”"
    read -r x y <<< "$pos"
    ptr move "$x" "$y" click
    keys ctrl-a o u t
    pos=$(grep -E "^Password"$'\t' "$W/e4-to-options.words" | sort -t$'\t' -k3,3n | tail -1 | cut -f2,3 | tr '\t' ' ')
    [[ -n "$pos" ]] || fail "the password field"
    read -r x y <<< "$pos"
    ptr move "$x" "$y" click
    # Open the destination when done.
    pos=$(at e4-to-options Open) || fail "the Open the destination checkbox"
    read -r ox oy <<< "$pos"
    keys h o r s e
    ptr move "$((ox - 40))" "$oy" click
    keys enter
    for _ in {1..80}; do [[ -f "$h/out/tree/a.txt" ]] && break; sleep 0.1; done
    sleep 1.5
    shot e4-to-done
    [[ "$(cat "$h/out/tree/a.txt" 2>/dev/null)" == secret ]] || fail "Extract To… made out/tree ($(ls "$h" | tr '\n' ' '))"
    pass "the folder name and password from the dialog are used"
    sel=$(locations | head -1 | cut -f3)
    [[ "$sel" == *"/out" ]] || fail "the destination is shown with the output selected ($(locations | head -1))"
    pass "“Open the destination when done” selects the output"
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
printf secret > "$src/tree/a.txt"
(cd "$src" && 7z a -tzip -mem=AES256 -phorse -bd "$h/secret.zip" tree >/dev/null)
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
echo "PASS E4 Extract To… (captures in $out)"

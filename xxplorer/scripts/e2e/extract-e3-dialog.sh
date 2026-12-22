#!/usr/bin/env bash
# plan-extract.md E3 on a private headless labwc and private bus: the Extract dialog.
#   1. Extract Here on a 100,000-file archive opens the dialog: its title, a console with `ok`
#      lines on a near-black background (pixel sample), a progress bar; memory stays bounded.
#   2. Done: Show in Folder selects the output (D-Bus `Locations`).
#   3. Cancel during a second extraction publishes nothing and leaves no staging.
#   4. Test Archive on a damaged archive reports the damage in the console.
# Captures OUT_DIR/e3-*.png. Needs labwc, grim, magick, tesseract, bsdtar, python3,
# wayland-scanner, cc, qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/extract-e3-dialog.sh OUT_DIR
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
        grim "$out/e3-failed.png" || :
        cp "$W"/app*.log "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    here() { locations | head -1 | cut -f1; }
    selected() { locations | head -1 | cut -f3- | tr '\t' '\n' | sed '/^$/d'; }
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
    seen() { grep -qE "^$2[|.,:;!]*"$'\t' "$W/$1.words"; }
    rss() { awk '/VmRSS/ { print int($2 / 1024) }' "/proc/$app/status"; }
    menu_pick() { # ROW_Y WORD [SUBMENU_WORD]
        ptr move 400 "$1" click
        ptr move 400 "$1" right-click
        sleep 0.5
        shot e3-menu
        if [[ -n "${3:-}" ]]; then
            # Extract ▸ is the lower of the two "Extract" rows (Extract Here is above it).
            pos=$(grep "^Extract"$'\t' "$W/e3-menu.words" | sort -t$'\t' -k3,3n | tail -1 | cut -f2,3 | tr '\t' ' ')
            [[ -n "$pos" ]] || fail "the Extract ▸ row"
            read -r x y <<< "$pos"
            ptr move "$x" "$y" click
            sleep 0.5
            shot e3-submenu
            pos=$(at e3-submenu "$3") || fail "the submenu has $3"
            read -r x y <<< "$pos"
        else
            # The WORD on Extract Here's row: the menu also has Open Terminal Here.
            top=$(awk -F '\t' '$1 == "Extract" && (t == "" || $3 < t) { t = $3 } END { print t }' "$W/e3-menu.words")
            pos=$(awk -F '\t' -v w="^$2[|.,:;!]*$" -v y="${top:-0}" \
                '$1 ~ w && $3 - y <= 4 && y - $3 <= 4 { print $2, $3; exit }' "$W/e3-menu.words")
            [[ -n "$pos" ]] || fail "the menu has Extract $2"
            read -r x y <<< "$pos"
        fi
        ptr move "$x" "$y" click
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h" >"$W/app.log" 2>&1 &
    app=$!
    # Under load the window can take seconds to show: wait until the app answers on D-Bus.
    for _ in {1..150}; do [[ -n "$(here)" ]] && break; sleep 0.1; done
    sleep 2
    before=$(rss)
    # Rows: big.tar.zst (101), damaged.tar.gz (133).
    menu_pick 101 Here
    sleep 1.5
    shot e3-running
    seen e3-running Extracting || fail "the dialog opens, titled Extracting"
    seen e3-running ok || fail "the console lists members (ok lines)"
    # Console background: sample a pixel in the console's padding (left edge of the log).
    pos=$(at e3-running ok) || fail "an ok line to sample beside"
    read -r ox oy <<< "$pos"
    bg=$(magick "$out/e3-running.png" -crop "1x1+$((ox - 12))+$oy" -format '%[fx:int(255*r)],%[fx:int(255*g)],%[fx:int(255*b)]' info:)
    IFS=, read -r r g b <<< "$bg"
    ((r < 20 && g < 20 && b < 20)) || fail "the console is near-black (sampled $bg)"
    pass "Extract Here opens the dialog: title, ok lines, near-black console ($bg)"

    for _ in {1..600}; do [[ -d "$h/big" && -f "$h/big/d99/f999" ]] && break; sleep 0.1; done
    sleep 1.5
    shot e3-done
    seen e3-done Done || fail "the dialog says Done"
    after=$(rss)
    ((after - before < 200)) || fail "memory stays bounded (RSS grew ${after}-${before} MiB)"
    pass "100,000 files extracted; RSS grew $((after - before)) MiB"
    # OCR misses the buttons with a fill. Show in Folder is the second one after "Open log", whose
    # "log" is the right-most.
    pos=$(grep "^log"$'\t' "$W/e3-done.words" | sort -t$'\t' -k2,2n | tail -1 | cut -f2,3 | tr '\t' ' ')
    [[ -n "$pos" ]] || fail "the dialog's Open log button"
    read -r x y <<< "$pos"
    x=$((x + 177))
    ptr move "$x" "$y" click
    for _ in {1..30}; do [[ "$(selected)" == "$h/big" ]] && break; sleep 0.1; done
    [[ "$(selected)" == "$h/big" ]] || fail "Show in Folder selects the output (selected: $(selected))"
    pass "Show in Folder selects the output"

    # Rows now: big/ (101), big.tar.zst (133), damaged.tar.gz (165).
    menu_pick 133 Here
    sleep 0.6
    shot e3-cancel
    pos=$(at e3-cancel Cancel) || fail "Cancel while running"
    read -r x y <<< "$pos"
    ptr move "$x" "$y" click
    sleep 2
    shot e3-cancelled
    [[ ! -e "$h/big (2)" ]] || fail "Cancel publishes nothing"
    ! ls -a "$h" | grep -q '^\.xxpart-archive-' || fail "Cancel leaves no staging"
    ! seen e3-cancelled Retry || fail "a cancel isn't shown as a failure (no Retry)"
    seen e3-cancelled Cancelled || seen e3-cancelled cancelled || fail "the dialog says Cancelled"
    # The right-most "Close" is the button (the other is "Close when done").
    pos=$(grep "^Close"$'\t' "$W/e3-cancelled.words" | sort -t$'\t' -k2,2n | tail -1 | cut -f2,3 | tr '\t' ' ')
    [[ -n "$pos" ]] || fail "Close after cancelling"
    read -r x y <<< "$pos"
    ptr move "$x" "$y" click
    pass "Cancel publishes nothing and leaves no staging"

    # Test Archive on damaged.tar.gz (row 165).
    menu_pick 165 - Test
    sleep 2
    shot e3-test
    seen e3-test Testing || fail "the Test dialog opens"
    seen e3-test error || seen e3-test damaged || seen e3-test Failed: || fail "damage is reported"
    pass "Test Archive reports the damaged archive"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h" "$W/src/big" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
# 100 folders × 1000 small files.
python3 - "$W/src/big" <<'PY'
import os, sys
root = sys.argv[1]
for d in range(100):
    p = os.path.join(root, f"d{d}")
    os.mkdir(p)
    for f in range(1000):
        with open(os.path.join(p, f"f{f}"), "w") as fh:
            fh.write(f"{d}/{f}\n")
PY
(cd "$W/src" && bsdtar -cf "$h/big.tar.zst" --zstd big)
head -c 3000000 /dev/urandom > "$W/src/random.bin"
(cd "$W/src" && bsdtar -czf "$W/good.tar.gz" random.bin)
python3 - "$W/good.tar.gz" "$h/damaged.tar.gz" <<'PY'
import sys
b = bytearray(open(sys.argv[1], 'rb').read())
mid = len(b) // 2
for i in range(mid, mid + 64):
    b[i] ^= 0x5a
open(sys.argv[2], 'wb').write(b)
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
    XXPLORER_THEME=dark XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 300s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS E3 extract dialog (captures in $out)"

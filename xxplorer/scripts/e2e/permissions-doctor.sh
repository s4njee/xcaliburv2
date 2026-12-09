#!/usr/bin/env bash
# The permissions doctor (docs/research.md idea 29) on a private headless labwc and private bus:
#   - opening a folder of the user's own with no read bit: the bar says why and offers Why?;
#   - Why? opens the doctor, with the chain of folders and Fix it; Fix it (chmod 300 → 700)
#     opens the folder;
#   - pasting into a folder of the user's own without the write bit fails; the card offers
#     Why?, the doctor names the folder and its Fix it retries the copy, which then works.
# Captures OUT_DIR/doctor-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc,
# qdbus6 and target/debug/{xxplorer,spike-set-scale}. Not as root (root passes mode checks).
#   scripts/e2e/permissions-doctor.sh OUT_DIR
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
        grim "$out/doctor-failed.png" || :
        cp "$W"/app.log "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null | head -1 || :
    }
    shot() {
        grim "$out/$1.png"
        magick "$out/$1.png" -negate "$W/$1-neg.png"
        # Also at twice the size: small button labels read better.
        magick "$out/$1.png" -resize 200% "$W/$1-big.png"
        for img in "$out/$1.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }'
        done > "$W/$1.words"
        tesseract "$W/$1-big.png" stdout --psm 11 tsv 2>/dev/null |
            awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int(($7 + $9 / 2) / 2) "\t" int(($8 + $10 / 2) / 2) }' \
            >> "$W/$1.words"
    }
    at() { # SHOT WORD: the centre of the first word starting with WORD
        local r
        r=$(grep -m1 -E "^$2" "$W/$1.words" | cut -f2,3 | tr '\t' ' ')
        [[ -n "$r" ]] && echo "$r"
    }
    fix_it() { # SHOT: the Fix it button, just left of Close (OCR can't read the white button)
        local x y
        read -r x y < <(at "$1" $'Close\t') || return 1
        echo "$((x - 78)) $y"
    }
    wait_count() { # LOCATION COUNT
        for _ in {1..100}; do
            [[ "$(locations | cut -f1,2)" == "$1"$'\t'"$2" ]] && return
            sleep 0.1
        done
        return 1
    }

    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h/locked" >"$W/app.log" 2>&1 &
    app=$!
    sleep 3
    shot doctor-bar
    grep -qi "inside" "$W/doctor-bar.words" || fail "the bar says its permissions don't let you see inside"
    pos=$(at doctor-bar 'Why') || fail "the bar offers Why?"
    pass "a folder without its read bit: the bar says why, with Why?"

    ptr move $pos click
    sleep 1
    shot doctor-dialog
    grep -q "d-wx" "$W/doctor-dialog.words" || fail "the dialog shows the chain with locked's d-wx------"
    pos=$(fix_it doctor-dialog) || fail "the dialog offers Fix it"
    pass "Why? opens the doctor: the chain of folders and Fix it"

    ptr move $pos click
    wait_count "$h/locked" 1 || fail "Fix it opens the folder ($(locations))"
    [[ "$(stat -c %a "$h/locked")" == 700 ]] || fail "locked is 700 now ($(stat -c %a "$h/locked"))"
    pass "Fix it: chmod 300 → 700, and the folder lists"

    # Copy inside.txt into "shut" (r-x, the user's own): refused; the card's Why?.
    sleep 0.5
    keys i
    sleep 1
    keys ctrl-c
    keys alt-up
    wait_count "$h" 2 || fail "back at home ($(locations))"
    sleep 0.8
    keys s
    sleep 1.2
    keys enter
    wait_count "$h/shut" 0 || fail "shut opens, empty ($(locations))"
    keys ctrl-v
    sleep 2
    shot doctor-card
    pos=$(at doctor-card 'Why') || fail "the failed copy's card offers Why?"
    pass "a refused paste: the card offers Why?"

    ptr move $pos click
    sleep 1.5
    shot doctor-card-dialog
    grep -qi "change" "$W/doctor-card-dialog.words" || fail "the doctor says it can't change what's in shut"
    pos=$(fix_it doctor-card-dialog) || fail "the doctor offers Fix it for shut"
    ptr move $pos click
    for _ in {1..50}; do [[ -f "$h/shut/inside.txt" ]] && break; sleep 0.1; done
    [[ -f "$h/shut/inside.txt" ]] || fail "Fix it retried the copy"
    pass "Fix it on the card: shut gets its write bit and the copy goes through"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
[[ "$(id -u)" != 0 ]] || { echo "SKIP: root passes every mode check"; exit 0; }
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'chmod -R u+rwx "$W" 2>/dev/null; rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h/locked" "$h/shut" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
printf 'hello\n' > "$h/locked/inside.txt"
chmod 300 "$h/locked"
chmod 500 "$h/shut"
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
timeout 180s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS permissions doctor (captures in $out)"

#!/usr/bin/env bash
# backlog-ui.md UI-5 and UI-22 on a private headless labwc and private bus.
#   UI-5:  with all 400 files selected the status bar says "All 400 items selected · 3.2 KB",
#          and two files "2 files selected · 16 B", without repeating the count.
#   UI-22: a folder of 60,000 files shows the busy strip and counts up in the status bar
#          ("Loading… 12,345 items so far") while it lists, then "60,000 items".
# Screens are read back with tesseract. Captures go to OUT_DIR/ui*.png.
# Needs labwc, grim, tesseract, python3, wayland-scanner, cc, qdbus6 and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/ui-5-22-status-loading.sh OUT_DIR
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
    panes() { locations | cut -f1 | sort | tr '\n' ' '; }
    selected() { locations | head -1 | cut -f3- | tr '\t' '\n' | sed '/^$/d'; }
    wait_for() { # COMMAND EXPECTED
        for _ in {1..50}; do [[ "$($1)" == "$2" ]] && return; sleep 0.1; done
        return 1
    }
    go() { # a folder of home by name
        keys ctrl-l
        "$W/keyboard" shift-grave slash $(echo "$1" | sed 's/./& /g') enter
        wait_for here "$h/$1" || fail "typed location opens ~/$1 (at $(here))"
    }
    # OCR words on screen, one per line with their centre.
    shot() {
        sleep 0.6
        grim "$out/$1.png"
        tesseract "$out/$1.png" stdout --psm 11 tsv 2>/dev/null |
            awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }' \
                > "$W/$1.words"
    }
    # Nothing printed and a failing status when the word isn't there.
    at() { grep -m1 "^$2"$'\t' "$W/$1.words" | cut -f2,3 | tr '\t' ' ' | grep .; }
    # A word on the row at Y (within 8 px), for tab titles that are also folder names elsewhere.
    at_row() { awk -F '\t' -v w="$2" -v y="$3" '$1 == w && $3 > y - 8 && $3 < y + 8 { print $2, $3; exit }' "$W/$1.words" | grep .; }
    drag() { # FROM_X FROM_Y TO_X TO_Y, in steps so the app sees a drag start
        pointer move "$1" "$2" down wait 120 \
            move $(($1 + 12)) "$2" wait 60 move $(($1 + 30)) $(($2 + 10)) wait 60 \
            move $((($1 + $3) / 2)) $((($2 + $4) / 2)) wait 80 move "$3" "$4" wait 250 up
        sleep 1
    }
    # The status bar's text, enlarged, up to the zoom slider's label.
    status() {
        grim "$out/$1.png"
        magick "$out/$1.png" -crop 520x30+600+762 +repage -resize 300% -colorspace gray \
            "$W/$1-status.png"
        tesseract "$W/$1-status.png" stdout --psm 7 2>/dev/null | tr -s ' '
    }
    h="$W/home"
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h/four" >>"$W/app.log" 2>&1 &
    app=$!
    wait_for here "$h/four" || fail "the app opens ~/four"
    sleep 2

    # --- UI-5 ------------------------------------------------------------------------------
    keys ctrl-a
    text=$(status ui5-all)
    [[ "$text" == *"All 400 items selected"* && "$text" != *"400 selected"* ]] ||
        fail "all selected reads 'All 400 items selected' (read: $text)"
    keys home shift-down
    text=$(status ui5-two)
    [[ "$text" == *"2 files selected"* ]] || fail "two files read '2 files selected' (read: $text)"
    pass "UI-5 the status bar says a big or one-kind selection once"

    # --- UI-22 -----------------------------------------------------------------------------
    keys ctrl-l
    "$W/keyboard" shift-grave slash h u g e enter
    wait_for here "$h/huge" || fail "typed location opens ~/huge (at $(here))"
    loading=""
    for i in 1 2 3 4 5 6 7 8; do
        sleep 0.3
        text=$(status "ui22-$i")
        if [[ "$text" =~ Loading.*[0-9],[0-9]{3}\ items\ so\ far ]]; then
            loading=$text
            cp "$out/ui22-$i.png" "$out/ui22-loading.png"
            break
        fi
    done
    [[ -n "$loading" ]] || fail "while listing, the status bar counts up with grouped digits (last read: $text)"
    for _ in {1..60}; do
        text=$(status ui22-done)
        [[ "$text" == *"60,000 items"* && "$text" != *Loading* ]] && break
        sleep 1
    done
    [[ "$text" == *"60,000 items"* ]] || fail "once listed it reads 60,000 items (read: $text)"
    pass "UI-22 a slow folder counts up as it lists ('$loading'), then '60,000 items'"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h"/{four,huge} "$W/config" "$W/runtime" \
    "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
(cd "$h/four" && for i in $(seq -w 1 400); do printf '12345678' > "f$i.txt"; done)
# Empty files are cheap on tmpfs (about 50 MB for these); listing them takes seconds in a
# debug build, long enough to watch.
(cd "$h/huge" && seq -w 1 60000 | sed 's/^/n/' | xargs touch)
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
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS UI-5 and UI-22 (captures in $out)"

#!/usr/bin/env bash
# backlog.md V22 (transfer details) on a private headless labwc and private bus: a folder of
# many small files is copied, so the job lasts seconds (the fixture is under target/, on disk).
#   1. The running job's card has a "Show details" chevron; clicked, the card opens to a speed
#      graph in the accent colour, the file being copied ("many/f…") and the items (the files
#      inside the folder) and bytes left.
#   2. Paused, the details stay; continued, the copy completes.
#   3. The next job's card starts open, as the last one was left.
# The card is read with tesseract from an enlarged strip of the window's bottom.
# Captures OUT_DIR/v22-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/v22-transfer-details.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
files=${V22_FILES:-16000}
# The strip of the window the cards and their details are in.
strip_top=600
if [[ "${1:-}" == --nested ]]; then
    out=$2
    # A command that fails on its own says where, instead of ending the check silently.
    trap 'echo "FAIL line $LINENO: $BASH_COMMAND" >> "$W/report"' ERR
    keys() { "$W/keyboard" "$@"; sleep 0.4; }
    ptr() { "$W/pointer" 1280 800 "$@"; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/v22-failed.png" || :
        cp "$W"/app*.log "$out/" 2>/dev/null
        exit 1
    }
    # shot NAME: a capture, and the words of its bottom strip with their left edge, centre and
    # row in screen pixels (the strip is read at three times its size).
    shot() {
        grim "$out/$1.png"
        magick "$out/$1.png" -crop "1280x$((800 - strip_top))+0+$strip_top" +repage -resize 300% \
            -colorspace gray "$W/$1-strip.png"
        tesseract "$W/$1-strip.png" stdout --psm 11 tsv 2>/dev/null |
            awk -F '\t' -v top="$strip_top" 'NR > 1 && $12 != "" {
                print $12 "\t" int($7 / 3) "\t" int(($7 + $9 / 2) / 3) "\t" int(($8 + $10 / 2) / 3) + top
            }' > "$W/$1.words"
    }
    words() { cut -f1 "$W/$1.words" | tr '\n' ' '; }
    has() { grep -q "^$2" "$W/$1.words"; } # SHOT PREFIX
    pos() { awk -F '\t' -v w="$2" 'index($1, w) == 1 { print $3, $4; exit }' "$W/$1.words"; }
    left_of() { awk -F '\t' -v w="$2" 'index($1, w) == 1 { print $2, $4; exit }' "$W/$1.words"; }
    # Until the strip has a word starting with PREFIX (within SECONDS), in capture NAME.
    until_word() { # NAME PREFIX SECONDS
        for _ in $(seq $(($3 * 2))); do
            shot "$1"
            has "$1" "$2" && return
            sleep 0.2
        done
        return 1
    }
    # Pixels of a saturated colour (the accent; the chrome is grey) in a region of capture NAME.
    coloured() { # NAME WxH+X+Y
        magick "$out/$1.png" -crop "$2" +repage -colorspace HSL -channel G -separate \
            -threshold 35% -format '%[fx:int(mean*w*h+0.5)]' info:
    }
    # The text of a region of capture NAME, read as one block at four times its size.
    block() { # NAME WxH+X+Y
        magick "$out/$1.png" -crop "$2" +repage -resize 400% -colorspace gray -negate "$W/block.png"
        tesseract "$W/block.png" stdout --psm 6 2>/dev/null | tr '\n' ' '
    }
    copied() { { find "$1" -type f 2>/dev/null || :; } | wc -l; }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null | head -1 || :
    }
    # Until the window is in FOLDER with SELECTED (a path, or nothing) selected.
    settled() { # FOLDER SELECTED
        for _ in {1..60}; do
            [[ "$(locations | cut -f1,3)" == "$1"$'\t'"$2" || ( -z "$2" && "$(locations | cut -f1)" == "$1" ) ]] && return
            sleep 0.1
        done
        return 1
    }
    # Until a copy into FOLDER/many is whole (the machine may be busy: up to three minutes).
    whole() { # FOLDER
        for _ in {1..720}; do [[ "$(copied "$1/many")" == "$files" ]] && return; sleep 0.25; done
        return 1
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$D/files" >"$W/app.log" 2>&1 &
    app=$!
    sleep 3
    settled "$D/files" "" || fail "the app opens the fixture ($(locations))"

    # 1. Copy `many` into dest; open the card's details while it runs.
    keys m a n
    settled "$D/files" "$D/files/many" || fail "typing selects many ($(locations))"
    keys ctrl-c
    sleep 0.5
    keys d e s enter
    settled "$D/files/dest" "" || fail "Enter opens dest ($(locations))"
    keys ctrl-v
    until_word v22-running Transferring 15 || fail "the copy's card shows (read: $(words v22-running))"
    has v22-running peak && fail "the details are closed until asked for"
    read -r tx ty <<< "$(left_of v22-running Transferring)"
    # The chevron is the 20 px square just left of the status text.
    ptr move "$((tx - 18))" "$ty" click
    until_word v22-open peak 10 || fail "the chevron opens the details (read: $(words v22-open))"
    pass "V22 a running job's card opens to its details"

    # 2. Pause, so the panel holds still to be read.
    read -r px py <<< "$(pos v22-open Pause)"
    [[ -n "$px" ]] || fail "the card has Pause (read: $(words v22-open))"
    ptr move "$px" "$py" click
    until_word v22-paused Paused 10 || fail "Pause pauses the job (read: $(words v22-paused))"
    sleep 0.5
    shot v22-details
    # The card: its status line starts at "Paused"; the details are the 60 px under it, the
    # graph (240 px) first and the lines of text beside it.
    read -r sx sy <<< "$(left_of v22-details Paused)"
    text=$(block v22-details "700x78+$((sx + 246))+$((sy + 10))")
    [[ "$text" == *peak* ]] || fail "the details give the peak speed (read: $text)"
    [[ "$text" =~ many/f[0-9]+ ]] || fail "the details name the file being copied (read: $text)"
    [[ "$text" != *" now"* ]] || fail "a paused job has no speed now (read: $text)"
    # Thousands of files inside the one folder are left, not "1 item".
    left=$(grep -oE '[0-9,]+ ?items and [0-9.]+ ?[KMG]B left' <<< "$text" | head -1) || :
    [[ -n "$left" ]] || fail "the details say how many items and bytes are left (read: $text)"
    n=$(tr -d ', ' <<< "${left%%items*}")
    ((n > 0 && n < files)) || fail "the items left are the files inside ($left of $files)"
    # The two counts agree: every file is 4,096 bytes (sizes are decimal: 1 MB = 1,000,000).
    mb=$(grep -oE '[0-9.]+ ?MB left' <<< "$left" | grep -oE '^[0-9.]+') || :
    [[ -n "$mb" ]] || fail "megabytes are left ($left)"
    off=$(awk -v n="$n" -v mb="$mb" 'BEGIN { d = n * 4096 / 1e6 - mb; print int((d < 0 ? -d : d) * 10) }')
    ((off <= 30)) || fail "the items and the bytes left agree ($left: $n files are $((n * 4096 / 1000000)) MB)"
    lit=$(coloured v22-details "244x60+$((sx - 2))+$((sy + 12))")
    ((lit >= 1000)) || fail "the speed graph fills its box in the accent ($lit coloured pixels)"
    # Nothing is published until the copy is whole: it was read mid-copy.
    [[ ! -e "$D/files/dest/many" ]] || fail "the job was read after it finished"
    pass "V22 the details show a speed graph ($lit accent pixels), the current file and \"$left\""

    # Continue is the button Pause was.
    ptr move "$px" "$py" click
    whole "$D/files/dest" || fail "the copy completes after Continue"
    pass "V22 paused and continued, the copy completes"

    # 3. The next job's card starts open.
    sleep 1.5
    # Back to the list (the last click was in the jobs panel), up, and into dest2.
    ptr move 700 300 click
    keys backspace
    settled "$D/files" "" || fail "Backspace goes up ($(locations))"
    keys d e s t 2 enter
    settled "$D/files/dest2" "" || fail "Enter opens dest2 ($(locations))"
    keys ctrl-v
    until_word v22-second peak 15 ||
        fail "the next job's card starts with its details open (read: $(words v22-second))"
    pass "V22 the next job's card starts open, as the last one was left"
    whole "$D/files/dest2" || fail "the second copy completes"
    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
mkdir -p "$cargo_target"
D=$(mktemp -d "$cargo_target/e2e-v22.XXXXXX")
trap 'rm -rf "$W" "$D"' EXIT
mkdir -p "$D/files/many" "$D/files/dest" "$D/files/dest2" "$W/config" "$W/runtime" \
    "$W/xdg/"{cache,data,config}
chmod 700 "$W/runtime"
head -c 4096 /dev/urandom > "$D/seed"
for i in $(seq "$files"); do cp "$D/seed" "$D/files/many/f$i"; done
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
# Job journals go next to the fixture, on disk, like the owner's ~/.local/state.
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$D/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" W D files strip_top \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=dark XXPLORER_MULTI_INSTANCE=1
# The design's own sizes (the default is 85 %, B13), which the coordinates assume.
export XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1
printf -v startup '%q --nested %q' "$0" "$out"
timeout 600s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS V22 (captures in $out)"

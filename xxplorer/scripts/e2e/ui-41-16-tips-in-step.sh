#!/usr/bin/env bash
# backlog-ui.md UI-41 and UI-16 on a private headless labwc and private bus.
#   UI-41: an empty folder shows one tip with its keys; `[behaviour] tips = false` hides it.
#   UI-16: "Keep the panes in step" (the palette): going up or into a folder in one pane takes
#          the other to the same place in its own tree; a folder the other side lacks leaves
#          it put and says so; the status bar's "In step" turns it off.
# Captures go to OUT_DIR/ui*.png. Needs labwc, grim, tesseract, python3, wayland-scanner, cc,
# qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/ui-41-16-tips-in-step.sh OUT_DIR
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
    has() { grep -q "^$2"$'\t' "$W/$1.words"; }
    click_word() { # SHOT WORD
        local pos x y
        pos=$(at "$1" "$2") || fail "$1 shows $2"
        read -r x y <<< "$pos"
        pointer move "$x" "$y" click
        sleep 0.6
    }
    # The menu's words only, right of the click (the list's columns would match too).
    menu_words() { awk -F '\t' -v x="$2" '$2 > x - 20 { print $1 }' "$W/$1.words" | tr '\n' ' '; }
    h="$W/home"
    config="$W/xdg/config/xxplorer"
    mkdir -p "$h/a/b/c" "$h/a/b/d" "$h/x/y/c" "$h/x/y/e"
    app=
    start() { # FOLDER
        "$cargo_target/debug/xxplorer" "$1" >>"$W/app.log" 2>&1 &
        app=$!
        wait_for here "$1" || fail "the app opens $1"
        sleep 2
    }
    stop() { kill "$app"; wait "$app" 2>/dev/null || :; sleep 0.5; }
    type_path() { # a path below home, typed in the location bar
        keys ctrl-l
        "$W/keyboard" shift-grave slash $(echo "$1" | sed 's/./& /g; s#/#slash#g') enter
        sleep 0.8
    }
    # The status bars' small grey text, magnified: "TEXT\tX\tY" per word, in screen pixels.
    status_words() {
        magick "$out/$1.png" -crop 1040x40+240+760 +repage -resize 300% -colorspace gray \
            -negate -threshold 55% "$W/status.png"
        tesseract "$W/status.png" stdout --psm 6 tsv 2>/dev/null |
            awk -F '\t' 'NR > 1 && $12 != "" { printf "%s\t%d\t%d\n", $12, 240 + ($7 + $9 / 2) / 3, 760 + ($8 + $10 / 2) / 3 }'
    }
    both() { panes | sed "s#$h/##g; s/ $//"; }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null

    # --- UI-41 -------------------------------------------------------------------------------
    start "$h/a/b/c"
    shot ui41-tip
    has ui41-tip Tip: || fail "an empty folder shows a tip"
    tip=$(awk -F '\t' '$1 == "Tip:" { y = $3 } END { print y }' "$W/ui41-tip.words")
    pass "UI-41 an empty folder shows a tip: $(awk -F '\t' -v y="$tip" '$3 > y - 6 && $3 < y + 6 { printf "%s ", $1 }' "$W/ui41-tip.words")"
    stop
    mkdir -p "$config"
    printf '[behaviour]\ntips = false\n' >> "$config/config.toml"
    start "$h/a/b/c"
    shot ui41-off
    has ui41-off Tip: && fail "tips = false hides the tip"
    has ui41-off empty || fail "the empty folder still says it's empty"
    pass "UI-41 tips = false hides it"

    # --- UI-16 -------------------------------------------------------------------------------
    keys f3
    wait_for both "a/b/c a/b/c" || fail "F3 splits (panes: $(both))"
    keys ctrl-f3
    type_path x/y/c
    keys ctrl-f3
    wait_for both "a/b/c x/y/c" || fail "the right pane went to x/y/c (panes: $(both))"
    keys ctrl-k
    sleep 0.5
    "$W/keyboard" i n space s t e p
    sleep 0.5
    shot ui16-palette
    keys enter
    sleep 0.8
    shot ui16-on
    status_words ui16-on | grep -qE '^In(step)?\s' || fail "the status bar says In step"
    keys alt-up
    wait_for both "a/b x/y" || fail "going up in one pane takes the other up (panes: $(both))"
    pass "UI-16 up in one pane: up in the other"
    type_path a/b/d
    sleep 1
    shot ui16-missing
    [[ "$(both)" == "a/b/d x/y" ]] || fail "x/y has no d: the right pane stays (panes: $(both))"
    status_words ui16-missing | cut -f1 | tr '\n' ' ' | grep -q 'has no' ||
        fail "a notice says the other pane has no d"
    pass "UI-16 a folder the other side lacks: it stays, and says so"
    keys alt-up
    wait_for both "a/b x/y" || fail "back up (panes: $(both))"
    keys ctrl-f3
    type_path x/y/e
    wait_for both "a/b x/y/e" || fail "e is only in x/y (panes: $(both))"
    keys ctrl-f3
    type_path a/b/c
    wait_for both "a/b/c x/y/c" || fail "into c in one pane: into c in the other (panes: $(both))"
    pass "UI-16 into a folder in either pane: the same folder in the other"
    shot ui16-chip
    pos=$(status_words ui16-chip | awk -F '\t' '($1 == "In" || $1 == "Instep") && $2 < 760 { print $2, $3; exit }')
    [[ -n "$pos" ]] || fail "the In step chip is in the status bar"
    pointer move $pos click
    sleep 0.8
    shot ui16-clicked
    keys alt-up
    sleep 1.5
    [[ "$(both)" == "a/b x/y/c" ]] || fail "after In step is clicked off the panes move alone (panes: $(both))"
    shot ui16-off
    status_words ui16-off | grep -qE '^In(step)?\s' && fail "the chip goes when the panes are let go"
    pass "UI-16 clicking In step lets the panes move on their own"
    stop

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
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS UI-41 and UI-16 (captures in $out)"

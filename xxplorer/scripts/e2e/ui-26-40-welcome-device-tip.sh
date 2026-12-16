#!/usr/bin/env bash
# backlog-ui.md UI-26 and UI-40 on a private headless labwc and private bus.
#   UI-40: the first plain launch shows a "Welcome" card: its keyboard preset, click and
#          hidden-file choices are saved; Done closes it for good; a launch on a folder
#          doesn't show it; "More in Settings" opens Settings.
#   UI-26: hovering a device in the sidebar gives its free space and filesystem.
# Captures go to OUT_DIR/ui*.png. Needs labwc, grim, tesseract, python3, wayland-scanner, cc,
# qdbus6, findmnt and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/ui-26-40-welcome-device-tip.sh OUT_DIR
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
    app=
    start() { # [ENV=VALUE...] -- [ARGS...]: start the app and wait for its first folder
        local envs=()
        while [[ $# -gt 0 && "$1" != -- ]]; do envs+=("$1"); shift; done
        shift
        env "${envs[@]}" "$cargo_target/debug/xxplorer" "$@" >>"$W/app.log" 2>&1 &
        app=$!
        wait_for here "$h" || fail "the app opens home"
        sleep 2
    }
    stop() { kill "$app"; wait "$app" 2>/dev/null || :; sleep 0.5; }
    # The card is anchored to the window's bottom-right corner; its buttons by position.
    card() { # Finder | Single | Hidden | More | Done
        case $1 in
            Finder) pointer move 1030 568 click ;;
            Single) pointer move 1076 641 click ;;
            Hidden) pointer move 933 677 click ;;
            More) pointer move 980 713 click ;;
            Done) pointer move 1213 713 click ;;
        esac
        sleep 0.8
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null

    # --- UI-40: the first plain launch -------------------------------------------------------
    start --
    shot ui40-card
    has ui40-card Welcome || fail "the first plain launch shows the Welcome card"
    card Finder
    grep -rqs 'preset = "finder"' "$config" || fail "Finder saves the keyboard preset (config: $(cat "$config"/* 2>/dev/null | tr '\n' '|'))"
    card Single
    grep -qs 'click = "single"' "$config/config.toml" || fail "Single click is saved"
    card Hidden
    grep -qs 'show_hidden = true' "$config/config.toml" || fail "the switch shows hidden files"
    shot ui40-chosen
    card Done
    shot ui40-done
    has ui40-done Welcome && fail "Done closes the card"
    [[ -e "$W/xdg/state/xxplorer/welcomed" ]] || fail "closing the card is remembered"
    pass "UI-40 the first plain launch offers presets, clicks and hidden files; they are saved"
    stop
    start --
    shot ui40-again
    has ui40-again Welcome && fail "the card doesn't come back after Done"
    pass "UI-40 after Done the card stays closed"

    # --- UI-26 (in this window) --------------------------------------------------------------
    pos=$(awk -F '\t' '$1 == "Root" && $2 < 240 { print $2, $3; exit }' "$W/ui40-again.words")
    [[ -n "$pos" ]] || fail "the sidebar lists Root"
    pointer move $pos
    sleep 1.5
    shot ui26-tip
    fs=$(findmnt -no FSTYPE /)
    # White on the accent: read a crop below the pointer, thresholded and inverted.
    read -r _ py <<< "$pos"
    magick "$out/ui26-tip.png" -crop "520x60+0+$((py - 5))" +repage -resize 300% \
        -colorspace gray -threshold 70% -negate "$W/ui26-tip-crop.png"
    words=$(tesseract "$W/ui26-tip-crop.png" stdout --psm 6 2>/dev/null | tr -s ' \n' ' ')
    [[ "$words" == *free* && "$words" == *of* && "$words" == *"$fs"* ]] ||
        fail "hovering Root shows its free space and filesystem $fs (read: $words)"
    pass "UI-26 hovering Root says how much is free of how much, and $fs"
    stop

    # --- UI-40: not on a launch with a folder; More in Settings --------------------------------
    start XDG_STATE_HOME="$W/state2" -- "$h"
    shot ui40-folder
    has ui40-folder Welcome && fail "a launch on a folder shows no card"
    pass "UI-40 a launch on a folder shows no card"
    stop
    start XDG_STATE_HOME="$W/state3" --
    shot ui40-card3
    has ui40-card3 Welcome || fail "a fresh plain launch shows the card"
    card More
    shot ui40-settings
    has ui40-settings Appearance || fail "More in Settings opens Settings"
    has ui40-settings Welcome && fail "the card closes when Settings opens"
    pass "UI-40 More in Settings opens Settings"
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
    "$W/xdg/"{cache,state,data,config} "$W/state2" "$W/state3"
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
echo "PASS UI-26 and UI-40 (captures in $out)"

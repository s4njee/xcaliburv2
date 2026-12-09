#!/usr/bin/env bash
# M7 keymaps (plan §4.5, S37) on a private headless labwc and private bus, starting from
# keymap.toml `preset = "finder"`:
#   - Finder keys work: Ctrl+Down opens a folder, Ctrl+Up goes back up, Enter renames in place,
#   - Settings ▸ Keyboard changes Back to Ctrl+J: keymap.toml keeps it and Ctrl+J goes back.
# Captures OUT_DIR/m7-keymap-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc,
# qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/m7-keymap.sh OUT_DIR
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
        grim "$out/m7-keymap-failed.png" || :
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
        for img in "$out/$1.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }'
        done > "$W/$1.words"
    }
    at() { # SHOT WORD [MIN_X] [MIN_Y]
        local r
        r=$(awk -F '\t' -v w="$2" -v x="${3:-0}" -v y="${4:-0}" 'index($1, w) == 1 && $2 >= x && $3 >= y { print $2, $3; exit }' "$W/$1.words")
        [[ -n "$r" ]] && echo "$r"
    }
    wait_loc() {
        for _ in {1..100}; do
            [[ "$(locations | cut -f1)" == "$1" ]] && return
            sleep 0.1
        done
        return 1
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h" >"$W/app.log" 2>&1 &
    app=$!
    sleep 2.5
    wait_loc "$h" || fail "starts at home ($(locations))"
    sleep 1

    # Finder: Ctrl+Down opens the selected folder, Ctrl+Up goes up.
    keys d
    keys ctrl-down
    wait_loc "$h/docs" || fail "Ctrl+Down opens docs ($(locations))"
    keys ctrl-up
    wait_loc "$h" || fail "Ctrl+Up goes up ($(locations))"
    pass "the Finder preset: Ctrl+Down opens, Ctrl+Up goes up"

    # Finder: Enter renames (the stem is selected; typing replaces it).
    keys n
    keys enter
    sleep 0.5
    keys m e m o
    keys enter
    for _ in {1..30}; do [[ -e "$h/memo.txt" ]] && break; sleep 0.1; done
    [[ -e "$h/memo.txt" ]] || fail "Enter renames notes.txt in place ($(ls "$h"))"
    pass "the Finder preset: Enter renames"

    # Settings ▸ Keyboard: Back → Ctrl+J.
    keys ctrl-shift-comma
    sleep 0.8
    shot m7-keymap-settings
    pos=$(at m7-keymap-settings Keyboard) || fail "Settings has a Keyboard section"
    ptr move $pos click
    sleep 0.6
    shot m7-keymap-keyboard
    # The first row is Back; its Change button is the first one on screen.
    pos=$(at m7-keymap-keyboard Change 0 150) || fail "the Keyboard section lists actions with Change"
    ptr move $pos click
    sleep 0.4
    keys ctrl-j
    sleep 0.6
    grep -q 'GoBack = \["ctrl-j"\]' "$XDG_CONFIG_HOME/xxplorer/keymap.toml" ||
        fail "keymap.toml keeps the change ($(cat "$XDG_CONFIG_HOME/xxplorer/keymap.toml"))"
    pass "Settings ▸ Keyboard changes Back to Ctrl+J and saves it"
    shot m7-keymap-changed
    keys escape
    sleep 0.6
    keys d
    keys ctrl-down
    wait_loc "$h/docs" || fail "into docs again ($(locations))"
    keys ctrl-j
    wait_loc "$h" || fail "Ctrl+J goes back ($(locations))"
    pass "the new shortcut works at once"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h/docs/inner" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}/xxplorer
chmod 700 "$W/runtime"
printf 'x\n' > "$h/notes.txt"
printf 'preset = "finder"\n' > "$W/xdg/config/xxplorer/keymap.toml"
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
echo "PASS M7 keymap (captures in $out)"

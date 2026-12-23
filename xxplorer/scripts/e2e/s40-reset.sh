#!/usr/bin/env bash
# backlog S40 on a private headless labwc and private bus: in Settings ▸ Confirmations, "Reset
# This Section" takes `[confirm] delete` out of config.toml and keeps the rest, comments and a
# config.toml.bak; Advanced shows the file, and "Reset All Settings…" asks, then takes out every
# section's keys but keeps unknown ones.
# Captures OUT_DIR/s40-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/s40-reset.sh OUT_DIR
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
        grim "$out/s40-failed.png" || :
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
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h" >"$W/app.log" 2>&1 &
    app=$!
    sleep 3
    wait_for items 1 || fail "the home folder is listed ($(items))"
    conf="$W/xdg/config/xxplorer/config.toml"
    click_word() { # SHOT WORD
        local pos x y
        pos=$(at "$1" "$2") || fail "“$2” is on screen ($1)"
        read -r x y <<< "$pos"
        ptr move "$x" "$y" click
        sleep 0.8
    }

    # Confirmations, through the search, then its reset button.
    keys ctrl-shift-comma
    sleep 1
    keys a s k space b e f o r e enter
    sleep 0.8
    shot s40-confirmations
    click_word s40-confirmations This
    shot s40-section-reset
    ! grep -q '^delete = false' "$conf" || fail "the section's keys are out ($(cat "$conf"))"
    grep -q '^tooltips = false' "$conf" || fail "other sections keep theirs ($(cat "$conf"))"
    grep -q '^# mine' "$conf" || fail "comments stay"
    grep -q '^delete = false' "$conf.bak" || fail "the backup has the file as it was"
    grep -q "^config.toml.bak" "$W/s40-section-reset.words" || fail "the note names the backup"
    pass "Reset This Section takes out its keys only, keeps comments and a backup"

    keys escape
    sleep 0.6
    keys ctrl-shift-comma
    sleep 1
    keys r e s e t enter
    sleep 0.8
    shot s40-advanced
    grep -q "^~/.config/xxplorer/config.toml" "$W/s40-advanced.words" ||
        grep -q "config.toml" "$W/s40-advanced.words" || fail "Advanced shows the file"
    click_word s40-advanced All
    shot s40-confirm
    grep -q '^tooltips = false' "$conf" || fail "Reset All asks first"
    # OCR misses white on the red button: it is under the question's "every".
    pos=$(at s40-confirm every) || fail "Reset All asks ($(cut -f1 "$W/s40-confirm.words" | tr '\n' ' '))"
    read -r x y <<< "$pos"
    ptr move "$((x - 26))" "$((y + 32))" click
    sleep 0.8
    sleep 0.5
    shot s40-all-reset
    ! grep -q '^tooltips' "$conf" || fail "every section's keys are out ($(cat "$conf"))"
    grep -q '^wallpaper = "x"' "$conf" || fail "unknown keys stay ($(cat "$conf"))"
    pass "Reset All asks, then resets everything and keeps unknown keys"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
printf a > "$h/a.txt"
mkdir -p "$W/xdg/config/xxplorer"
cat > "$W/xdg/config/xxplorer/config.toml" <<'TOML'
# mine
[appearance]
wallpaper = "x"

[confirm]
delete = false

[behaviour]
tooltips = false
TOML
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
echo "PASS S40 reset (captures in $out)"

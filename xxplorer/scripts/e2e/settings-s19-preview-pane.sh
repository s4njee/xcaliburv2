#!/usr/bin/env bash
# S19 (the preview pane) on a private headless labwc and private bus:
#   1. The pane (F11) shows every row by default: Kind, Size, Where, Permissions.
#   2. `[preview] fields = ["kind", "size"]`, added by hand, leaves only those, at once.
#   3. Dragging the pane's left edge 200 px left widens it to 500 and saves that.
#   4. Started again, the pane opens at that width.
#   5. Settings ▸ Previews has the Preview pane rows and the Media switch.
# The pane's width is read from where its Kind label starts.
# Captures OUT_DIR/s19-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/settings-s19-preview-pane.sh OUT_DIR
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
        grim "$out/s19-failed.png" || :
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
    conf="$W/xdg/config/xxplorer/config.toml"
    state="$W/xdg/state/xxplorer/preview-width"
    words() { cut -f1 "$W/$1.words" | sort -u | tr '\n' ' '; }
    has() { grep -qE "^$2[|.,:;]*"$'\t' "$W/$1.words"; } # SHOT WORD
    # left SHOT WORD: where WORD starts, rightmost first (the pane's label, not the list's).
    left() {
        tesseract "$W/$1-big.png" stdout --psm 11 tsv 2>/dev/null |
            awk -F '\t' -v w="$2" 'NR > 1 && $12 == w { print int($7 / 2) }' | sort -n | tail -1
    }
    glide() { # FROM_X Y TO_X: ten small steps, as GPUI's drags need
        local i
        for i in 1 2 3 4 5 6 7 8 9 10; do
            printf 'move %d %d wait 20 ' "$(( $1 + ($3 - $1) * i / 10 ))" "$2"
        done
    }
    launch() {
        "$cargo_target/debug/xxplorer" "$h/work" >>"$W/app.log" 2>&1 &
        app=$!
        sleep 3
        wait_for items 3 || fail "the folder is listed ($(items))"
        sleep 1
    }
    # pane SHOT: the pane open, its first item selected; sets kind_x.
    pane() {
        shot "$1"
        # Its Quick Look button (or No selection) says it is open.
        if ! has "$1" Look && ! has "$1" No; then
            keys f11
            sleep 1
        fi
        # The first item, for its rows; again if the first try finds nothing selected.
        for _ in 1 2 3; do
            keys home
            sleep 0.7
            shot "$1"
            has "$1" Look && break
        done
        kind_x=$(left "$1" Kind)
    }
    launch

    # 1. Every row.
    pane s19-all
    has s19-all Where && has s19-all Permissions && [[ -n "$kind_x" ]] ||
        fail "the pane shows Kind, Where and Permissions (read: $(words s19-all))"
    pass "S19 the preview pane shows every row by default"

    # 2. Two rows, by hand.
    printf '\n[preview]\nfields = ["kind", "size"]\n' >> "$conf"
    sleep 1.5
    shot s19-two
    has s19-two Where && fail "Where is gone with fields = [kind, size] (read: $(words s19-two))"
    has s19-two Permissions && fail "Permissions is gone (read: $(words s19-two))"
    has s19-two Kind || fail "Kind stays (read: $(words s19-two))"
    pass "S19 [preview] fields = [kind, size] leaves only those rows, at once"

    # 3. The left edge, 200 px left. The rows start 25 px inside it (border and padding).
    edge=$((kind_x - 25))
    # shellcheck disable=SC2046
    ptr move "$edge" 400 down $(glide "$edge" 400 "$((edge - 200))") wait 300 up
    sleep 1
    for _ in {1..30}; do [[ -s "$state" ]] && break; sleep 0.1; done
    saved=$(cat "$state" 2>/dev/null || :)
    [[ "$saved" =~ ^[0-9]+$ ]] && (( saved >= 480 && saved <= 520 )) ||
        fail "dragging the edge 200 px saves about 500 (saved: '$saved', edge at $edge)"
    shot s19-wide
    wide_x=$(left s19-wide Kind)
    pass "S19 dragging the pane's edge widens it to $saved and saves it"

    # 4. Started again: as wide.
    kill "$app"
    wait "$app" 2>/dev/null || :
    launch
    pane s19-again
    [[ -n "$kind_x" ]] && (( kind_x <= wide_x + 6 && kind_x >= wide_x - 6 )) ||
        fail "the pane reopens as wide: Kind at $kind_x, was $wide_x"
    pass "S19 the pane reopens at its last width (Kind at $kind_x, was $wide_x)"

    # 5. Settings has the rows.
    keys ctrl-shift-comma
    sleep 1
    keys p r e v i e w space p a n e
    sleep 1
    shot s19-settings
    # OCR misreads "Play" beside the switch; "video" (lower case) is only in its label.
    has s19-settings Permissions && grep -q '^video' "$W/s19-settings.words" ||
        fail "Settings ▸ Previews has the Preview pane rows and Play audio and video (read: $(words s19-settings))"
    pass "S19 Settings ▸ Previews has the Preview pane rows and the Media switch"
    keys escape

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
mkdir -p "$h/work" "$W/xdg/config/xxplorer" "$W/xdg/state/xxplorer"
printf '[appearance]\ntheme = "dark"\n' > "$W/xdg/config/xxplorer/config.toml"
for n in alpha bravo charlie; do printf 'some text\n' > "$h/work/$n.txt"; done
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
echo "PASS S19 preview pane (captures in $out)"

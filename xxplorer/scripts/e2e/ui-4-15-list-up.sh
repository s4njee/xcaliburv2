#!/usr/bin/env bash
# backlog-ui.md UI-4 and UI-15 on a private headless labwc and private bus.
#   UI-4:  List view's Kind column fits "Tar archive (gzip-compressed)" when Name has room.
#   UI-15: after Up, the folder you came out of is selected and on screen, in List, Icon,
#          Columns and Gallery views (box70 of box00…box79, far below the first screen).
# Screens are read back with tesseract. Captures go to OUT_DIR/ui*.png.
# Needs labwc, grim, tesseract, python3, wayland-scanner, cc, qdbus6 and
# target/debug/{xxplorer,spike-set-scale}. APP_BIN runs another build of the app.
#   scripts/e2e/ui-4-15-list-up.sh OUT_DIR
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
    # OCR adds stray quotes and stops around words ("‘Show", "Paste."): ignore them at the ends.
    at() {
        awk -F '\t' -v w="$2" '{ t = $1; gsub(/^[^[:alnum:]]+|[^[:alnum:]]+$/, "", t) }
            t == w { print $2, $3; exit }' "$W/$1.words" | grep .
    }
    # A word on the row at Y (within 8 px), for tab titles that are also folder names elsewhere.
    at_row() { awk -F '\t' -v w="$2" -v y="$3" '$1 == w && $3 > y - 8 && $3 < y + 8 { print $2, $3; exit }' "$W/$1.words" | grep .; }
    drag() { # FROM_X FROM_Y TO_X TO_Y, in steps so the app sees a drag start
        pointer move "$1" "$2" down wait 120 \
            move $(($1 + 12)) "$2" wait 60 move $(($1 + 30)) $(($2 + 10)) wait 60 \
            move $((($1 + $3) / 2)) $((($2 + $4) / 2)) wait 80 move "$3" "$4" wait 250 up
        sleep 1
    }
    app_bin=${APP_BIN:-$cargo_target/debug/xxplorer}
    h="$W/home"
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$app_bin" "$h/kinds" >>"$W/app.log" 2>&1 &
    app=$!
    wait_for here "$h/kinds" || fail "the app opens ~/kinds"
    sleep 2

    # --- UI-4 ------------------------------------------------------------------------------
    keys ctrl-1
    shot ui4-kinds
    grep -q "compressed)" "$W/ui4-kinds.words" ||
        fail "List view shows the whole kind, Tar archive (gzip-compressed)"
    pass "UI-4 Kind fits its longest text when Name has room"

    # --- UI-15 -----------------------------------------------------------------------------
    go many
    for view in 1 2 3 4; do
        keys ctrl-$view
        keys ctrl-l
        "$W/keyboard" shift-grave slash m a n y slash b o x 7 0 enter
        wait_for here "$h/many/box70" || fail "view $view: typed location opens box70 (at $(here))"
        keys alt-up
        wait_for here "$h/many" || fail "view $view: Alt+Up goes back to many (at $(here))"
        wait_for selected "$h/many/box70" ||
            fail "view $view: Up selects box70 (selected: $(selected | tr '\n' ' '))"
        shot "ui15-view$view"
        # In the view, not the status bar (which names the selection anyway). OCR misses the
        # highlighted label one way or another (full size, enlarged, white on the accent),
        # so any of three reads will do; failing that, box69 and box71 both on screen put
        # box70 between them.
        crop="magick $out/ui15-view$view.png -crop 1030x700+250+50 +repage"
        $crop -resize 200% "$W/view.png"
        $crop -colorspace gray -threshold 70% -negate -resize 200% "$W/view-contrast.png"
        reads=$(awk -F '\t' '$2 > 250 && $3 < 755 { print $1 }' "$W/ui15-view$view.words"
            tesseract "$W/view.png" stdout --psm 11 2>/dev/null
            tesseract "$W/view-contrast.png" stdout --psm 11 2>/dev/null)
        [[ "$reads" =~ box7[0O] || ("$reads" =~ box69 && "$reads" =~ box71) ]] ||
            fail "view $view: box70 is on screen after Up"
        pass "UI-15 view $view: Up selects the folder it came out of and shows it"
    done

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h"/{kinds,many} "$W/config" "$W/runtime" \
    "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
: > "$h/kinds/a.tar.gz"
: > "$h/kinds/b.txt"
for n in $(seq -w 0 79); do mkdir "$h/many/box$n"; done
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
echo "PASS UI-4 and UI-15 (captures in $out)"

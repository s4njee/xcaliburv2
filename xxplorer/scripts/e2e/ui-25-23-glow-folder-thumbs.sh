#!/usr/bin/env bash
# backlog-ui.md UI-25 and UI-23 on a private headless labwc and private bus.
#   UI-25: a file that appears while you watch, and one that changes, glow briefly in the
#          accent colour, then look like the rest.
#   UI-23: in Icon view a folder of pictures shows them on its icon; a folder of text doesn't.
# Captures go to OUT_DIR/ui*.png. Needs labwc, grim, tesseract, magick, python3,
# wayland-scanner, cc, qdbus6 and target/debug/{xxplorer,xxplorer-thumbnailer,spike-set-scale}.
#   scripts/e2e/ui-25-23-glow-folder-thumbs.sh OUT_DIR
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
    # How far a row's average colour is from a plain row's (the sum of the channel differences).
    mean() { magick "$1" -crop "$2" +repage -format '%[fx:mean.r] %[fx:mean.g] %[fx:mean.b]' info:; }
    apart() { python3 -c 'import sys; a=list(map(float,sys.argv[1].split())); b=list(map(float,sys.argv[2].split())); print(int(1000*sum(abs(x-y) for x,y in zip(a,b))))' "$1" "$2"; }
    # Row N of the list (docs, pics, a.txt, b.txt, c.txt: folders first, 30 px apart) as a
    # crop geometry, left of the date.
    row() { echo "500x20+300+$((104 + 30 * $1 - 10))"; }
    h="$W/home"
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h" >>"$W/app.log" 2>&1 &
    app=$!
    wait_for here "$h" || fail "the app opens home"
    sleep 2

    # --- UI-25: a new file -------------------------------------------------------------------
    printf 'new\n' > "$h/c.txt"
    sleep 0.3
    grim "$out/ui25-new.png"
    sleep 2.5
    grim "$out/ui25-later.png"
    new=$(row 4)
    plain=$(row 3)
    glow=$(apart "$(mean "$out/ui25-new.png" "$new")" "$(mean "$out/ui25-new.png" "$plain")")
    after=$(apart "$(mean "$out/ui25-later.png" "$new")" "$(mean "$out/ui25-later.png" "$plain")")
    ((glow > 40 && after < 15)) ||
        fail "a new file glows, then doesn't (difference from a plain row: $glow, then $after)"
    pass "UI-25 a new file glows ($glow), then looks like the rest ($after)"

    # --- UI-25: a changed file ---------------------------------------------------------------
    printf 'more\n' >> "$h/a.txt"
    sleep 0.3
    grim "$out/ui25-changed.png"
    changed=$(row 2)
    glow=$(apart "$(mean "$out/ui25-changed.png" "$changed")" "$(mean "$out/ui25-changed.png" "$plain")")
    ((glow > 40)) || fail "a changed file glows (difference from a plain row: $glow)"
    pass "UI-25 a changed file glows ($glow)"

    # --- UI-23 -------------------------------------------------------------------------------
    keys ctrl-2
    sleep 3
    shot ui23-icons
    # The icon is above its name. The folder is blue; red and yellow on it are the pictures.
    colour() {
        local x y
        read -r x y <<< "$(at ui23-icons "$1")" || fail "Icon view shows $1"
        magick "$out/ui23-icons.png" -crop "50x30+$((x - 25))+$((y - 55))" +repage \
            -fx '(r > 0.7 && b < 0.3) ? 1 : 0' -format '%[fx:int(1000*mean)]' info:
    }
    pics=$(colour pics)
    docs=$(colour docs)
    ((pics > 50 && docs < 5)) ||
        fail "the pictures folder shows its pictures (warm pixels ‰: $pics, a text folder $docs)"
    pass "UI-23 a folder of pictures shows them on its icon (warm pixels ‰: $pics, a text folder $docs)"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h"/{docs,pics} "$W/config" "$W/runtime" \
    "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
for c in red lime blue yellow; do magick -size 96x96 "xc:$c" "$h/pics/$c.png"; done
printf 'notes\n' > "$h/docs/notes.txt"
printf 'a\n' > "$h/a.txt"
printf 'b\n' > "$h/b.txt"
touch -d '2026-01-01 12:00' "$h/a.txt" "$h/b.txt"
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
echo "PASS UI-25 and UI-23 (captures in $out)"

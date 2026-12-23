#!/usr/bin/env bash
# V21 (folder types) on a private headless labwc and private bus, with
# `[view] match_contents = true`:
#   1. A folder that is mostly pictures (sidecars aside) opens in Pictures' icon view, without
#      being given a view of its own.
#   2. A folder of songs opens in Music's list: Track, Title, Artist and Album, in track order.
#   3. A folder of text files keeps the last-used list.
#   4. With the switch off, the pictures open in the plain list again.
#   5. View ▸ Optimise for ▸ Pictures gives a folder Pictures' view, saved as its own.
#   6. Settings ▸ View ▸ New folders has the switch.
# The view is read from the column headers and the status bar's zoom label ("128 px").
# Captures OUT_DIR/s16-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/settings-v21-folder-types.sh OUT_DIR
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
        grim "$out/v21-failed.png" || :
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
    "$cargo_target/debug/xxplorer" "$h/work" >"$W/app.log" 2>&1 &
    app=$!
    sleep 3
    wait_for items 5 || fail "the folder is listed ($(items))"
    sleep 1
    conf="$W/xdg/config/xxplorer/config.toml"
    views="$W/xdg/state/xxplorer/views"
    mode_of() { # FOLDER: its own view's mode in the views file, or nothing
        awk -F '\t' -v p="$1" '$2 == p { split($1, w, " "); print w[1] }' "$views"
    }
    here() { locations | head -1 | cut -f1; }
    # open NAME: from the work folder, into NAME (typed to select it).
    open() {
        local name=$1
        [[ "$(here)" == "$h/work" ]] || { keys backspace; wait_for here "$h/work" || fail "back up to work"; }
        # shellcheck disable=SC2046
        keys $(sed 's/./& /g' <<< "$name")
        keys enter
        wait_for here "$h/work/$name" || fail "opens $name ($(here))"
        sleep 1
    }
    words() { cut -f1 "$W/$1.words" | sort -u | tr '\n' ' '; }
    # The zoom label of the status bar: "22 px", read as "22px" or "22 px".
    zoom_is() { grep -qE "^$2(px)?[|.,]*"$'\t' "$W/$1.words"; } # SHOT SIZE
    has() { grep -qE "^$2[|.,:;]*"$'\t' "$W/$1.words"; } # SHOT WORD

    y_of() { { at "$1" "$2" || :; } | cut -d' ' -f2; }
    # The rightmost WORD in SHOT: the open submenu's, not the sidebar's.
    at_right() {
        local r
        r=$(grep -E "^$2[|.,:;!]*"$'\t' "$W/$1.words" | sort -t$'\t' -k2,2n | tail -1 | cut -f2,3 | tr '\t' ' ')
        [[ -n "$r" ]] && echo "$r"
    }

    # 1. Mostly pictures: Pictures' icons, not saved.
    open photos
    shot v21-photos
    zoom_is v21-photos 64 || fail "photos opens in 64 px icons (read: $(words v21-photos))"
    has v21-photos Kind && fail "photos' icon view has no column headers"
    [[ -z "$(mode_of "$h/work/photos")" ]] || fail "recognising photos gives it no view of its own ($(cat "$views"))"
    pass "V21 a folder of pictures (with sidecars and a note) opens in Pictures' icon view, unsaved"

    # 2. Songs: Music's columns, in track order (bravo 1, charlie 2, alpha 3).
    open music
    sleep 1.5
    shot v21-music
    has v21-music Track && has v21-music Artist && has v21-music Album ||
        fail "music shows Track, Artist and Album (read: $(words v21-music))"
    # By title: bravo is First, charlie Second, alpha Third.
    a=$(y_of v21-music First) b=$(y_of v21-music Second) c=$(y_of v21-music Third)
    [[ -n "$a" && -n "$b" && -n "$c" ]] && (( a < b && b < c )) ||
        fail "music is in track order: First, Second, Third (y $a, $b, $c)"
    pass "V21 a folder of songs opens in Music's list, in track order"

    # 3. Text files: the last-used list.
    open notes
    shot v21-notes
    has v21-notes Kind && has v21-notes Size || fail "notes keeps the plain list (read: $(words v21-notes))"
    has v21-notes Track && fail "notes has no Track column"
    pass "V21 a folder of text files keeps the last-used list"

    # 4. Switched off by hand, applied at once.
    sed -i 's/^match_contents = .*/match_contents = false/' "$conf"
    sleep 1.5
    open photos
    shot v21-off
    has v21-off Kind || fail "with the switch off, photos opens in the plain list (read: $(words v21-off))"
    pass "V21 with match_contents off, pictures open in the last-used list"

    # 5. View ▸ Optimise for ▸ Pictures, in plain.
    open plain
    for try in 1 2 3; do
        ptr move 700 600 right-click
        sleep 1
        shot v21-menu
        read -r vx vy <<< "$(at v21-menu View)"
        if [[ -n "$vx" ]]; then
            ptr move "$vx" "$vy"
            sleep 1
            shot v21-view
            read -r ox oy <<< "$(at_right v21-view Optimise)"
            [[ -n "$ox" ]] && break
        fi
        keys escape
        (( try < 3 )) || fail "the empty space's View menu has Optimise for (read: $(words v21-view))"
    done
    ptr move "$((vx + 40))" "$vy"
    ptr move "$ox" "$oy"
    sleep 1
    shot v21-types
    read -r px py <<< "$(at_right v21-types Pictures)"
    [[ -n "$px" ]] || fail "Optimise for lists Pictures (read: $(words v21-types))"
    ptr move "$((ox + 40))" "$oy"
    ptr move "$px" "$py" click
    for _ in {1..30}; do [[ "$(mode_of "$h/work/plain")" == icons ]] && break; sleep 0.1; done
    [[ "$(mode_of "$h/work/plain")" == icons ]] || fail "plain is saved in icons ($(cat "$views"))"
    grep -F "$h/work/plain" "$views" | grep -q taken ||
        fail "plain's saved view has Date taken ($(grep -F "$h/work/plain" "$views"))"
    shot v21-plain
    zoom_is v21-plain 64 || fail "plain shows 64 px icons (read: $(words v21-plain))"
    pass "V21 View ▸ Optimise for ▸ Pictures gives a folder Pictures' view, saved"

    # 6. Settings has the switch.
    keys ctrl-shift-comma
    sleep 1
    keys o p t i m i s e
    sleep 1
    shot v21-settings
    # OCR reads the switch's label with a stray mark before it.
    grep -q 'Match' "$W/v21-settings.words" || fail "Settings ▸ View ▸ New folders has Match pictures, music and videos (read: $(words v21-settings))"
    pass "V21 Settings ▸ View ▸ New folders has the switch"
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
mkdir -p "$h/work/"{photos,music,notes,plain} "$W/xdg/config/xxplorer" "$W/xdg/state/xxplorer"
printf '[appearance]\ntheme = "dark"\n\n[view]\nmatch_contents = true\n' \
    > "$W/xdg/config/xxplorer/config.toml"
# Four pictures, two sidecars and a note: four of five files are pictures.
for n in one two three four; do magick -size 8x8 xc:steelblue "$h/work/photos/$n.jpg"; done
printf x > "$h/work/photos/one.xmp"
printf x > "$h/work/photos/two.xmp"
printf x > "$h/work/photos/note.txt"
# Songs whose names sort otherwise than their track numbers.
song() { # NAME TRACK TITLE
    ffmpeg -loglevel error -f lavfi -i anullsrc=r=8000:cl=mono -t 1 \
        -metadata track="$2" -metadata title="$3" -metadata artist=Band -metadata album=Record \
        "$h/work/music/$1.flac"
}
song alpha 3 Third
song bravo 1 First
song charlie 2 Second
for d in notes plain; do for n in a b c; do printf 1 > "$h/work/$d/$n.txt"; done; done
printf 1 > "$h/work/z.txt"
# The last-used view is a plain list.
printf 'list\t\nlist\t%s\n' "$h/work" > "$W/xdg/state/xxplorer/views"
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
echo "PASS V21 folder types (captures in $out)"

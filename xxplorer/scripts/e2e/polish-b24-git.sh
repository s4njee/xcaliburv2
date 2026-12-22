#!/usr/bin/env bash
# Polish backlog B24 (Git badges) on a private headless labwc and private bus: in a work tree
# with a changed, an added, an unknown and a clean file and a folder holding a change, the icon
# view shows a yellow badge on the changed file and folder, a green one on the added file and
# none in colour on the others; a `git add` in a terminal turns the unknown file green.
# Captures OUT_DIR/b24-*.png and g-*.png. Needs git, labwc, grim, magick, tesseract,
# wayland-scanner, cc, qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/polish-b24-git.sh OUT_DIR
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
        grim "$out/b24-failed.png" || :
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
    "$cargo_target/debug/xxplorer" "$h/proj" >"$W/app.log" 2>&1 &
    app=$!
    sleep 3
    wait_for items 5 || fail "the work tree is listed ($(items))"
    keys ctrl-2
    sleep 3
    # How many strongly coloured pixels of a hue (degrees) are round an item's icon: its Git
    # badge's mark, if it has one.
    tint() { # SHOT NAME HUE
        local x y
        read -r x y <<< "$(at "$1" "$2")" || return 1
        [[ -n "$x" ]] || fail "$1 shows $2"
        magick "$out/$1.png" -crop "110x90+$((x - 55))+$((y - 95))" +repage -colorspace HSL \
            -fx "abs(u.r * 360 - $3) < 25 && u.g > 0.35 && u.b > 0.3 && u.b < 0.8 ? 1 : 0" \
            -format '%[fx:int(w * h * mean)]' info:
    }
    shot g-before
    cp "$out/g-before.png" "$out/b24-badges.png"
    for item in "kept.txt 40 changed" "sub 40 changed inside" "new.txt 130 added"; do
        read -r name hue what <<< "$item"
        n=$(tint g-before "$name" "$hue")
        (( n >= 12 )) || fail "$name has a badge for $what ($n)"
    done
    for name in clean.txt fresh.txt; do
        for hue in 40 130; do
            n=$(tint g-before "$name" "$hue")
            (( n < 4 )) || fail "$name has no coloured badge ($n at hue $hue)"
        done
    done
    pass "B24 changed, added and changed-inside items have their badges, others none"

    # `git add` in a terminal changes the index, not the folder: the badge follows.
    git -C "$h/proj" add fresh.txt
    sleep 5
    shot g-after
    n=$(tint g-after fresh.txt 130)
    (( n >= 12 )) || fail "fresh.txt shows added after git add ($n)"
    pass "B24 git add in a terminal turns an unknown item into an added one"
    # The list view's small badges, for a look.
    keys ctrl-1
    sleep 1
    grim "$out/b24-list.png"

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
p="$h/proj"
mkdir -p "$p/sub" "$W/xdg/config/xxplorer"
printf '[appearance]\ntheme = "dark"\n' > "$W/xdg/config/xxplorer/config.toml"
g() { git -C "$p" -c user.name=t -c user.email=t@t -c commit.gpgsign=false \
    -c core.hooksPath=/dev/null "$@" >/dev/null; }
g init -q
for f in kept.txt clean.txt sub/deep.txt; do printf 1 > "$p/$f"; done
g add .
g commit -qm one
printf 2 > "$p/kept.txt"
printf 2 > "$p/sub/deep.txt"
printf 1 > "$p/new.txt"
g add new.txt
printf 1 > "$p/fresh.txt"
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
echo "PASS B24 Git badges (captures in $out)"

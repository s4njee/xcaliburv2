#!/usr/bin/env bash
# Kind icon styles (plan §6.2) on a private headless labwc and private bus: a home folder with
# the XDG user directories and files of many types, shown in the icon and list views with
# XXPLORER_ICONS=line|flat|soft3d|sonoma|graphite (OUT_DIR/kind-icons-STYLE-{icons,list}.png). Checks the app
# starts and doesn't panic in each style, and that the bundled sets draw in colour where the
# line style is monochrome (saturated pixels in the listing).
# Needs labwc, grim, magick, wayland-scanner, cc, and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/kind-icons.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    keys() { "$W/keyboard" "$@"; sleep 0.6; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() { echo "FAIL $1" >> "$W/report"; cp "$W"/app-*.log "$out/" 2>/dev/null; exit 1; }
    # Colourful pixels (chroma over 25%) in the file icons, per mille: the icon bands of the
    # icon view's rows 2–4 from the third tile on, where the line style draws grey pages. The
    # names are left out; subpixel-antialiased text has colour fringes.
    colour() {
        magick "$1" \( -clone 0 -crop 880x60+380+212 \) \( -clone 0 -crop 880x60+380+348 \) \
            \( -clone 0 -crop 880x60+380+484 \) -delete 0 -append \
            -colorspace HCL -channel G -separate -threshold 25% -format '%[fx:int(mean*1000)]' info:
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    for style in line flat soft3d sonoma graphite; do
        XXPLORER_ICONS=$style "$cargo_target/debug/xxplorer" "$W/home" >"$W/app-$style.log" 2>&1 &
        app=$!
        sleep 2.5
        keys ctrl-2
        sleep 1
        grim "$out/kind-icons-$style-icons.png"
        keys ctrl-1
        sleep 1
        grim "$out/kind-icons-$style-list.png"
        kill "$app"
        wait "$app" 2>/dev/null || :
        grep -q panicked "$W/app-$style.log" && fail "$style: the app panicked"
        printf '%s %s\n' "$style" "$(colour "$out/kind-icons-$style-icons.png")" >> "$W/colour"
        pass "$style: icon and list views drawn"
    done
    line=$(awk '$1 == "line" { print $2 }' "$W/colour")
    for style in flat soft3d sonoma graphite; do
        c=$(awk -v s=$style '$1 == s { print $2 }' "$W/colour")
        ((c > line + 15)) || fail "$style draws colour icons ($c‰ saturated vs line $line‰)"
        pass "$style draws colour icons ($c‰ saturated vs line $line‰)"
    done
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h"/{Desktop,Documents,Downloads,Music,Pictures,Videos,Templates,Public,Projects} \
    "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
printf 'notes\n' > "$h/notes.txt"
printf '# Read me\n' > "$h/README.md"
printf '%%PDF-1.4\n%%\xe2\xe3\xcf\xd3\n' > "$h/invoice.pdf"
printf 'fn main() {}\n' > "$h/main.rs"
printf 'print("hi")\n' > "$h/tool.py"
printf '#!/bin/sh\necho hi\n' > "$h/build.sh"
printf '{"a": 1}\n' > "$h/data.json"
printf '[package]\nname = "x"\n' > "$h/Cargo.toml"
printf '<!doctype html><title>x</title>\n' > "$h/index.html"
printf 'a,b\n1,2\n' > "$h/budget.csv"
printf 'BEGIN:VCALENDAR\nEND:VCALENDAR\n' > "$h/meeting.ics"
printf '\x89PNG\r\n\x1a\n' > "$h/photo.png"
printf 'GIF89a' > "$h/anim.gif"
printf '<svg xmlns="http://www.w3.org/2000/svg"/>\n' > "$h/logo.svg"
printf 'ID3\x03\x00' > "$h/track.mp3"
printf '\x00\x00\x00\x18ftypmp42' > "$h/clip.mp4"
printf 'PK\x05\x06\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00' > "$h/backup.zip"
cp /usr/bin/true "$h/runme"
printf 'x' > "$h/mystery.qqq"
reg="${CARGO_HOME:-$HOME/.cargo}/registry/src"
build() { # NAME SOURCE PROTOCOL HEADER LIBS...
    local name=$1 source=$2 xml header=$4
    xml=$(find "$reg" -name "$3" -print -quit)
    wayland-scanner client-header "$xml" "$W/$header.h"
    wayland-scanner private-code "$xml" "$W/$header.c"
    cc -I "$W" "$root/spikes/dnd/$source" "$W/$header.c" "${@:5}" -o "$W/$name"
}
build keyboard virtual-keyboard.c virtual-keyboard-unstable-v1.xml keyboard -lwayland-client -lxkbcommon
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
    XXPLORER_THEME=shadcn-dark
export XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 120s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS kind icons (captures in $out)"

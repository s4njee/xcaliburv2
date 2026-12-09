#!/usr/bin/env bash
# Polish backlog B16 (relative dates) on a private headless labwc and private bus. Three files
# are dated today 14:02, yesterday 09:10 and 1 March 2026 21:14; the Modified column is read
# back with tesseract (light theme, enlarged):
#   1. in the C locale: "Today, 14:02", "Yesterday, 09:10", "Mar 1, 2026, 21:14",
#   2. Settings → View → Dates → Absolute writes every date in full, and is saved,
#   3. under en_US the locale's formats apply: "Today, 2:02 PM", "03/01/2026, 9:14 PM".
# Captures OUT_DIR/b16-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/polish-b16-dates.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    H="$W/home"
    C="$W/xdg/config/xxplorer/config.toml"
    keys() { "$W/keyboard" "$@"; sleep 0.5; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.4; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/b16-failed.png" || :
        cp "$W/app.log" "$C" "$W/ocr.txt" "$out/" 2>/dev/null
        exit 1
    }
    # The Modified column's text (rows at y 101, 133, 165).
    read_dates() { # NAME
        grim "$out/b16-$1.png"
        magick "$out/b16-$1.png" -crop 300x96+790+85 +repage -resize 400% -colorspace gray \
            "$W/ocr.png"
        tesseract "$W/ocr.png" - --psm 6 2>/dev/null | tee "$W/ocr.txt"
    }
    expect_dates() { # NAME WHAT LINE...
        local name=$1 what=$2 text
        shift 2
        text=$(read_dates "$name")
        for want in "$@"; do
            grep -qF -- "$want" <<< "$text" || fail "$what: '$want' not in '$(tr '\n' '|' <<< "$text")'"
        done
    }
    launch() { # LOCALE
        LC_ALL=$1 "$cargo_target/debug/xxplorer" "$H" >"$W/app.log" 2>&1 &
        app=$!
        sleep 3
        ptr move 1200 700
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    launch C
    # Files sort by name: old.txt, today.txt, yesterday.txt.
    expect_dates c "relative dates in the C locale" \
        "Mar 1, 2026, 21:14" "Today, 14:02" "Yesterday, 09:10"
    pass "B16 listings show Today, Yesterday, then the full date"

    keys ctrl-shift-comma
    sleep 0.6
    ptr move "${B16_TAB_X:-404}" "${B16_TAB_Y:-281}" click
    sleep 0.3
    grim "$out/b16-settings.png"
    if "${B16_PROBE:-false}"; then
        echo 0 > "$W/result"
        exit
    fi
    ptr move "${B16_SELECT_X:-795}" "${B16_SELECT_Y:-261}" click
    sleep 0.3
    ptr move "${B16_SELECT_X:-795}" "${B16_ABSOLUTE_Y:-340}" click
    keys escape
    ptr move 1200 700
    expect_dates absolute "Settings → View → Absolute" \
        "Mar 1, 2026, 21:14" "$(date +'%b %-d, %Y'), 14:02" "$(date -d yesterday +'%b %-d, %Y'), 09:10"
    grep -q '^dates = "absolute"$' "$C" || fail "the choice is saved ($(tr '\n' '|' < "$C"))"
    pass "B16 Settings → View → Dates → Absolute writes dates in full, and is saved"

    kill "$app"
    wait "$app" 2>/dev/null || :
    sed -i 's/^dates = "absolute"$/dates = "relative"/' "$C"
    launch en_US.UTF-8
    expect_dates en-us "relative dates under en_US" \
        "03/01/2026, 9:14 PM" "Today, 2:02 PM" "Yesterday, 9:10 AM"
    pass "B16 dates follow the locale (en_US)"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
H="$W/home"
mkdir -p "$H" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config/xxplorer}
chmod 700 "$W/runtime"
for f in old today yesterday; do echo "$f" > "$H/$f.txt"; done
touch -d "$(date +%F) 14:02" "$H/today.txt"
touch -d "$(date -d yesterday +%F) 09:10" "$H/yesterday.txt"
touch -d "2026-03-01 21:14" "$H/old.txt"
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
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$H" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=shadcn-light
# The design's own sizes (the default is 90 %, B13), which the coordinates below assume.
export XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 120s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS B16 (captures in $out)"

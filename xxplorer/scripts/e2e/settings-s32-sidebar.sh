#!/usr/bin/env bash
# S32 (the sidebar's switches) on a private headless labwc and private bus, with this machine's
# own mounts: Settings ▸ View ▸ Sidebar has the three new switches; system mounts (/boot) show
# only when switched on; the usage bars go when switched off. Both apply live, from the
# config file as Settings writes it.
# Captures OUT_DIR/s32-*.png. Expects /boot to be mounted. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/settings-s32-sidebar.sh OUT_DIR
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
        grim "$out/s32-failed.png" || :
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
    wait_for items 1 || fail "the folder is listed ($(items))"
    sleep 1
    conf="$W/xdg/config/xxplorer/config.toml"
    sidebar() { # SHOT: the words in the sidebar
        shot "$1"
        awk -F '\t' '$2 < 250 { print $1 }' "$W/$1.words" | sort -u | tr '\n' ' '
    }
    # Lit pixels in the 10 px under a drive's name, where its usage bar is.
    bar() { # SHOT NAME
        local x y
        read -r x y <<< "$(at "$1" "$2")" || fail "$1 shows $2"
        magick "$out/$1.png" -crop "160x10+$((x - 20))+$((y + 6))" +repage -colorspace HSL \
            -fx 'u.b > 0.35 ? 1 : 0' -format '%[fx:int(w * h * mean)]' info:
    }
    sidebar_toml() { # system_mounts usage_bars
        printf '[appearance]\ntheme = "dark"\n[sidebar]\nsystem_mounts = %s\nusage_bars = %s\n' "$1" "$2" > "$conf"
        sleep 4
    }

    words=$(sidebar s32-default)
    [[ "$words" != */boot* ]] || fail "no system mounts by default: $words"
    on=$(bar s32-default Root)
    (( on >= 40 )) || fail "Root has a usage bar ($on)"
    pass "S32 by default: no system mounts, and drives have usage bars"

    keys ctrl-shift-comma
    sleep 1
    keys m o u n t s
    sleep 1
    shot s32-settings
    for w in system empty full; do
        grep -qiE "^$w"$'\t' "$W/s32-settings.words" || fail "Settings shows the $w switch"
    done
    pass "S32 Settings ▸ View ▸ Sidebar has the usage bar, system mount and empty drive switches"
    keys escape
    sleep 1

    sidebar_toml true true
    words=$(sidebar s32-system)
    [[ "$words" == */boot* ]] || fail "system mounts show when switched on: $words"
    pass "S32 system mounts show when switched on ($(grep -o '/[a-z/]*' <<< "$words" | tr '\n' ' '))"

    sidebar_toml false false
    words=$(sidebar s32-nobars)
    [[ "$words" != */boot* ]] || fail "system mounts go when switched off: $words"
    off=$(bar s32-nobars Root)
    (( off < 5 )) || fail "no usage bars when switched off ($off, was $on)"
    pass "S32 the usage bars go when switched off ($on lit pixels, then $off)"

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
mkdir -p "$h/work" "$W/xdg/config/xxplorer"
printf '[appearance]\ntheme = "dark"\n' > "$W/xdg/config/xxplorer/config.toml"
printf 1 > "$h/work/a.txt"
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
echo "PASS S32 sidebar switches (captures in $out)"

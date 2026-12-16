#!/usr/bin/env bash
# M7 Recent (plan §5 "Recents") on a private headless labwc and private bus, with a
# recently-used.xbel and a KDE activity database in the private data folder:
#   - the sidebar's Recent ▸ Recent Files lists the files that still exist, newest use first
#     (`Locations`: `recent:files`), with a Path column,
#   - Recent Locations lists their folders and folders KDE recorded, home left out,
#   - Home goes back to the folder.
# Captures OUT_DIR/m7-recent-*.png. Needs labwc, grim, magick, tesseract, sqlite3,
# wayland-scanner, cc, qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/m7-recent.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    h="$W/home"
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.4; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/m7-recent-failed.png" || :
        cp "$W"/app.log "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null | head -1 || :
    }
    shot() {
        grim "$out/$1.png"
        # Read at twice the size, where the small sidebar text is recognised reliably.
        magick "$out/$1.png" -resize 200% "$W/$1-big.png"
        magick "$W/$1-big.png" -negate "$W/$1-neg.png"
        # The sidebar (220 px) by itself too: beside the list it is sometimes skipped.
        magick "$W/$1-big.png" -crop 438x1600+0+0 +repage "$W/$1-side.png"
        for img in "$W/$1-side.png" "$W/$1-big.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int(($7 + $9 / 2) / 2) "\t" int(($8 + $10 / 2) / 2) }'
        done > "$W/$1.words"
    }
    sidebar() { # SHOT WORD: an OCR word in the sidebar
        local r
        # Below the sidebar's title ("Files"), left of the view.
        r=$(awk -F '\t' -v w="$2" 'index($1, w) > 0 && $2 < 220 && $3 > 60 { print $2, $3; exit }' "$W/$1.words")
        [[ -n "$r" ]] && echo "$r"
    }
    wait_count() {
        for _ in {1..100}; do
            [[ "$(locations | cut -f1,2)" == "$1"$'\t'"$2" ]] && return
            sleep 0.1
        done
        return 1
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h" >"$W/app.log" 2>&1 &
    app=$!
    sleep 2.5
    wait_count "$h" 3 || fail "home lists its 3 items ($(locations))"
    sleep 0.5
    shot m7-recent-start
    pos=$(sidebar m7-recent-start Files) || fail "the sidebar has Recent Files"
    ptr move $pos click
    wait_count "recent:files" 2 || fail "Recent Files lists the 2 files that still exist ($(locations))"
    sleep 0.5
    shot m7-recent-files
    new_y=$(awk -F '\t' '$1 ~ /^newer/ { print $3; exit }' "$W/m7-recent-files.words")
    old_y=$(awk -F '\t' '$1 ~ /^older/ { print $3; exit }' "$W/m7-recent-files.words")
    [[ -n "$new_y" && -n "$old_y" ]] || fail "both files show"
    (( new_y < old_y )) || fail "the newest use comes first (newer at $new_y, older at $old_y)"
    grep -q "^Path" "$W/m7-recent-files.words" || fail "a Path column"
    pass "Recent Files lists existing files, newest use first, with their paths"

    pos=$(sidebar m7-recent-files Locations) || fail "the sidebar has Recent Locations"
    ptr move $pos click
    wait_count "recent:locations" 2 || fail "Recent Locations lists docs and Projects ($(locations))"
    pass "Recent Locations lists the files' folders and the folder KDE recorded"

    pos=$(sidebar m7-recent-files Home) || fail "the sidebar has Home"
    ptr move $pos click
    wait_count "$h" 3 || fail "Home goes back to the folder ($(locations))"
    pass "Home goes back to the folder"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h/docs" "$h/Projects" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config} \
    "$W/xdg/data/kactivitymanagerd/resources"
chmod 700 "$W/runtime"
printf 'a\n' > "$h/docs/older.pdf"
printf 'b\n' > "$h/newer.txt"
now=$(date -u +%s)
iso() { date -u -d "@$1" +%Y-%m-%dT%H:%M:%SZ; }
cat > "$W/xdg/data/recently-used.xbel" <<XBEL
<?xml version="1.0" encoding="UTF-8"?>
<xbel version="1.0" xmlns:bookmark="http://www.freedesktop.org/standards/desktop-bookmarks" xmlns:mime="http://www.freedesktop.org/standards/shared-mime-info">
  <bookmark href="file://$h/docs/older.pdf" added="$(iso $((now - 86400)))" modified="$(iso $((now - 86400)))" visited="$(iso $((now - 86400)))"/>
  <bookmark href="file://$h/newer.txt" added="$(iso $((now - 3600)))" modified="$(iso $((now - 3600)))" visited="$(iso $((now - 3600)))"/>
  <bookmark href="file://$h/gone.txt" added="$(iso $((now - 60)))" modified="$(iso $((now - 60)))" visited="$(iso $((now - 60)))"/>
</xbel>
XBEL
sqlite3 "$W/xdg/data/kactivitymanagerd/resources/database" <<SQL
CREATE TABLE ResourceScoreCache (usedActivity TEXT, initiatingAgent TEXT, targettedResource TEXT, scoreType INTEGER, cachedScore FLOAT, firstUpdate INTEGER, lastUpdate INTEGER, PRIMARY KEY(usedActivity, initiatingAgent, targettedResource));
INSERT INTO ResourceScoreCache VALUES ('a', 'org.kde.dolphin', '$h/Projects', 0, 1, 1, $((now - 7200)));
SQL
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
    XXPLORER_THEME=light XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 180s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS M7 recent (captures in $out)"

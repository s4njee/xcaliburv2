#!/usr/bin/env bash
# Desktop index backends for search (plan §6.8, M8) on a private headless labwc and private bus,
# with a private Baloo and a private plocate database (nothing of the owner's is read or changed:
# HOME and the XDG folders point into the fixture, and plocate's own database stays as it is):
#   - Auto: Baloo indexes home, so a search there comes from it (`Locations` ends in `#baloo`),
#     with Baloo's word-start matching (3 hits, not "myreport");
#   - "Search live" in the status bar walks instead: 4 hits;
#   - `[search] index = "plocate"` (a hand edit, applied live): from plocate's database, which
#     lacks the file made after it was built (3 hits, `#plocate`);
#   - a content search with plocate chosen walks, and the status bar says why;
#   - `index = "walk"` never uses an index.
# The fixture lives under target/, not /tmp: updatedb.conf skips /tmp. Captures
# OUT_DIR/search-index-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6,
# baloo (baloo_file, baloosearch6), plocate (updatedb, and /var/lib/plocate/plocate.db) and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/search-index.sh OUT_DIR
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
        grim "$out/search-index-failed.png" || :
        cp "$W"/app.log "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null | head -1 || :
    }
    shot() {
        grim "$out/$1.png"
        magick "$out/$1.png" -negate "$W/$1-neg.png"
        for img in "$out/$1.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }'
        done > "$W/$1.words"
    }
    type_text() {
        local text=$1 i c args=()
        for ((i = 0; i < ${#text}; i++)); do
            c=${text:i:1}
            case $c in
                :) args+=(shift-semicolon) ;;
                ' ') args+=(space) ;;
                *) args+=("$c") ;;
            esac
        done
        keys "${args[@]}"
    }
    wait_count() { # LOCATION COUNT: the first Locations field is LOCATION, COUNT items, done
        for _ in {1..100}; do
            [[ "$(locations | cut -f1,2)" == "$1"$'\t'"$2" ]] && return
            sleep 0.1
        done
        return 1
    }
    search() { # QUERY: clear the field, type, Enter
        keys ctrl-f
        keys ctrl-a backspace
        type_text "$1"
        keys enter
    }
    index() { # SETTING: as if edited by hand in config.toml
        printf '[search]\nindex = "%s"\n' "$1" > "$XDG_CONFIG_HOME/xxplorer/config.toml"
        sleep 1.5
    }

    # A private Baloo on this bus, indexing the fixture's home.
    /usr/lib/kf6/baloo_file >"$W/baloo.log" 2>&1 &
    echo $! > "$W/baloo.pid"
    for _ in {1..60}; do
        [[ "$(baloosearch6 report 2>/dev/null | grep -c '^/')" == 3 ]] && break
        sleep 0.5
    done
    [[ "$(baloosearch6 report 2>/dev/null | grep -c '^/')" == 3 ]] || fail "Baloo indexed the fixture"

    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h" >"$W/app.log" 2>&1 &
    app=$!
    sleep 2.5
    wait_count "$h" 2 || fail "home lists its 2 items ($(locations))"
    sleep 1

    search report
    wait_count "search:$h?report#baloo" 3 || fail "Auto asks Baloo for a search of home ($(locations))"
    sleep 0.5
    shot search-index-baloo
    grep -qi "^baloo" "$W/search-index-baloo.words" || fail "the status bar names Baloo"
    pass "Auto: Baloo answers a search of home (3 word-start matches, #baloo)"

    read -r lx ly < <(awk -F '\t' '$1 == "live" && $3 > 760 { print $2, $3; exit }' "$W/search-index-baloo.words") ||
        fail "the status bar offers Search live"
    ptr move "$lx" "$ly" click
    wait_count "search:$h?report" 4 || fail "Search live walks the folder ($(locations))"
    pass "Search live walks instead: 4 hits, \"myreport\" among them"

    index plocate
    search report
    wait_count "search:$h?report#plocate" 3 || fail "plocate answers when chosen ($(locations))"
    sleep 0.5
    shot search-index-plocate
    grep -q "^updated" "$W/search-index-plocate.words" || fail "the status bar says how old plocate's database is"
    pass "plocate chosen: its database answers, without the file made after it was built (#plocate)"

    search "content:quarterly"
    wait_count "search:$h?content:quarterly" 1 || fail "a content search walks with plocate chosen ($(locations))"
    sleep 0.5
    shot search-index-content
    grep -q "^names" "$W/search-index-content.words" || fail "the status bar says plocate only knows names"
    pass "a content search walks with plocate chosen, and says why"

    index walk
    search report
    wait_count "search:$h?report" 4 || fail "walk never uses an index ($(locations))"
    pass "index = walk: a live search"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
command -v baloosearch6 >/dev/null && [[ -x /usr/lib/kf6/baloo_file ]] || { echo "SKIP: Baloo isn't installed"; exit 0; }
command -v updatedb >/dev/null && [[ -e /var/lib/plocate/plocate.db ]] || { echo "SKIP: plocate isn't set up"; exit 0; }
out=$(mkdir -p "$1" && cd "$1" && pwd)
mkdir -p "$cargo_target"
W=$(mktemp -d -p "$cargo_target" e2e-search-index.XXXXXX)
trap '[[ -f "$W/baloo.pid" ]] && kill "$(cat "$W/baloo.pid")" 2>/dev/null; rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h/docs" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config/xxplorer}
chmod 700 "$W/runtime"
printf 'quarterly\n' > "$h/report.txt"
printf 'draft\n' > "$h/docs/report-draft.md"
printf 'mine\n' > "$h/docs/myreport.txt"
# plocate's database knows these three; the next file is made after it.
updatedb -l 0 -o "$W/plocate.db" -U "$h"
printf 'late\n' > "$h/docs/report-late.txt"
cat > "$W/xdg/config/baloofilerc" <<EOF
[Basic Settings]
Indexing-Enabled=true

[General]
dbVersion=2
folders[\$e]=$h/
only basic indexing=false
EOF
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
# LOCATE_PATH adds the private database to plocate's own (which doesn't cover target/'s
# fresh folder); results outside the searched folder are dropped anyway.
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$W/xdg/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$h" W \
    LOCATE_PATH="$W/plocate.db" \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=shadcn-dark XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 180s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS search index backends (captures in $out)"

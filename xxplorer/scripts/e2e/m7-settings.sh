#!/usr/bin/env bash
# M7 first-week settings S10, S3, S20 on a private headless labwc and private bus:
#   1. `[general] startup = FOLDER` with `startup_split`: a launch without paths opens that
#      folder in split view (two panes in `Locations`), not the last session,
#   2. `[files] natural_sort = false`: type-ahead "f" picks file10 (plain order); a hand edit to
#      `true` re-sorts the open folder and, from the top, "f" picks file2,
#   3. `[behaviour] typing = "filter"`: typing in the list goes to the header field and narrows
#      the folder,
#   4. `typing = "search"`: once typing pauses, a search below the folder runs; Escape undoes it,
#   5. a startup folder that's gone opens Home with a bar saying so.
# Captures OUT_DIR/m7-settings-*.png. Needs labwc, grim, tesseract, wayland-scanner, cc, qdbus6 and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/m7-settings.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    h="$W/home"
    p="$h/Projects"
    keys() { "$W/keyboard" "$@"; sleep 0.4; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/m7-settings-failed.png" || :
        cp "$W"/app.log "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    config() { printf '%s\n' "$@" > "$W/xdg/config/xxplorer/config.toml"; sleep 1; }
    wait_line() { # REGEX: some pane's Locations line matches
        for _ in {1..100}; do
            locations | grep -qE "$1" && return
            sleep 0.1
        done
        return 1
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" >"$W/app.log" 2>&1 &
    app=$!
    sleep 2.5
    wait_line "^$p"$'\t'"4$" || fail "the startup folder opens ($(locations | tr '\n' '|'))"
    [[ $(locations | grep -c "^$p"$'\t'"4") == 2 ]] ||
        fail "split view: two panes on the folder ($(locations | tr '\n' '|'))"
    grim "$out/m7-settings-start.png"
    pass "a launch without paths opens the startup folder, split"

    keys f
    wait_line $'\t'"$p/file10$" || fail "plain order: f picks file10 ($(locations | tr '\n' '|'))"
    pass "plain name order: file10 before file2"
    config '[general]' "startup = \"$p\"" 'startup_split = true' '[files]' 'natural_sort = true' \
        '[behaviour]' 'typing = "select"'
    sleep 0.8 # type-ahead forgets after a second
    # Type-ahead looks from the cursor on: start at the top (the folder deep/).
    keys home f
    wait_line $'\t'"$p/file2$" || fail "natural order after a hand edit: f picks file2 ($(locations | tr '\n' '|'))"
    pass "a hand edit to natural_sort re-sorts the open folder"

    config '[general]' "startup = \"$p\"" 'startup_split = true' '[files]' 'natural_sort = true' \
        '[behaviour]' 'typing = "filter"'
    keys a
    wait_line "^$p"$'\t'"1$" || fail "typing filters to banana.txt ($(locations | tr '\n' '|'))"
    grim "$out/m7-settings-filter.png"
    pass "typing = filter: a key in the list narrows the folder"

    config '[general]' "startup = \"$p\"" 'startup_split = true' '[files]' 'natural_sort = true' \
        '[behaviour]' 'typing = "search"'
    keys p
    wait_line "^search:$p\\?ap"$'\t'"1$" || fail "a pause searches below for ap ($(locations | tr '\n' '|'))"
    grim "$out/m7-settings-search.png"
    pass "typing = search: a pause searches below the folder (apple, in deep/)"

    keys escape
    wait_line "^$p"$'\t'"4$" || fail "Escape clears the typing and shows the folder ($(locations | tr '\n' '|'))"
    pass "Escape undoes the typing"

    # A startup folder that's gone: Home, with a bar saying so.
    kill "$app"
    wait "$app" 2>/dev/null || :
    grep -q panicked "$W/app.log" && fail "the app panicked"
    config '[general]' "startup = \"$h/Gone\""
    "$cargo_target/debug/xxplorer" >"$W/app.log" 2>&1 &
    app=$!
    sleep 2.5
    wait_line "^$h"$'\t'"1$" || fail "a missing startup folder opens Home ($(locations | tr '\n' '|'))"
    grim "$out/m7-settings-gone.png"
    tesseract "$out/m7-settings-gone.png" stdout 2>/dev/null | grep -q "startup folder" ||
        fail "a bar says the startup folder isn't there"
    pass "a missing startup folder opens Home with a notice"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h/Projects/deep" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config/xxplorer}
chmod 700 "$W/runtime"
for f in file2 file10 banana.txt; do printf 'x\n' > "$h/Projects/$f"; done
printf 'x\n' > "$h/Projects/deep/apple"
cat > "$W/xdg/config/xxplorer/config.toml" <<TOML
[general]
startup = "$h/Projects"
startup_split = true
[files]
natural_sort = false
[behaviour]
typing = "select"
TOML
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
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$W/xdg/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$h" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=shadcn-dark XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 120s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS M7 settings (captures in $out)"

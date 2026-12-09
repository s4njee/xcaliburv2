#!/usr/bin/env bash
# Settings backlog S1 (hidden items) on a private headless labwc and private bus. A home folder
# with dotfiles, a dot-folder, a `.hidden` list, a backup file and a subfolder; the item counts
# come from the D-Bus `Locations` call:
#   1. by default dotfiles, dot-folders and names in `.hidden` are hidden,
#   2. Ctrl+H shows them, with hidden items sorted after the others,
#   3. the choice is per folder: a subfolder still hides; Back shows home's again,
#   4. it survives a restart,
#   5. hand edits to config.toml apply live: dot-folders kept hidden under Ctrl+H, a hide
#      pattern, ignoring `.hidden`, and show_hidden for folders without a choice.
# Captures OUT_DIR/s1-*.png. Needs labwc, grim, wayland-scanner, cc, qdbus6 and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/settings-s1-hidden.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    h="$W/home"
    keys() { "$W/keyboard" "$@"; sleep 0.5; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/s1-failed.png" || :
        cp "$W"/app*.log "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    here() { locations | head -1 | cut -f1; }
    items() { locations | head -1 | cut -f2; }
    selected() { locations | head -1 | cut -f3- | tr '\t' '\n' | sed '/^$/d'; }
    wait_for() { # COMMAND EXPECTED
        for _ in {1..50}; do [[ "$($1)" == "$2" ]] && return; sleep 0.1; done
        return 1
    }
    launch() {
        "$cargo_target/debug/xxplorer" "$h" >>"$W/app.log" 2>&1 &
        app=$!
        sleep 2.5
    }
    config() { printf '%s\n' "$@" > "$W/xdg/config/xxplorer/config.toml"; }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    launch

    # Home: .bashrc .cache/ .hidden listed notes.txt notes.txt~ src/ (7). Shown by default:
    # notes.txt notes.txt~ src.
    wait_for items 3 || fail "dotfiles, dot-folders and .hidden names are hidden ($(items) items)"
    pass "S1 dotfiles, dot-folders and names in .hidden are hidden by default (3 items)"

    keys ctrl-h
    wait_for items 7 || fail "Ctrl+H shows hidden items ($(items) items)"
    keys home
    [[ "$(selected)" == "$h/src" ]] || fail "hidden items sort last: src is first ($(selected))"
    keys end
    case "$(basename "$(selected)")" in
        .bashrc | .hidden | listed) ;;
        *) fail "hidden items sort last: a hidden file is last ($(selected))" ;;
    esac
    grim "$out/s1-shown.png"
    pass "S1 Ctrl+H shows hidden items (7), sorted after the others"

    keys home enter
    wait_for here "$h/src" || fail "into src (at $(here))"
    wait_for items 1 || fail "src keeps hiding: its own choice ($(items) items)"
    keys alt-left
    wait_for here "$h" || fail "Back to home (at $(here))"
    wait_for items 7 || fail "home still shows hidden items after Back ($(items) items)"
    pass "S1 Ctrl+H is remembered per folder"

    keys ctrl-q
    wait "$app" 2>/dev/null || :
    launch
    wait_for here "$h" || fail "relaunched at home (at $(here))"
    wait_for items 7 || fail "Ctrl+H's choice survives a restart ($(items) items)"
    pass "S1 Ctrl+H's choice survives a restart"

    config '[files]' 'hidden_folders = "hide"'
    wait_for items 6 || fail "hidden_folders = hide keeps .cache out under Ctrl+H ($(items) items)"
    grim "$out/s1-dot-folders.png"
    pass "S1 hidden_folders = \"hide\" keeps dot-folders hidden while dotfiles show"

    config '[files]' 'hidden_folders = "hide"' 'hide_patterns = ["*~"]'
    sleep 1
    [[ "$(items)" == 6 ]] || fail "a pattern match shows under Ctrl+H ($(items) items)"
    keys ctrl-h
    wait_for items 2 || fail "with Ctrl+H off, *~ hides notes.txt~ ($(items) items)"
    pass "S1 hide_patterns count as hidden"

    config '[files]' 'hide_patterns = ["*~"]' 'honour_hidden_file = false'
    wait_for items 3 || fail "honour_hidden_file = false shows listed ($(items) items)"
    pass "S1 honour_hidden_file = false ignores .hidden"

    config '[files]' 'show_hidden = true'
    wait_for items 7 || fail "show_hidden = true applies to folders without a choice ($(items) items)"
    keys home enter
    wait_for here "$h/src" || fail "into src again (at $(here))"
    wait_for items 2 || fail "src shows .git under show_hidden = true ($(items) items)"
    pass "S1 show_hidden = true applies to every folder without a Ctrl+H choice"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h/.cache" "$h/src/.git" "$W/config" "$W/runtime" \
    "$W/xdg/"{cache,state,data} "$W/xdg/config/xxplorer"
for f in .bashrc listed notes.txt notes.txt~ src/main.rs; do printf 'x\n' > "$h/$f"; done
printf 'listed\n' > "$h/.hidden"
chmod 700 "$W/runtime"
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
    XXPLORER_THEME=dark-chrome
export XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 180s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS S1 hidden items (captures in $out)"

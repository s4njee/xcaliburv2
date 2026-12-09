#!/usr/bin/env bash
# M7 first-week settings S2, S24, S8, S12 on a private headless labwc and private bus:
#   1. `[files] extensions = "hide-all"`: names draw without their extension,
#   2. `[confirm] run_executables = "run"`: Enter on an executable script runs it (through a
#      `systemd-run` stand-in on PATH); `"ask"` shows "Run “hello.sh”?" instead, and its
#      "Open in Stub editor" starts the type's default app directly (not xdg-open, which KIO
#      refuses for executables),
#   3. `[confirm] trash = true`: Delete asks "Move to Trash"; ticking "Don't ask again" writes
#      `trash = false`, and the next Delete trashes at once,
#   4. `[general] external_open = "tab"`: a second `xxplorer DIR` opens a tab, not a window,
#   5. `[confirm] close_tabs = true`: the close button asks "Close 2 tabs",
#   6. `[general] split_close = "active"`: ending split view keeps the other pane,
#   7. `external_open = "window"`: a second `xxplorer DIR` opens a window.
# Captures OUT_DIR/m7-p1-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/m7-settings-p1.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    h="$W/home"
    a="$h/A"
    keys() { "$W/keyboard" "$@"; sleep 0.5; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.4; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/m7-p1-failed.png" || :
        cp "$W"/app.log "$out/" 2>/dev/null
        cp "$W"/xdg/config/xxplorer/config.toml "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    shot() {
        grim "$out/$1.png"
        magick "$out/$1.png" -negate "$W/$1-neg.png"
        for img in "$out/$1.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }'
        done > "$W/$1.words"
    }
    seen() { grep -qE "^$2"$'\t' "$W/$1.words"; }
    at() { grep -m1 -E "^$2"$'\t' "$W/$1.words" | cut -f2,3 | tr '\t' ' '; }
    config() { # the lines of config.toml
        printf '%s\n' "$@" > "$W/xdg/config/xxplorer/config.toml"
        sleep 1
    }
    wait_lines() { # REGEX COUNT: COUNT Locations lines, the first matching REGEX
        for _ in {1..100}; do
            local l
            l=$(locations)
            [[ $(grep -c . <<< "$l") == "$2" ]] && head -1 <<< "$l" | grep -qE "$1" && return
            sleep 0.1
        done
        return 1
    }
    base=('[files]' 'extensions = "hide-all"' '[general]' 'external_open = "tab"'
        'split_close = "active"' '[confirm]' 'trash = true' 'close_tabs = true')
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$a" >"$W/app.log" 2>&1 &
    app=$!
    sleep 2.5
    wait_lines "^$a"$'\t'"5$" 1 || fail "A lists its 5 items ($(locations | tr '\n' '|'))"
    shot m7-p1-names
    seen m7-p1-names report || fail "report.pdf shows as report"
    seen m7-p1-names 'report\.pdf' && fail "the extension is hidden"
    pass "extensions = hide-all: names draw without their extension"

    keys h enter
    for _ in {1..30}; do [[ -e "$W/ran" ]] && break; sleep 0.1; done
    [[ -e "$W/ran" ]] || fail "Enter ran hello.sh"
    pass "run_executables = run: Enter runs an executable script"

    config "${base[@]}" 'run_executables = "ask"' # the last table is [confirm]
    rm -f "$W/ran"
    keys enter
    sleep 1
    shot m7-p1-ask
    seen m7-p1-ask 'program\.?' || fail "a Run dialog asks"
    [[ -e "$W/ran" ]] && fail "nothing ran before answering"
    seen m7-p1-ask 'Stub' || fail "Open names the type's default app (Stub editor)"
    pass "run_executables = ask: Enter asks Run, Run in terminal or Open in Stub editor"
    # Open goes to the app itself: KIO (xdg-open on Plasma) refuses executable files.
    pos=$(at m7-p1-ask 'Open') || fail "the Open in Stub editor button"
    ptr move $pos click
    for _ in {1..30}; do [[ -e "$W/opened" ]] && break; sleep 0.1; done
    [[ -e "$W/opened" ]] || fail "Open launched the stub editor on hello.sh"
    grep -q "hello.sh" "$W/opened" || fail "the editor got hello.sh ($(cat "$W/opened"))"
    [[ -e "$W/ran" ]] && fail "Open didn't run the script"
    pass "Open in its app launches the default app directly, without running it"

    keys k delete
    sleep 1
    shot m7-p1-trash
    seen m7-p1-trash 'Trash\?' || fail "Delete asks before moving to the Trash"
    pos=$(at m7-p1-trash "Don't") || fail "the dialog has Don't ask again"
    ptr move $pos click
    keys enter
    wait_lines "^$a"$'\t'"4$" 1 || fail "keep.txt went to the Trash ($(locations | tr '\n' '|'))"
    grep -qx 'trash = false' "$W/xdg/config/xxplorer/config.toml" ||
        fail "Don't ask again wrote trash = false ($(tr '\n' '|' < "$W/xdg/config/xxplorer/config.toml"))"
    keys r delete
    wait_lines "^$a"$'\t'"3$" 1 || fail "the next Delete trashes at once ($(locations | tr '\n' '|'))"
    pass "confirm trash: asks, Don't ask again turns it off, then Delete trashes at once"

    "$cargo_target/debug/xxplorer" "$a/sub" >>"$W/app.log" 2>&1
    wait_lines "^$a/sub"$'\t'"0$" 1 || fail "a second launch opens a tab in this window ($(locations | tr '\n' '|'))"
    pass "external_open = tab: a second launch opens a tab"

    ptr move 1259 23 click
    sleep 1
    shot m7-p1-close
    seen m7-p1-close 'tabs' || fail "closing a window with 2 tabs asks"
    keys escape
    sleep 0.5
    wait_lines "^$a/sub" 1 || fail "Cancel keeps the window"
    pass "confirm close_tabs: the close button asks first"

    keys f3
    wait_lines "^$a/sub" 2 || fail "F3 splits ($(locations | tr '\n' '|'))"
    keys alt-up
    wait_lines "^$a"$'\t' 2 || fail "the active pane goes up to A ($(locations | tr '\n' '|'))"
    keys f3
    wait_lines "^$a/sub"$'\t' 1 || fail "split_close = active keeps the other pane, sub ($(locations | tr '\n' '|'))"
    pass "split_close = active: ending split view closes the active pane"

    config '[general]' 'external_open = "window"' '[confirm]' 'run_executables = "ask"'
    "$cargo_target/debug/xxplorer" "$h" >>"$W/app.log" 2>&1
    for _ in {1..50}; do [[ $(locations | grep -c .) == 2 ]] && break; sleep 0.1; done
    [[ $(locations | grep -c .) == 2 ]] || fail "external_open = window opens a second window ($(locations | tr '\n' '|'))"
    pass "external_open = window: a second launch opens a window"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h/A/sub" "$W/bin" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config/xxplorer}
chmod 700 "$W/runtime"
printf '%%PDF-1.4\n' > "$h/A/report.pdf"
printf 'keep\n' > "$h/A/keep.txt"
printf 'x\n' > "$h/A/notes.txt"
printf '#!/bin/sh\ntouch %q\n' "$W/ran" > "$h/A/hello.sh"
chmod +x "$h/A/hello.sh"
# The private session has no systemd user manager: run what follows `--`.
cat > "$W/bin/systemd-run" <<'SH'
#!/bin/sh
while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do shift; done
shift
exec "$@"
SH
chmod +x "$W/bin/systemd-run"
# A stand-in editor, the default app for shell scripts: records what it was asked to open.
printf '#!/bin/sh\nprintf "%%s\\n" "$@" > %q\n' "$W/opened" > "$W/bin/stub-editor"
chmod +x "$W/bin/stub-editor"
mkdir -p "$W/xdg/data/applications"
printf '[Desktop Entry]\nType=Application\nName=Stub editor\nExec=%s %%f\nMimeType=application/x-shellscript;text/x-shellscript;\n' \
    "$W/bin/stub-editor" > "$W/xdg/data/applications/stub-editor.desktop"
printf '[Default Applications]\napplication/x-shellscript=stub-editor.desktop\ntext/x-shellscript=stub-editor.desktop\n' \
    > "$W/xdg/config/mimeapps.list"
cat > "$W/xdg/config/xxplorer/config.toml" <<'TOML'
[files]
extensions = "hide-all"
[general]
external_open = "tab"
split_close = "active"
[confirm]
trash = true
close_tabs = true
run_executables = "run"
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
xml=$(find "$reg" -name wlr-virtual-pointer-unstable-v1.xml -print -quit)
wayland-scanner client-header "$xml" "$W/pointer.h"
wayland-scanner private-code "$xml" "$W/pointer.c"
cc -I "$W" "$root/spikes/dnd/virtual-pointer.c" "$W/pointer.c" -lwayland-client -o "$W/pointer"
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$W/xdg/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$h" W \
    PATH="$W/bin:$PATH" \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=shadcn-dark XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 180s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS M7 first-week settings (captures in $out)"

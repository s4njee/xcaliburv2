#!/usr/bin/env bash
# Polish backlog B9 (spring-loaded folders, Places and tabs while dragging) on a private headless
# labwc and private bus, with virtual pointer input only:
#   1. holding a file drag over a folder opens it after ~700 ms, then over a folder inside it;
#      dropping there copies the file and the window stays where it was dropped,
#   2. a drag that sprang a folder open and is released where nothing accepts it (the header)
#      returns to the folder it started in,
#   3. the same for a Places entry,
#   4. holding a drag over another tab switches to it; cancelling switches back,
#   5. a drag between two xxplorer processes (a real Wayland drag, out of one app and into
#      another) springs a folder open in the receiving window and drops into it; a cancelled
#      one returns the receiving window to where it was.
# Captures OUT_DIR/b9-*.png. Needs labwc, grim, wayland-scanner, cc, qdbus6 and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/polish-b9-spring.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    H="$W/home"
    keys() { "$W/keyboard" "$@"; sleep 0.5; }
    ptr() { "$W/pointer" 1280 800 "$@"; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/b9-failed.png" || :
        cp "$W"/app*.log "$out/" 2>/dev/null
        exit 1
    }
    location() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null | head -1 | cut -f1 || :
    }
    expect() {
        for _ in {1..40}; do [[ "$(location)" == "$1" ]] && return; sleep 0.1; done
        fail "$2 (location '$(location)', expected '$1')"
    }
    titles() { "$W/titles" | awk -F '\t' '$1 == "dev.xxplorer.Xxplorer" { print $2 }'; }
    expect_title() {
        for _ in {1..40}; do titles | grep -qx "$1" && return; sleep 0.1; done
        fail "$2 (windows: $(titles | tr '\n' ',') expected '$1')"
    }
    # Pointer commands for a glide from (X, Y) to (TX, TY) in small steps.
    glide() {
        local x=$1 y=$2 tx=$3 ty=$4 steps=10 i
        for ((i = 1; i <= steps; i++)); do
            printf 'move %d %d wait 20 ' $((x + (tx - x) * i / steps)) $((y + (ty - y) * i / steps))
        done
    }
    # One whole drag in the background (the virtual pointer must stay alive while the button
    # is down): `drag CMD...` with glide output and waits spliced in.
    drag() { ptr "$@" & dragging=$!; }
    drag_done() { wait "$dragging" 2>/dev/null || :; sleep 0.4; }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$H" >"$W/app.log" 2>&1 &
    app=$!
    sleep 3
    expect "$H" "the app opened the fixture"
    grim "$out/b9-home.png"
    # 1. note.txt (fifth row, y 229) held over deep (first row, y 101), then over inner inside it, dropped in inner.
    # shellcheck disable=SC2046
    drag move 290 229 down $(glide 290 229 290 101) wait 1300 move 296 103 wait 1300 \
        $(glide 296 103 700 500) wait 200 up
    expect "$H/deep" "holding the drag over deep opens it"
    expect "$H/deep/inner" "then holding it over inner opens that"
    drag_done
    grim "$out/b9-drop-menu.png"
    ptr move 745 521 click
    for _ in {1..30}; do [[ -e "$H/deep/inner/note.txt" ]] && break; sleep 0.1; done
    [[ -e "$H/deep/inner/note.txt" ]] || fail "Copy here copies note.txt into inner"
    sleep 0.5
    expect "$H/deep/inner" "after a drop the window stays where it was dropped"
    pass "B9 holding a drag over folders opens them; dropping there copies and stays"

    ptr move 58 160 click # Home, under My Computer and Gallery
    expect "$H" "back home through Places"

    # 2. Spring into deep, then let go on the header, where nothing takes files.
    # shellcheck disable=SC2046
    drag move 290 229 down $(glide 290 229 290 101) wait 1300 $(glide 290 101 640 24) wait 200 up
    expect "$H/deep" "holding the drag over deep opens it"
    drag_done
    expect "$H" "a cancelled drag returns to the folder it started in"
    [[ ! -e "$H/deep/note.txt" ]] || fail "a cancelled drag copies nothing"
    pass "B9 a cancelled drag returns to the folder it started in"

    # 3. The same through a Places entry (Documents, after My Computer, Gallery and Home).
    # shellcheck disable=SC2046
    drag move 290 229 down $(glide 290 229 77 192) wait 1300 $(glide 77 192 640 24) wait 200 up
    expect "$H/Documents" "holding the drag over the Documents place opens it"
    drag_done
    expect "$H" "cancelling returns from the place"
    pass "B9 Places entries spring open, and a cancelled drag comes back"

    # 4. Tabs: a second tab in deep; hold a drag from it over the first tab (Home).
    keys ctrl-t
    keys d e e enter
    expect "$H/deep" "the second tab is in deep"
    # With the tab strip, rows start at y 134; the first tab is at (300, 65).
    # shellcheck disable=SC2046
    drag move 290 134 down $(glide 290 134 300 65) wait 1300 $(glide 300 65 640 24) wait 200 up
    expect "$H" "holding the drag over the first tab switches to it"
    grim "$out/b9-tab.png"
    drag_done
    expect "$H/deep" "a cancelled drag switches back to the tab it started in"
    pass "B9 tabs spring open, and a cancelled drag switches back"
    kill "$app"
    wait "$app" 2>/dev/null || :

    # 5. Two processes side by side: src (left) and dst (right), a real Wayland drag between
    #    them. dst's rows are 640 px further right.
    XXPLORER_MULTI_INSTANCE=1 "$cargo_target/debug/xxplorer" "$H/src" >"$W/app-src.log" 2>&1 &
    sleep 2.5
    XXPLORER_MULTI_INSTANCE=1 "$cargo_target/debug/xxplorer" "$H/dst" >"$W/app-dst.log" 2>&1 &
    sleep 3
    expect_title "dst — xxplorer" "the second window opened"
    grim "$out/b9-two-windows.png"
    # shellcheck disable=SC2046
    drag move 300 101 down $(glide 300 101 940 101) wait 1300 $(glide 940 101 1000 500) wait 300 up
    expect_title "sub — xxplorer" "a drag from the other app springs sub open"
    drag_done
    for _ in {1..30}; do [[ -e "$H/dst/sub/ext.txt" ]] && break; sleep 0.1; done
    [[ -e "$H/dst/sub/ext.txt" && -e "$H/src/ext.txt" ]] ||
        fail "dropping from the other app copies ext.txt into sub"
    expect_title "sub — xxplorer" "the receiving window stays after the drop"
    pass "B9 a drag from another app springs a folder open and drops into it"

    # shellcheck disable=SC2046
    drag move 300 133 down $(glide 300 133 940 101) wait 1300 $(glide 940 101 400 24) wait 300 up
    expect_title "other — xxplorer" "the second drag springs other open"
    drag_done
    expect_title "sub — xxplorer" "a cancelled drag from another app returns the window"
    [[ ! -e "$H/dst/sub/other/ext2.txt" ]] || fail "the cancelled drag copied nothing"
    pass "B9 a cancelled drag from another app returns the receiving window"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
H="$W/home"
mkdir -p "$H/deep/inner" "$H/Documents" "$H/src" "$H/dst/sub/other" "$W/config" "$W/runtime" \
    "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
echo note > "$H/note.txt"
echo ext > "$H/src/ext.txt"
echo ext2 > "$H/src/ext2.txt"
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
build titles toplevel-titles.c wlr-foreign-toplevel-management-unstable-v1.xml toplevel -lwayland-client
# The first window is maximized; the two of case 5 sit side by side, matched by their titles.
cat > "$W/config/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="dev.xxplorer.Xxplorer" title="home — xxplorer"><action name="Maximize"/></windowRule>
    <windowRule identifier="dev.xxplorer.Xxplorer" title="src — xxplorer">
      <action name="ResizeTo" width="640" height="800"/><action name="MoveTo" x="0" y="0"/>
    </windowRule>
    <windowRule identifier="dev.xxplorer.Xxplorer" title="dst — xxplorer">
      <action name="ResizeTo" width="640" height="800"/><action name="MoveTo" x="640" y="0"/>
    </windowRule>
  </windowRules>
</labwc_config>
XML
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$W/xdg/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$H" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=shadcn-dark
# The design's own sizes (the default is 90 %, B13), which the coordinates below assume.
export XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 150s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS B9 (captures in $out)"

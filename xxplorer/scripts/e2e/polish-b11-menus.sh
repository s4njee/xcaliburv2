#!/usr/bin/env bash
# Polish backlog B11 (context menu gaps against Dolphin) on a private headless labwc and private
# bus, with a private app folder holding one fixture app, "Recorder", that writes down the
# files it is asked to open:
#   1. a folder's menu has Open in new window, which opens a second window there,
#   2. New file ▸ Link to file or folder… makes a symbolic link (lnk → a.txt),
#   3. New file ▸ Link to location (URL)… makes kde.desktop pointing at https://kde.org,
#   4. Open with ▸ Other application… opens a.txt with the app picked there (Recorder).
# Captures OUT_DIR/b11-*.png. Needs labwc, grim, wayland-scanner, cc, qdbus6 and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/polish-b11-menus.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    H="$W/home"
    keys() { "$W/keyboard" "$@"; sleep 0.4; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.4; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/b11-failed.png" || :
        cp "$W/app.log" "$out/" 2>/dev/null
        exit 1
    }
    titles() { "$W/titles" | awk -F '\t' '$1 == "dev.xxplorer.Xxplorer" { print $2 }'; }
    wait_for() { # TEST-ARGS... (as for [[ ]], via a function)
        for _ in {1..30}; do "$@" && return 0; sleep 0.1; done
        return 1
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$H" >"$W/app.log" 2>&1 &
    # Under load the window can take seconds to map: a click before it lands on the desktop.
    for _ in {1..150}; do titles | grep -qx "Home — xxplorer" && break; sleep 0.1; done
    sleep 1.5
    # Rows: docs y 101, a.txt 133.
    if "${B11_PROBE:-false}"; then
        ptr move 300 101 right-click
        sleep 0.3
        grim "$out/b11-folder-menu.png"
        keys escape
        ptr move 700 500 right-click
        sleep 0.3
        ptr move "${B11_NEW_FILE_X:-760}" "${B11_NEW_FILE_Y:-552}"
        sleep 0.5
        grim "$out/b11-new-file.png"
        keys escape escape
        ptr move 300 133 right-click
        sleep 0.3
        ptr move "${B11_OPEN_WITH_X:-360}" "${B11_OPEN_WITH_Y:-218}"
        sleep 0.5
        grim "$out/b11-open-with.png"
        echo 0 > "$W/result"
        exit
    fi
    # Menus open with their first item active; submenus open with Right.
    # Background menu: New folder…, New file ▸ (… Link to file or folder…, Link to location…).
    ptr move 700 500 right-click
    sleep 0.3
    keys down right end up
    grim "$out/b11-new-file.png"
    keys enter
    sleep 0.5
    keys l n k tab a dot t x t
    grim "$out/b11-link-dialog.png"
    keys enter
    wait_for test -L "$H/lnk" || fail "Link to file or folder… makes lnk"
    [[ "$(readlink "$H/lnk")" == a.txt ]] || fail "lnk points at a.txt ($(readlink "$H/lnk"))"
    pass "B11 Create New ▸ Link to file or folder… makes a symbolic link"

    ptr move 700 500 right-click
    sleep 0.3
    keys down right end enter
    sleep 0.5
    keys k d e tab end k d e dot o r g
    keys enter
    wait_for test -f "$H/kde.desktop" || fail "Link to location… makes kde.desktop"
    grep -q '^URL=https://kde.org$' "$H/kde.desktop" && grep -q '^Type=Link$' "$H/kde.desktop" ||
        fail "kde.desktop links to https://kde.org ($(tr '\n' '|' < "$H/kde.desktop"))"
    pass "B11 Create New ▸ Link to location (URL)… makes a desktop link"

    # A file's menu: Open, Open with ▸ (…, Other application…). Rows now: docs 101, a.txt 133.
    ptr move 300 133 right-click
    sleep 0.3
    keys down right end
    grim "$out/b11-open-with.png"
    keys enter
    sleep 0.6
    grim "$out/b11-other-app.png"
    ptr move "${B11_OPEN_X:-895}" "${B11_OPEN_Y:-481}" click
    wait_for test -f "$W/opened" || fail "Other application… opens a.txt with Recorder"
    grep -qx "$H/a.txt" "$W/opened" || fail "Recorder was given a.txt ($(cat "$W/opened"))"
    pass "B11 Open with ▸ Other application… opens the file with the app picked there"

    ptr move 300 101 right-click
    sleep 0.3
    ptr move "${B11_NEW_WINDOW_X:-403}" "${B11_NEW_WINDOW_Y:-185}" click
    wait_for eval 'titles | grep -qx "docs — xxplorer"' ||
        fail "Open in new window opens docs ($(titles | tr '\n' ','))"
    titles | grep -qx "Home — xxplorer" || fail "the first window stays ($(titles | tr '\n' ','))"
    pass "B11 Open in new window opens the folder in a second window"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
H="$W/home"
mkdir -p "$H/docs" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,config} \
    "$W/xdg/data/applications" "$W/xdg/sysdata"
chmod 700 "$W/runtime"
echo a > "$H/a.txt"
cat > "$W/recorder" <<EOF
#!/bin/sh
printf '%s\n' "\$@" > "$W/opened"
EOF
chmod +x "$W/recorder"
# Launches go through `systemd-run --user --scope`, which can't reach a user manager from this
# private session: a stand-in that runs the program after `--` keeps xxplorer's own path.
mkdir -p "$W/bin"
printf '#!/bin/sh\nwhile [ "$1" != -- ]; do shift; done\nshift\nexec "$@"\n' > "$W/bin/systemd-run"
chmod +x "$W/bin/systemd-run"
printf '[Desktop Entry]\nType=Application\nName=Recorder\nExec=%s %%F\n' "$W/recorder" \
    > "$W/xdg/data/applications/recorder.desktop"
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
cat > "$W/config/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="dev.xxplorer.Xxplorer"><action name="Maximize"/></windowRule>
  </windowRules>
</labwc_config>
XML
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$W/xdg/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_DATA_DIRS="$W/xdg/sysdata" \
    XDG_CONFIG_HOME="$W/xdg/config" HOME="$H" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=light XXPLORER_SCALE=100 PATH="$W/bin:$PATH"
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 120s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS B11 (captures in $out)"

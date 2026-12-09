#!/usr/bin/env bash
# Exercise the workspace through real KWin keys/pointer and the private Locations API.
#   cargo build -p xxplorer
#   XXPLORER_KWIN_BUS="$DBUS_SESSION_BUS_ADDRESS" \
#     dbus-run-session --config-file=scripts/e2e/session.conf -- \
#     scripts/e2e/m3-workspace.sh > /tmp/m3-workspace.log 2>&1
# Uses the 2560x1440, 1x input fixture used by spikes/dnd/drive.py.
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
bin="$cargo_target/debug/xxplorer"
work=$(mktemp -d)
app=
cleanup() {
    if [[ -n "$app" ]]; then
        kill "$app" 2>/dev/null || :
        wait "$app" 2>/dev/null || :
    fi
}
trap cleanup EXIT
: "${XXPLORER_KWIN_BUS:?Set XXPLORER_KWIN_BUS to the desktop bus before starting the private bus}"
unset XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
export XDG_STATE_HOME="$work/state" XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data"
export XXPLORER_THEME=shadcn-dark
a="$work/a"
b="$work/b"
c="$work/c"
mkdir -p "$a/folder" "$b" "$c"
touch "$a/file.txt" "$b/one.txt" "$c/two.txt"
printf 'split-pane transfer fixture\n' > "$a/folder/three.txt"

drive() {
    env DBUS_SESSION_BUS_ADDRESS="$XXPLORER_KWIN_BUS" python3 "$root/spikes/dnd/drive.py" "$@"
}
locations() {
    qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations 2>/dev/null
}
expect() {
    local label=$1 expected=$2 actual=
    for _ in {1..60}; do
        actual=$(locations || :)
        if [[ "$actual" == "$expected" ]]; then
            printf 'PASS %s\n' "$label"
            return
        fi
        sleep 0.1
    done
    printf 'FAIL %s\nExpected: %q\nActual:   %q\nApplication log: %s\n' \
        "$label" "$expected" "$actual" "$work/app.log" >&2
    exit 1
}
launch() {
    "$bin" "$@" >> "$work/app.log" 2>&1 &
    app=$!
}
place() {
    drive place dev.xxplorer.Xxplorer 200 150 1280 800 "$app"
}

launch "$a"
expect launch "$a"$'\t2'
place

"$bin" --new-tab --select "$b/one.txt"
expect 'CLI opens a new tab and reveals the requested file' "$b"$'\t1\t'"$b/one.txt"
drive keys ctrl+w
expect 'closing the CLI tab returns to the original' "$a"$'\t2'

drive keys ctrl+t
"$bin" "$b"
expect 'new tab accepts navigation' "$b"$'\t1'
drive keys ctrl+tab
expect 'first tab retains its folder' "$a"$'\t2'
drive mclick 467 280
expect 'middle-click opens a background tab' "$a"$'\t2'
drive keys ctrl+shift+tab
expect 'background tab opens the clicked folder' "$a/folder"$'\t1'
drive drag 478 214 834 214
drive keys ctrl+tab
expect 'drag reordered the first tab after the active tab' "$a"$'\t2'
drive keys ctrl+tab ctrl+w
expect 'close tab selects the visible neighbor' "$a/folder"$'\t1'

drive keys f3 ctrl+f3
"$bin" "$b"
expect 'split panes navigate independently' "$b"$'\t1\n'"$a/folder"$'\t1'
drive keys ctrl+f3
expect 'split focus switches the active pane' "$a/folder"$'\t1\n'"$b"$'\t1'
drive click 979 280
expect 'clicking a pane makes it the keyboard target' "$b"$'\t1\t'"$b/one.txt"$'\n'"$a/folder"$'\t1'
drive keys escape ctrl+f3
drive drag 950 425 1060 425
drive keys ctrl+f3 ctrl+f3
if [[ -n "${XXPLORER_M3_SCREENSHOT:-}" ]]; then
    env DBUS_SESSION_BUS_ADDRESS="$XXPLORER_KWIN_BUS" \
        timeout 10s spectacle -b -n -a -o "$XXPLORER_M3_SCREENSHOT"
fi

drive keys home f5
expect 'F5 copies the selection to the inactive pane' "$a/folder"$'\t1\t'"$a/folder/three.txt"$'\n'"$b"$'\t2'
cmp "$a/folder/three.txt" "$b/three.txt"
mv "$b/three.txt" "$b/copied.txt"
drive keys f6
expect 'F6 moves the selection to the inactive pane' "$a/folder"$'\t0\n'"$b"$'\t3'
cmp "$b/copied.txt" "$b/three.txt"
[[ ! -e "$a/folder/three.txt" ]]

drive keys ctrl+n
expect 'Ctrl+N opens another window' "$a/folder"$'\t0\n'"$b"$'\t3\n'"$a/folder"$'\t0'
"$bin" "$c"
expect 'CLI opens into the active window' "$a/folder"$'\t0\n'"$b"$'\t3\n'"$c"$'\t1'
drive keys ctrl+q
for _ in {1..60}; do
    kill -0 "$app" 2>/dev/null || break
    sleep 0.1
done
if kill -0 "$app" 2>/dev/null; then
    echo 'FAIL Ctrl+Q did not quit' >&2
    exit 1
fi
wait "$app"
app=
launch
expect 'cold launch restores the selected tab, split focus and both windows' "$a/folder"$'\t0\n'"$b"$'\t3\n'"$c"$'\t1'
python3 - "$XDG_STATE_HOME/xxplorer/state.sqlite" "$a" <<'PYTHON'
import os
import sqlite3
import sys

with sqlite3.connect(sys.argv[1]) as cx:
    ratio, = cx.execute("SELECT split_ratio FROM session_tab WHERE right_path IS NOT NULL").fetchone()
    assert 0.55 < ratio < 0.75, f"unexpected saved split ratio {ratio}"
    paths = cx.execute("SELECT left_path FROM session_tab ORDER BY window_position, position").fetchall()
    assert (os.fsencode(sys.argv[2]),) in paths, f"inactive tab missing from {paths}"
print("PASS inactive tab and divider resize saved across restart")
PYTHON
"$bin" --new-window "$b"
expect 'CLI --new-window creates an additional window' "$a/folder"$'\t0\n'"$b"$'\t3\n'"$c"$'\t1\n'"$b"$'\t3'
echo "Session DB and logs: $work"

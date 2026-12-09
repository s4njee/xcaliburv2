#!/usr/bin/env bash
# KWin fixture. All file operations are scoped to a temporary XDG state and data home.
#   XXPLORER_KWIN_BUS="$DBUS_SESSION_BUS_ADDRESS" \
#     dbus-run-session --config-file=scripts/e2e/session.conf -- \
#     scripts/e2e/m4-ops.sh > /tmp/m4-ops.log 2>&1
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
: "${XXPLORER_KWIN_BUS:?Set XXPLORER_KWIN_BUS before starting the private bus}"
unset XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
export XDG_STATE_HOME="$work/state" XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data"
export XXPLORER_THEME=shadcn-dark
left="$work/left"
right="$work/right"
trash="$XDG_DATA_HOME/Trash/files"
mkdir -p "$left" "$right"
printf 'copied data\n' > "$left/a-copy.txt"
printf 'dragged data\n' > "$left/z-drag.txt"

drive() {
    env DBUS_SESSION_BUS_ADDRESS="$XXPLORER_KWIN_BUS" python3 "$root/spikes/dnd/drive.py" "$@"
}
locations() {
    qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations 2>/dev/null
}
expect() {
    local label=$1 expected=$2 actual=
    for _ in {1..70}; do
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

"$bin" "$left" >"$work/app.log" 2>&1 &
app=$!
expect launch "$left"$'\t2'
drive place dev.xxplorer.Xxplorer 200 150 1280 800 "$app"
drive keys f3 ctrl+f3
"$bin" "$right"
expect split "$right"$'\t0\n'"$left"$'\t2'
drive keys ctrl+f3 home f5
expect 'journaled split copy' "$left"$'\t2\t'"$left/a-copy.txt"$'\n'"$right"$'\t1'
cmp "$left/a-copy.txt" "$right/a-copy.txt"
[[ -s "$(find "$XDG_STATE_HOME/xxplorer/jobs" -name '*.jsonl' -print -quit)" ]]

drive drag 464 280 1100 350 ctrl
expect 'internal Ctrl-drag copies the dragged row' "$left"$'\t2\t'"$left/a-copy.txt"$'\n'"$right"$'\t2'
cmp "$left/z-drag.txt" "$right/z-drag.txt"

drive keys f3 ctrl+shift+n
drive type added-folder
drive keys enter
expect 'New folder dialog creates a new folder' "$left"$'\t3\t'"$left/added-folder"
[[ -d "$left/added-folder" ]]

"$bin" --select "$left/z-drag.txt"
expect 'selected rename target' "$left"$'\t3\t'"$left/z-drag.txt"
drive keys f2 ctrl+a
drive type renamed.txt
drive keys enter
expect 'Rename dialog applies a journaled rename' "$left"$'\t3'
[[ -f "$left/renamed.txt" && ! -e "$left/z-drag.txt" ]]

"$bin" --select "$left/renamed.txt"
expect 'selected Trash target' "$left"$'\t3\t'"$left/renamed.txt"
drive keys delete
expect 'Delete moves the item to Trash' "$left"$'\t2'
[[ -f "$trash/renamed.txt" && -f "$XDG_DATA_HOME/Trash/info/renamed.txt.trashinfo" ]]
"$bin" --select "$trash/renamed.txt"
expect 'Trash listing shows the item' "$trash"$'\t1\t'"$trash/renamed.txt"
drive keys shift+f10 enter
expect 'Restore clears the displayed Trash entry' "$trash"$'\t0'
[[ -f "$left/renamed.txt" && ! -e "$trash/renamed.txt" ]]

"$bin" --select "$left/renamed.txt"
expect 'selected target for undoing Trash' "$left"$'\t3\t'"$left/renamed.txt"
drive keys delete
expect 'item moved to Trash before Undo' "$left"$'\t2'
drive keys ctrl+z
expect 'Ctrl+Z restores the item from Trash' "$left"$'\t3'
[[ -f "$left/renamed.txt" && ! -e "$trash/renamed.txt" ]]

drive keys ctrl+shift+n
drive type undo-after-restart
drive keys enter
expect 'created folder before restarting' "$left"$'\t4\t'"$left/undo-after-restart"
drive keys ctrl+q
wait "$app"
app=
"$bin" --select "$left/undo-after-restart" >>"$work/app.log" 2>&1 &
app=$!
expect 'reopened the same folder after restart' "$left"$'\t4\t'"$left/undo-after-restart"
drive place dev.xxplorer.Xxplorer 200 150 1280 800 "$app"
drive keys ctrl+z
expect 'Ctrl+Z uses persisted history after restart' "$left"$'\t3'
[[ ! -e "$left/undo-after-restart" && -d "$trash/undo-after-restart" ]]
echo "Fixture and logs: $work"

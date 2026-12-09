#!/usr/bin/env bash
# Folder merge and "Skip all like this" through the real UI on KWin (plan §6.5). File activity
# is confined to a temporary XDG home and fixture; the private bus has no activatable services.
#   XXPLORER_KWIN_BUS="$DBUS_SESSION_BUS_ADDRESS" \
#     dbus-run-session --config-file=scripts/e2e/session.conf -- \
#     scripts/e2e/m4-merge.sh > /tmp/m4-merge.log 2>&1
# Clicks assume the window is placed at 200,150 1280×800 (as below) at scale 1.
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
bin="$cargo_target/debug/xxplorer"
work=$(mktemp -d)
app=
cleanup() {
    chmod -R u+rw "$work" 2>/dev/null || :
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
mkdir -p "$left/photos/2026" "$right/photos/2025"
printf 'new a\n' > "$left/photos/a.jpg"
printf 'b\n' > "$left/photos/2026/b.jpg"
printf 'c\n' > "$right/photos/c.jpg"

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
    printf 'FAIL %s\nExpected: %q\nActual:   %q\n' "$label" "$expected" "$actual" >&2
    exit 1
}
eventually() { # label, command…
    local label=$1
    shift
    for _ in {1..70}; do
        if "$@"; then
            printf 'PASS %s\n' "$label"
            return
        fi
        sleep 0.1
    done
    printf 'FAIL %s\n' "$label" >&2
    exit 1
}
merged() {
    [[ "$(cat "$right/photos/a.jpg" 2>/dev/null)" == "new a" &&
        "$(cat "$right/photos/2026/b.jpg" 2>/dev/null)" == "b" &&
        "$(cat "$right/photos/c.jpg")" == "c" && -d "$right/photos/2025" ]]
}

"$bin" "$left" >"$work/app.log" 2>&1 &
app=$!
expect launch "$left"$'\t1'
drive place dev.xxplorer.Xxplorer 200 150 1280 800 "$app"
drive keys f3 ctrl+f3
"$bin" "$right"
expect split "$right"$'\t1\n'"$left"$'\t1'
drive keys ctrl+f3 home f5
sleep 3
shot() { env DBUS_SESSION_BUS_ADDRESS="$XXPLORER_KWIN_BUS" spectacle -b -n -a -o "$work/$1.png" || :; }
shot conflict-card
# Job card: "Review conflict" (bottom right), then the dialog's Merge button.
drive click 1175 929
sleep 1.5
shot conflict-dialog
drive click 1045 698
eventually 'Merge copies the folder contents into the existing folder' merged
[[ -f "$left/photos/a.jpg" && -f "$left/photos/2026/b.jpg" ]] && echo 'PASS copy merge keeps the source'

# Two unreadable files fail the same way: one "Skip all 2 like this" resolves both.
drive click 1421 929 # Dismiss the two summary cards (the lower one each time)
drive click 1421 929
printf 'secret\n' > "$left/locked-1.txt"
printf 'secret\n' > "$left/locked-2.txt"
chmod 000 "$left/locked-1.txt" "$left/locked-2.txt"
# Focus the left pane's empty space, then select the two files (sorted after the folder).
drive click 690 550
drive keys home down shift+down
expect 'two locked files selected' "$left"$'\t3\t'"$left/locked-1.txt"$'\t'"$left/locked-2.txt"$'\n'"$right"$'\t1'
drive keys f5
sleep 3
shot skip-all-card
# The card offers "Skip all 2 like this" left of Skip / Retry / Discard.
drive click 1110 929
skipped() {
    [[ ! -e "$right/locked-1.txt" && ! -e "$right/locked-2.txt" ]] &&
        ! compgen -G "$right/.xxpart-*" >/dev/null &&
        grep -c '"record":"skipped"' "$XDG_STATE_HOME"/xxplorer/jobs/*.jsonl | grep -q ':2$' 
}
eventually 'Skip all like this resolves both permission errors and finishes the job' skipped
job=$(grep -l '"record":"skipped"' "$XDG_STATE_HOME"/xxplorer/jobs/*.jsonl | xargs grep -c '"record":"skipped"' | grep ':2$' | cut -d: -f1)
grep -q '"record":"finished"' "$job" && echo 'PASS the two-error job finished with both items skipped'
shot skip-all-done
echo "Fixture and logs: $work"

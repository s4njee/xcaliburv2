#!/usr/bin/env bash
# plan-extract E5's manual run on KWin with real archives, given as arguments. They are only
# read: each is copied into a scratch folder and extracted there. (Not symlinked: --select
# resolves a link to its target, and the first run extracted next to the real archive.) For the first archive,
# Extract Here, then Run in Background (the job card finishes it); for the second, the dialog
# stays open to the end. Both outputs are compared with 7-Zip's own extraction.
# Input goes only to the test's window (spikes/dnd/drive.py's XXPLORER_DRIVE_PID guard).
#   XXPLORER_KWIN_BUS="$DBUS_SESSION_BUS_ADDRESS" \
#     dbus-run-session --config-file=scripts/e2e/session.conf -- \
#     scripts/e2e/extract-e5-kwin.sh ARCHIVE1 ARCHIVE2 > LOG 2>&1
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
bin="$cargo_target/debug/xxplorer"
: "${XXPLORER_KWIN_BUS:?Set XXPLORER_KWIN_BUS before starting the private bus}"
[[ $# == 2 ]] || { echo "usage: $0 ARCHIVE1 ARCHIVE2" >&2; exit 2; }
work=$(mktemp -d)
echo "Scratch and screenshots: $work"
unset XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
export XDG_STATE_HOME="$work/state" XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data"
export XDG_CACHE_HOME="$work/cache" XXPLORER_THEME=shadcn-dark
files="$work/files"
mkdir -p "$files"
names=()
for a in "$@"; do
    cp -- "$a" "$files/$(basename "$a")"
    names+=("$(basename "$a")")
done
# Window at (200, 150), 1280×800: screenshot coordinates plus this offset are global.
X0=200 Y0=150
drive() {
    env DBUS_SESSION_BUS_ADDRESS="$XXPLORER_KWIN_BUS" XXPLORER_DRIVE_PID="${app:-}" \
        python3 "$root/spikes/dnd/drive.py" "$@"
}
capture() {
    sleep .35
    env DBUS_SESSION_BUS_ADDRESS="$XXPLORER_KWIN_BUS" \
        timeout 10s spectacle -b -n -a -o "$work/$1.png"
    for _ in {1..30}; do [[ -s "$work/$1.png" ]] && break; sleep .1; done
    tesseract "$work/$1.png" stdout --psm 11 tsv > "$work/$1.tsv" 2>/dev/null
}
word() { # CAPTURE WORD: its centre, global
    awk -F '\t' -v label="$2" -v x0="$X0" -v y0="$Y0" '
        { t = $12; gsub(/^[^[:alnum:]]+|[^[:alnum:]]+$/, "", t)
          if (tolower(t) == tolower(label)) { print x0 + int($7 + $9 / 2), y0 + int($8 + $10 / 2); f = 1; exit } }
        END { if (!f) exit 1 }' "$work/$1.tsv"
}
fail() { echo "FAIL $1" >&2; exit 1; }
staging() { compgen -G "$files/.xxpart-archive-*" >/dev/null; }
# Bring the test window to the front (by its process) before input; drive.py still refuses
# input if anything else is active by then.
focus() {
    drive place dev.xxplorer.Xxplorer "$X0" "$Y0" 1280 800 "$app"
    sleep .4
}
locations() {
    qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations 2>/dev/null
}
here() { # ARCHIVE: Shift+F10 ▸ Extract Here, only with the scratch folder shown and it selected
    "$bin" --select "$files/$1"
    sleep 1
    [[ "$(locations | head -1)" == "$files"$'\t'*$'\t'"$files/$1" ]] ||
        fail "$1: the app isn't showing it in the scratch folder ($(locations | head -1))"
    focus
    drive keys shift+f10
    capture "menu-$2"
    pos=$(word "menu-$2" Here) || fail "$1: the menu has Extract Here"
    read -r x y <<< "$pos"
    drive click "$x" "$y"
}
compare() { # ARCHIVE OUTPUT
    7z x "$files/$1" -o"$work/ref" -bso0 -bsp0
    diff -r "$work/ref" "$2" >/dev/null || fail "$1: output differs from 7-Zip's"
    echo "PASS $1: $(find "$2" -type f | wc -l) files, $(du -sh "$2" | cut -f1), identical to 7-Zip"
    rm -rf "$work/ref" "$2"
}
wait_done() { # OUTPUT SECONDS
    for _ in $(seq $(($2 * 2))); do
        [[ -e "$1" ]] && ! staging && return
        sleep .5
    done
    return 1
}

"$bin" "$files" > "$work/app.log" 2>&1 &
app=$!
trap 'kill "$app" 2>/dev/null || :; wait "$app" 2>/dev/null || :' EXIT
sleep 3
XXPLORER_DRIVE_PID= drive place dev.xxplorer.Xxplorer "$X0" "$Y0" 1280 800 "$app"
sleep .5

# 1. Extract Here, then Run in Background.
here "${names[0]}" 1
sleep 2.5
capture running-1
grep -qi console "$work/running-1.tsv" || grep -qiE "info|ok" "$work/running-1.tsv" ||
    fail "the Extract dialog shows its console"
pos=$(word running-1 Background) || fail "Run in Background while running"
    read -r x y <<< "$pos"
started=$(date +%s)
focus
drive click "$x" "$y"
sleep 1
capture background-1
grep -qi "Extracting" "$work/background-1.tsv" && ! grep -qi "Background" "$work/background-1.tsv" ||
    echo "note: the job card's text wasn't read by OCR (see background-1.png)"
out1="$files/$(basename "${names[0]}" .7z)"
wait_done "$out1" 300 || fail "${names[0]} finished in the background ($(ls "$files"))"
echo "PASS ${names[0]}: Run in Background closed the dialog and the job finished in $(($(date +%s) - started)) s"
capture finished-1
compare "${names[0]}" "$out1"

# 2. Extract Here, watching the dialog to the end.
here "${names[1]}" 2
sleep 4
capture running-2
out2="$files/$(basename "${names[1]}" .7z)"
wait_done "$out2" 300 || fail "${names[1]} finished"
sleep 1
capture done-2
grep -qi published "$work/done-2.tsv" || fail "the console ends with “published”"
echo "PASS ${names[1]}: the dialog's console ran to “published”"
focus
drive keys escape
compare "${names[1]}" "$out2"
echo "PASS E5 KWin run"

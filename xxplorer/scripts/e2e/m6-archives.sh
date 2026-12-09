#!/usr/bin/env bash
# KWin fixture. Uses only scratch files and the private D-Bus session.
#   XXPLORER_KWIN_BUS="$DBUS_SESSION_BUS_ADDRESS" \
#     dbus-run-session --config-file=scripts/e2e/session.conf -- \
#     scripts/e2e/m6-archives.sh > /tmp/m6-archives.log 2>&1
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
bin="$cargo_target/debug/xxplorer"
work=$(mktemp -d)
echo "Fixture and screenshots: $work"
: "${XXPLORER_KWIN_BUS:?Set XXPLORER_KWIN_BUS before starting the private bus}"
unset XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
export XDG_STATE_HOME="$work/state" XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data"
export XDG_CACHE_HOME="$work/cache" XXPLORER_THEME=shadcn-dark
files="$work/files"
mkdir -p "$files" "$work/original"
printf 'inside the archive\n' > "$work/original/payload.txt"
printf 'for compression\n' > "$files/input.txt"
# This is an independently written input fixture. The app performs the tested operations.
bsdtar -czf "$files/bundle.tar.gz" -C "$work/original" payload.txt

# Input is only sent while the test's own window is active (XXPLORER_DRIVE_PID, set once the
# app starts); otherwise drive.py exits and the run stops.
drive() {
    env DBUS_SESSION_BUS_ADDRESS="$XXPLORER_KWIN_BUS" XXPLORER_DRIVE_PID="${app:-}" \
        python3 "$root/spikes/dnd/drive.py" "$@"
}
locations() {
    qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations 2>/dev/null
}
expect() {
    for _ in {1..60}; do
        [[ "$(locations || :)" == "$1" ]] && return
        sleep .1
    done
    echo "Unexpected file view: $(locations || :)" >&2
    return 1
}
capture() {
    sleep .35
    env DBUS_SESSION_BUS_ADDRESS="$XXPLORER_KWIN_BUS" \
        timeout 10s spectacle -b -n -a -o "$work/$1.png"
    tesseract "$work/$1.png" stdout --psm 11 tsv > "$work/$1.tsv" 2>/dev/null
}
word() {
    awk -F '\t' -v label="$2" '
        {
            token = $12
            gsub(/^[^[:alnum:]]+|[^[:alnum:]]+$/, "", token)
            if (tolower(token) == tolower(label)) {
                print int($7 + $9 / 2), int($8 + $10 / 2)
                found = 1
                exit
            }
        }
        END { if (!found) exit 1 }
    ' "$work/$1.tsv"
}

"$bin" --select "$files/bundle.tar.gz" > "$work/app.log" 2>&1 &
app=$!
trap 'kill "$app" 2>/dev/null || :; wait "$app" 2>/dev/null || :' EXIT
expect "$files"$'\t2\t'"$files/bundle.tar.gz"
sleep 1
drive place dev.xxplorer.Xxplorer 200 150 1280 800 "$app"
env DBUS_SESSION_BUS_ADDRESS="$XXPLORER_KWIN_BUS" timeout 8s \
    qdbus6 org.kde.KWin /KWin org.kde.KWin.queryWindowInfo > "$work/window.txt" &
query=$!
sleep .3
drive click 900 500
wait "$query"
[[ "$(awk '/^pid:/ { print $2 }' "$work/window.txt")" == "$app" ]]
"$bin" --select "$files/bundle.tar.gz"
expect "$files"$'\t2\t'"$files/bundle.tar.gz"
drive keys enter
capture archive
# OCR sometimes drops the dot ("payloadtxt").
grep -qi payload "$work/archive.tsv"
echo 'PASS Enter opens the archive browser and lists its file'
# The browser's buttons: Close, Extract Here, Extract To…, Extract Selected (plan-extract E4).
# Extract To… opens the options dialog; Enter extracts into a "bundle" folder, and the Extract
# dialog that follows is closed with Escape.
drive keys tab tab tab enter
capture extraction
word extraction Extract >/dev/null
drive keys enter
expect "$files"$'\t3\t'"$files/bundle.tar.gz"
cmp "$work/original/payload.txt" "$files/bundle/payload.txt"
drive keys escape
echo 'PASS the archive browser extracts the inspected archive'

"$bin" --select "$files/input.txt"
expect "$files"$'\t3\t'"$files/input.txt"
drive keys shift+f10
capture menu
word menu Compress >/dev/null
drive keys end up up right
capture compressors
word compressors TAR >/dev/null
drive keys enter
drive keys enter
expect "$files"$'\t4\t'"$files/input.txt"
bsdtar -xOf "$files/input.txt.zip" input.txt > "$work/compressed-input"
cmp "$files/input.txt" "$work/compressed-input"
echo 'PASS the item menu compresses its selected file as ZIP'

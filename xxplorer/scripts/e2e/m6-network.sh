#!/usr/bin/env bash
# Run through spikes/m6-network/loopback.sh --kwin with the fixture's private session bus.
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
: "${XXPLORER_SFTP_FIXTURE:?Start the M6 loopback fixture}"
: "${XXPLORER_KWIN_BUS:?The KWin check needs a desktop session}"
work="$XXPLORER_SFTP_FIXTURE/gui"
mkdir -p "$work/files"
printf 'local selection\n' > "$work/files/local.txt"
unset XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
export XDG_STATE_HOME="$work/state" XDG_DATA_HOME="$work/data" XDG_CONFIG_HOME="$work/config"
export XDG_CACHE_HOME="$work/cache" XXPLORER_THEME=shadcn-dark

drive() {
    env DBUS_SESSION_BUS_ADDRESS="$XXPLORER_KWIN_BUS" python3 "$root/spikes/dnd/drive.py" "$@"
}
locations() {
    qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations 2>/dev/null
}
expect_path() {
    for _ in {1..75}; do
        [[ "$(locations || :)" == "$1"* ]] && return
        sleep .1
    done
    echo "Unexpected location: $(locations || :)" >&2
    return 1
}
capture() {
    sleep .4
    env DBUS_SESSION_BUS_ADDRESS="$XXPLORER_KWIN_BUS" \
        timeout 10s spectacle -b -n -a -o "$work/$1.png"
    tesseract "$work/$1.png" stdout --psm 11 tsv > "$work/$1.tsv" 2>/dev/null
}
word() {
    awk -F '\t' -v label="$2" '
        {
            token = $12
            gsub(/^[^[:alnum:]]+|[^[:alnum:]]+$/, "", token)
            if (token == label) {
                print int($7 + $9 / 2), int($8 + $10 / 2)
                found = 1
                exit
            }
        }
        END { if (!found) exit 1 }
    ' "$work/$1.tsv"
}
click_word() {
    local point x y
    point=$(word "$@")
    read -r x y <<< "$point"
    drive click "$((x + frame_x - 10))" "$((y + frame_y - 10))"
}

"$cargo_target/debug/xxplorer" --select "$work/files/local.txt" > "$work/app.log" 2>&1 &
app=$!
cleanup() {
    kill "$app" 2>/dev/null || true
    wait "$app" 2>/dev/null || true
    for mount in "$XDG_RUNTIME_DIR"/xxplorer/sftp/host-*; do
        if findmnt -nr --mountpoint "$mount" -t fuse.xxplorer-sftp >/dev/null; then
            fusermount3 -u "$mount"
        fi
    done
}
trap cleanup EXIT
expect_path "$work/files"$'\t'
sleep 1
drive place dev.xxplorer.Xxplorer 200 150 1280 800 "$app"
env DBUS_SESSION_BUS_ADDRESS="$XXPLORER_KWIN_BUS" timeout 8s \
    qdbus6 org.kde.KWin /KWin org.kde.KWin.queryWindowInfo > "$work/window.txt" &
query=$!
sleep .3
drive click 900 500
wait "$query"
[[ "$(awk '/^pid:/ { print $2 }' "$work/window.txt")" == "$app" ]]
frame_x=$(awk '/^x:/ { print $2 }' "$work/window.txt")
frame_y=$(awk '/^y:/ { print $2 }' "$work/window.txt")

drive keys ctrl+shift+k
drive type "$XXPLORER_SMB_ADDRESS"
capture connect
# Add to Favourites (+, share backlog N3) is the last 36 px of the form's 512 px content,
# which starts at the left of "Favourites" (about 70 px wide), level with the address field
# 34 px below the "address" caption.
read -r fav_x _ <<< "$(word connect Favourites)"
read -r _ address_y <<< "$(word connect address)"
drive click "$((fav_x - 35 + 494 + frame_x - 10))" "$((address_y + 34 + frame_y - 10))"
for _ in {1..30}; do
    rg -qF "$XXPLORER_SMB_ADDRESS" "$XDG_DATA_HOME/user-places.xbel" 2>/dev/null && break
    sleep .1
done
drive keys enter
expect_path "$XDG_RUNTIME_DIR/gvfs/smb-share:"
rg -F "$XXPLORER_SMB_ADDRESS" "$XDG_DATA_HOME/user-places.xbel" >/dev/null
echo 'PASS Connect to Server opens the SMB share and keeps its address in KDE Places'

drive keys ctrl+shift+k
drive type "$XXPLORER_SFTP_ADDRESS"
drive keys enter
capture trust
word trust fingerprint >/dev/null
read -r verify_x verify_y <<< "$(word trust Verify)"
# Isolate the light button from the dark dialog for OCR.
trust_x=$((verify_x + 255))
trust_y=$((verify_y + 116))
magick "$work/trust.png" -crop "164x40+$trust_x+$trust_y" +repage "$work/trust-action.png"
tesseract "$work/trust-action.png" stdout --psm 7 2>/dev/null | rg -qi 'trust and connect'
drive click "$((frame_x - 10 + trust_x + 82))" "$((frame_y - 10 + trust_y + 18))"
if ! expect_path "$XDG_RUNTIME_DIR/xxplorer/sftp/"; then
    capture after-trust
    exit 1
fi
echo 'PASS Connect to Server prompts for the SSH fingerprint and opens the SFTP share'

drive keys ctrl+q
for _ in {1..50}; do
    kill -0 "$app" 2>/dev/null || break
    sleep .1
done
if kill -0 "$app" 2>/dev/null; then
    echo 'xxplorer did not exit after Ctrl+Q' >&2
    exit 1
fi
wait "$app"
for mount in "$XDG_RUNTIME_DIR"/xxplorer/sftp/host-*; do
    ! findmnt -nr --mountpoint "$mount" -t fuse.xxplorer-sftp >/dev/null
done

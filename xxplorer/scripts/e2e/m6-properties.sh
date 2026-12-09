#!/usr/bin/env bash
# KWin fixture using a private D-Bus session, temporary MIME associations and a scratch service.
#   XXPLORER_KWIN_BUS="$DBUS_SESSION_BUS_ADDRESS" \
#     dbus-run-session --config-file=scripts/e2e/session.conf -- \
#     scripts/e2e/m6-properties.sh > /tmp/m6-properties.log 2>&1
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
work=$(mktemp -d)
echo "Fixture and screenshots: $work"
: "${XXPLORER_KWIN_BUS:?Set XXPLORER_KWIN_BUS before starting the private bus}"
unset XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
export XDG_STATE_HOME="$work/state" XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data"
export XDG_CACHE_HOME="$work/cache" XDG_DATA_DIRS="$work/system" XXPLORER_THEME=shadcn-dark
folder="$work/files"
file="$folder/example.txt"
mkdir -p "$folder" "$XDG_CONFIG_HOME" "$XDG_DATA_HOME/applications" \
    "$XDG_DATA_HOME/kio/servicemenus" "$XDG_DATA_DIRS" "$work/bin" "$work/result"
ln -s /usr/share/mime "$XDG_DATA_DIRS/mime"
printf abc > "$file"
chmod 644 "$file"
nested="$folder/nested"
mkdir "$nested"
printf 'recursive fixture\n' > "$nested/child.txt"
chmod 755 "$nested"
chmod 644 "$nested/child.txt"
for label in First Second; do
    cat > "$XDG_DATA_HOME/applications/${label,,}-fixture.desktop" <<ENTRY
[Desktop Entry]
Type=Application
Name=$label fixture app
Exec=/usr/bin/true %f
MimeType=text/plain;
ENTRY
done
printf '[Default Applications]\ntext/plain=first-fixture.desktop;\n' > "$XDG_CONFIG_HOME/mimeapps.list"
cat > "$XDG_DATA_HOME/kio/servicemenus/fixture.desktop" <<ENTRY
[Desktop Entry]
Type=Service
MimeType=text/plain;
Actions=copy;
X-KDE-Priority=TopLevel
X-KDE-RequiredNumberOfUrls=1
[Desktop Action copy]
Name=Copy to test result
Exec=/usr/bin/cp %f "$work/result/"
ENTRY
chmod 700 "$XDG_DATA_HOME/kio/servicemenus/fixture.desktop"

drive() {
    env DBUS_SESSION_BUS_ADDRESS="$XXPLORER_KWIN_BUS" python3 "$root/spikes/dnd/drive.py" "$@"
}
capture() {
    sleep 0.3
    env DBUS_SESSION_BUS_ADDRESS="$XXPLORER_KWIN_BUS" \
        timeout 10s spectacle -b -n -a -o "$work/$1.png"
    # OCR at 2x: at 1x it misreads small labels ("SHA-1" as "SHAT", the Copy buttons).
    # `word` halves the coordinates back.
    magick "$work/$1.png" -resize 200% "$work/$1-2x.png"
    tesseract "$work/$1-2x.png" stdout --psm 11 tsv > "$work/$1.tsv" 2>/dev/null
}
word() {
    awk -F '\t' -v label="$2" -v line="${3:-}" '
        {
            token = $12
            gsub(/^[^[:alnum:]]+|[^[:alnum:]]+$/, "", token)
            if (token == label && (line == "" || (($8 + $10 / 2) / 2 - line)^2 < 100)) {
                print int(($7 + $9 / 2) / 2), int(($8 + $10 / 2) / 2)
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
    # Spectacle includes the 10 px client-side shadow around the window frame.
    drive click "$((x + frame_x - 10))" "$((y + frame_y - 10))"
}
locations() {
    qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations 2>/dev/null
}

# Keep test launches off the real user systemd manager. The fixture's Exec is absolute.
cat > "$work/bin/systemd-run" <<'SH'
#!/usr/bin/bash
while [[ $# -gt 0 && "$1" != -- ]]; do shift; done
[[ $# -gt 1 ]] || exit 1
shift
exec "$@"
SH
chmod 700 "$work/bin/systemd-run"
env PATH="$work/bin:$PATH" "$cargo_target/debug/xxplorer" --claim-file-manager1 --select "$file" > "$work/app.log" 2>&1 &
app=$!
trap 'kill "$app" 2>/dev/null || :; wait "$app" 2>/dev/null || :' EXIT
for _ in {1..70}; do
    [[ "$(locations || :)" == "$folder"$'\t2\t'"$file" ]] && break
    sleep .1
done
[[ "$(locations)" == "$folder"$'\t2\t'"$file" ]]
# The fixture replaces the XDG application directories, so match the launched PID.
sleep 1
drive place "" 200 150 1280 800 "$app"
env DBUS_SESSION_BUS_ADDRESS="$XXPLORER_KWIN_BUS" timeout 8s \
    qdbus6 org.kde.KWin /KWin org.kde.KWin.queryWindowInfo > "$work/window.txt" &
window_query=$!
sleep 0.3
drive click 900 500
wait "$window_query"
[[ "$(awk '/^pid:/ { print $2 }' "$work/window.txt")" == "$app" ]]
frame_x=$(awk '/^x:/ { print $2 }' "$work/window.txt")
frame_y=$(awk '/^y:/ { print $2 }' "$work/window.txt")
[[ -n "$frame_x" && -n "$frame_y" ]]
# Window inspection consumes the pointer click. Return to the selected fixture file.
"$cargo_target/debug/xxplorer" --select "$file"
drive keys alt+enter
capture properties
word properties Properties >/dev/null
word properties Permissions >/dev/null
echo 'PASS Alt+Enter opens Properties'

# Properties is in tabs (2026-12-03): Checksums, then Permissions, then General.
click_word properties Checksums
capture checksums-tab
click_word checksums-tab Calculate
capture checksums
word checksums SHA-1 >/dev/null
word checksums Copy >/dev/null
echo 'PASS Properties displays calculated checksums'
click_word checksums Permissions
capture permissions
others=$(word permissions Others)
click_word permissions Read "${others#* }"
capture edited
read -r label_x label_y <<< "$(word edited Others)"
# The primary permission button sits next to the right edge, one row below Others.
drive click "$((frame_x - 10 + label_x + 366))" "$((frame_y - 10 + label_y + 34))"
for _ in {1..40}; do
    [[ "$(stat -c %a "$file")" == 640 ]] && break
    sleep .1
done
[[ "$(stat -c %a "$file")" == 640 ]]
echo 'PASS Properties applies mode 0640 to the scratch file'

capture after-mode
click_word after-mode General
capture general
click_word general First
capture dropdown
click_word dropdown Second
capture new-default
click_word new-default default
for _ in {1..40}; do
    rg -qx 'text/plain=second-fixture.desktop;' "$XDG_CONFIG_HOME/mimeapps.list" && break
    sleep .1
done
rg -qx 'text/plain=second-fixture.desktop;' "$XDG_CONFIG_HOME/mimeapps.list"
echo 'PASS Properties updates the private MIME default'

capture default-applied
# Escape closes Properties (OCR misses the light Close button on some runs).
drive keys escape
drive keys shift+f10 end enter
capture context-properties
word context-properties Permissions >/dev/null
echo 'PASS the item context menu opens Properties'
drive keys escape
dbus-send --session --type=method_call --dest=org.freedesktop.FileManager1 \
    /org/freedesktop/FileManager1 org.freedesktop.FileManager1.ShowItemProperties \
    array:string:"file://$file" string:""
capture dbus-properties
word dbus-properties Permissions >/dev/null
echo 'PASS private-bus ShowItemProperties opens the dialog'

drive keys escape
drive keys shift+f10 end up up
capture service-menu
drive keys enter
for _ in {1..40}; do
    [[ -f "$work/result/example.txt" ]] && break
    sleep .1
done
cmp "$file" "$work/result/example.txt"
echo 'PASS an executable KDE service menu runs on the selected file'

"$cargo_target/debug/xxplorer" --select "$nested"
for _ in {1..40}; do
    [[ "$(locations || :)" == "$folder"$'\t2\t'"$nested" ]] && break
    sleep .1
done
if [[ "$(locations)" != "$folder"$'\t2\t'"$nested" ]]; then
    echo "Unexpected folder selection: $(locations)" >&2
    exit 1
fi
drive keys alt+enter
capture folder-properties
click_word folder-properties Permissions
capture folder-permissions
click_word folder-permissions contents
others=$(word folder-permissions Others)
click_word folder-permissions Read "${others#* }"
capture recursive-changed
read -r label_x label_y <<< "$(word recursive-changed Others)"
# The folder-content checkbox adds a row above the primary permission button.
drive click "$((frame_x - 10 + label_x + 366))" "$((frame_y - 10 + label_y + 61))"
for _ in {1..40}; do
    [[ "$(stat -c %a "$nested/child.txt")" == 640 ]] && break
    sleep .1
done
[[ "$(stat -c %a "$nested")" == 751 && "$(stat -c %a "$nested/child.txt")" == 640 ]]
echo 'PASS Properties applies the chosen permission change to folder contents'

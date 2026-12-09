#!/usr/bin/env bash
# Send to ▸ (research.md "Send to"; plan §11) on a private headless labwc and private bus, with
# a private home (~/docs/report-PID.txt, ~/docs/photos/, ~/Desktop):
#   1. right-click the file → Send to ▸ Desktop (create link): ~/Desktop/report-PID.txt is a
#      symlink to it; again → "report-PID (2).txt"; Ctrl+Z removes the second link;
#   2. the file's Send to offers "Bluetooth device…" (bluedevil-sendfile installed), the
#      folder's doesn't (devices and Bluetooth take files only);
#   3. with SEND_TO_DRIVE_MOUNT (a mounted removable drive's folder) and SEND_TO_DRIVE_WORD (a
#      word of its label): Send to ▸ that drive copies the file to the drive's top folder.
#      The copy is removed afterwards. Skipped without them.
# Captures OUT_DIR/send-to-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc,
# qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/send-to.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    h="$W/home"
    keys() { "$W/keyboard" "$@"; sleep 0.4; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.4; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/send-to-failed.png" || :
        cp "$W"/app*.log "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    items() { locations | head -1 | cut -f2; }
    wait_for() { # COMMAND EXPECTED
        for _ in {1..80}; do [[ "$($1)" == "$2" ]] && return; sleep 0.1; done
        return 1
    }
    shot() {
        grim "$out/$1.png"
        # The negative too: OCR misses dark text on light buttons ("Show in Folder").
        magick "$out/$1.png" -negate "$W/$1-neg.png"
        for img in "$out/$1.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }'
        done > "$W/$1.words"
    }
    # OCR sometimes adds punctuation ("Here|"); an empty result fails `read` (bash's read of
    # an empty string would otherwise succeed and click nowhere).
    at() {
        local r
        r=$(grep -m1 -E "^$2[|.,:;!]*"$'\t' "$W/$1.words" | cut -f2,3 | tr '\t' ' ')
        [[ -n "$r" ]] && echo "$r"
    }
    # The match of REGEX furthest right in SHOT (submenus open to the right of the menu).
    right_of() { # SHOT REGEX MINX
        local r
        r=$(grep -E "^$2[|.,:;!…]*"$'\t' "$W/$1.words" | awk -F '\t' -v m="$3" '$2 > m' |
            sort -t$'\t' -k2,2n | tail -1 | cut -f2,3 | tr '\t' ' ')
        [[ -n "$r" ]] && echo "$r"
    }
    send_menu() { # NAME Y: right-click the row at Y, open Send to ▸, capture the submenu
        ptr move 400 "$2" click
        ptr move 400 "$2" right-click
        sleep 0.6
        shot "send-to-$1-menu"
        local pos x y
        pos=$(right_of "send-to-$1-menu" '[Ss]end(to)?' 300) || fail "$1: the menu has Send to"
        read -r x y <<< "$pos"
        ptr move "$x" "$y" click
        sleep 0.8
        shot "send-to-$1"
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h/docs" >"$W/app.log" 2>&1 &
    app=$!
    sleep 3
    wait_for items 2 || fail "photos/ and the report are listed ($(items))"
    file=$SEND_TO_FILE
    row_file=133 # folders first: photos/ at 101, the file at 133

    send_menu file1 $row_file
    pos=$(right_of send-to-file1 Desktop 300) || fail "Send to offers the Desktop"
    right_of send-to-file1 Bluetooth 300 >/dev/null || fail "a file can go to Bluetooth"
    read -r x y <<< "$pos"
    ptr move "$x" "$y" click
    for _ in {1..30}; do [[ -L "$h/Desktop/$file" ]] && break; sleep 0.1; done
    [[ "$(readlink "$h/Desktop/$file")" == "$h/docs/$file" ]] ||
        fail "Desktop (create link) links ~/Desktop/$file → the file ($(ls -l "$h/Desktop"))"
    pass "Send to ▸ Desktop (create link) makes a symlink on the Desktop"

    send_menu file2 $row_file
    pos=$(right_of send-to-file2 Desktop 300) || fail "Send to offers the Desktop again"
    read -r x y <<< "$pos"
    ptr move "$x" "$y" click
    second="${file%.txt} (2).txt"
    for _ in {1..30}; do [[ -L "$h/Desktop/$second" ]] && break; sleep 0.1; done
    [[ -L "$h/Desktop/$second" ]] || fail "a second link gets a new name ($(ls "$h/Desktop"))"
    keys ctrl-z
    for _ in {1..30}; do [[ ! -e "$h/Desktop/$second" && ! -L "$h/Desktop/$second" ]] && break; sleep 0.1; done
    [[ ! -L "$h/Desktop/$second" && -L "$h/Desktop/$file" ]] ||
        fail "Ctrl+Z removes the second link only ($(ls "$h/Desktop"))"
    pass "a second link is “report (2)”, and Ctrl+Z removes it"

    keys escape
    send_menu folder 101
    right_of send-to-folder Desktop 300 >/dev/null || fail "a folder can be linked on the Desktop"
    right_of send-to-folder Bluetooth 300 >/dev/null && fail "a folder isn't offered Bluetooth"
    keys escape escape
    pass "folders get no Bluetooth or device entries"

    if [[ -n "${SEND_TO_DRIVE_MOUNT:-}" ]]; then
        send_menu drive $row_file
        pos=$(right_of send-to-drive "$SEND_TO_DRIVE_WORD" 300) ||
            fail "Send to offers the drive (“$SEND_TO_DRIVE_WORD”)"
        read -r x y <<< "$pos"
        ptr move "$x" "$y" click
        for _ in {1..80}; do [[ -f "$SEND_TO_DRIVE_MOUNT/$file" ]] && break; sleep 0.1; done
        cmp -s "$h/docs/$file" "$SEND_TO_DRIVE_MOUNT/$file" ||
            fail "Send to ▸ the drive copies the file to its top folder"
        pass "Send to ▸ $SEND_TO_DRIVE_WORD copies the file to the drive"
    fi

    kill "$app"
    if grep -q panicked "$W/app.log"; then fail "the app panicked"; fi
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
export SEND_TO_FILE="report-$$.txt"
h="$W/home"
cleanup() {
    # Never leave the test file on a real drive.
    if [[ -n "${SEND_TO_DRIVE_MOUNT:-}" ]]; then
        rm -f -- "$SEND_TO_DRIVE_MOUNT/$SEND_TO_FILE"
    fi
    rm -rf "$W"
}
trap cleanup EXIT
mkdir -p "$h/docs/photos" "$h/Desktop" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
printf 'Send to e2e %s\n' "$$" > "$h/docs/$SEND_TO_FILE"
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
cat > "$W/config/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="dev.xxplorer.Xxplorer"><action name="Maximize"/></windowRule>
  </windowRules>
</labwc_config>
XML
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$W/xdg/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$h" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=shadcn-dark XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 180s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS Send to (captures in $out)"

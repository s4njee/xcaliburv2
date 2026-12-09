#!/usr/bin/env bash
# Format… (2026-12-03; plan §11) on a REAL removable drive, through the dialog, on a private
# headless labwc and private session bus (udisks2 is the system's). It ERASES the drive whose
# serial is given, and refuses to run without one:
#   XX_FORMAT_SERIAL=000000001532 scripts/e2e/format-drive.sh OUT_DIR
# The drive must hold one mounted volume (it is right-clicked in the sidebar's Devices).
#   1. its menu has Format…, which opens the dialog with that volume preselected,
#   2. Format stays disabled until the device name is typed,
#   3. the volume comes back as exFAT labelled "E2E STICK" (read with lsblk by serial) and the
#      app says so.
# Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6, lsblk, udevadm and
# target/debug/{xxplorer,spike-set-scale}.
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
serial=${XX_FORMAT_SERIAL:?set XX_FORMAT_SERIAL to the serial of a drive that may be erased}
disk=$(readlink -f /dev/disk/by-id/usb-*_"$serial"-0:0 2>/dev/null || :)
[[ -b "$disk" ]] || { echo "no USB drive with serial $serial" >&2; exit 1; }
part=$(lsblk -nrpo NAME,TYPE "$disk" | awk '$2 == "part" { print $1; exit }')
[[ -n "$part" ]] || { echo "$disk has no partition" >&2; exit 1; }
label=$(lsblk -no LABEL "$part")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    h="$W/home"
    keys() { "$W/keyboard" "$@"; sleep 0.6; }
    ptr() { "$W/pointer" 1280 1600 "$@"; sleep 0.5; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/format-failed.png" || :
        cp "$W"/app.log "$out/" 2>/dev/null
        exit 1
    }
    type_text() { # letters, digits and spaces
        local args=() c i
        for (( i = 0; i < ${#1}; i++ )); do
            c=${1:i:1}
            case "$c" in
                [a-z0-9]) args+=("$c") ;;
                [A-Z]) args+=("shift-${c,,}") ;;
                " ") args+=(space) ;;
            esac
        done
        keys "${args[@]}"
    }
    shot() { # OCR at 2x; words with their centres in screen pixels.
        grim "$out/$1.png"
        magick "$out/$1.png" -resize 200% "$W/$1-2x.png"
        magick "$W/$1-2x.png" -negate "$W/$1-neg.png"
        for img in "$W/$1-2x.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int(($7 + $9 / 2) / 2) "\t" int(($8 + $10 / 2) / 2) }'
        done > "$W/$1.words"
    }
    at() {
        local r
        r=$(awk -F '\t' -v w="^$2" '$1 ~ w { print $2, $3; exit }' "$W/$1.words")
        [[ -n "$r" ]] && echo "$r"
    }
    find_word() {
        for _ in 1 2 3 4 5 6 7 8; do
            shot "$1"
            at "$1" "$2" && return
            sleep 0.7
        done
        return 1
    }
    # Tall: the Devices list (every ZFS dataset) pushes the stick below 800 px.
    "$cargo_target/debug/spike-set-scale" 1 1280 1600 >/dev/null
    "$cargo_target/debug/xxplorer" "$h" >"$W/app.log" 2>&1 &
    app=$!
    sleep 3
    # The label's longest word, matched whole (a dataset called "xxx" mustn't match "XX").
    word=$(tr ' ' '\n' <<< "$label" | awk '{ print length, $0 }' | sort -rn | head -1 | cut -d' ' -f2-)
    # OCR often runs the words together ("CLI CHECK" reads "CLICHECK").
    pos=$(find_word format-sidebar "(${label// /}|$word)\$") ||
        fail "the stick ($label) shows in the sidebar"
    ptr move $pos right-click
    pos=$(find_word format-menu 'Format') || fail "its menu has Format…"
    ptr move $pos click
    find_word format-dialog 'confirm' >/dev/null || fail "the Format dialog opens"
    at format-dialog "$(basename "$part")" >/dev/null || fail "the volume ($part) is preselected"
    pass "the drive's menu opens Format with its volume preselected"

    # The Name field: its input sits under its label.
    read -r x y < <(at format-dialog 'Name') || fail "the Name field"
    ptr move "$x" $((y + 26)) click
    type_text "E2E STICK"
    read -r x y < <(at format-dialog 'Type') || fail "the confirm field"
    ptr move "$x" $((y + 26)) click
    type_text "$(basename "$part")x"
    shot format-wrong
    # Wrong word: Format does nothing. OCR doesn't read the buttons reliably; the dialog is
    # 520 px wide, so Format sits a fixed distance from the "Type … to confirm" label.
    read -r tx ty < <(at format-dialog 'Type')
    fx=$((tx + 465)) fy=$((ty + 80))
    ptr move "$fx" "$fy" click
    sleep 2
    [[ "$(lsblk -no LABEL "$part")" == "$label" ]] || fail "a wrong confirmation erases nothing"
    read -r x y < <(at format-dialog 'Type')
    ptr move "$x" $((y + 26)) click
    keys end backspace
    shot format-ready
    ptr move "$fx" "$fy" click
    pass "Format waits for the device name"

    for _ in $(seq 1 60); do
        [[ "$(lsblk -no LABEL "$part" 2>/dev/null)" == "E2E STICK" ]] && break
        sleep 1
    done
    [[ "$(lsblk -no FSTYPE "$part")" == exfat && "$(lsblk -no LABEL "$part")" == "E2E STICK" ]] ||
        fail "the volume is exFAT “E2E STICK” ($(lsblk -no FSTYPE,LABEL "$part"))"
    find_word format-done 'Formatted' >/dev/null || fail "the app says it was formatted"
    pass "the volume is formatted and the app says so"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config/xxplorer} "$h"
chmod 700 "$W/runtime"
cat > "$W/config/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="dev.xxplorer.Xxplorer"><action name="Maximize"/></windowRule>
  </windowRules>
</labwc_config>
XML
reg="${CARGO_HOME:-$HOME/.cargo}/registry/src"
xml=$(find "$reg" -name virtual-keyboard-unstable-v1.xml -print -quit)
wayland-scanner client-header "$xml" "$W/keyboard.h"
wayland-scanner private-code "$xml" "$W/keyboard.c"
cc -I "$W" "$root/spikes/dnd/virtual-keyboard.c" "$W/keyboard.c" -lwayland-client -lxkbcommon -o "$W/keyboard"
xml=$(find "$reg" -name wlr-virtual-pointer-unstable-v1.xml -print -quit)
wayland-scanner client-header "$xml" "$W/pointer.h"
wayland-scanner private-code "$xml" "$W/pointer.c"
cc -I "$W" "$root/spikes/dnd/virtual-pointer.c" "$W/pointer.c" -lwayland-client -o "$W/pointer"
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
echo "PASS format a drive (captures in $out)"

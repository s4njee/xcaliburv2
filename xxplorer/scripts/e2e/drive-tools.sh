#!/usr/bin/env bash
# Drive tools (research.md "Drive tools"; plan §11) on a private headless labwc and private bus,
# against this machine's real volumes, read-only (Scrub now and Trim now are never pressed):
#   1. --select /mnt/raid6, Alt+Enter, the Drive tab: the pool's drives, its health summary,
#      the last scrub and Scrub now (no TRIM section on spinning disks),
#   2. the same for / (a ZFS pool on one NVMe): one drive's details and the TRIM section,
#   3. a plain folder (~) has no Drive tab.
# Needs a ZFS pool mounted at DRIVE_TOOLS_POOL_MOUNT (default /mnt/raid6) and root on ZFS or
# another local filesystem on an SSD. Captures OUT_DIR/drive-*.png. Needs labwc, grim, magick,
# tesseract, wayland-scanner, cc, qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/drive-tools.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    h="$W/home"
    keys() { "$W/keyboard" "$@"; sleep 0.6; }
    ptr() { "$W/pointer" 1280 1000 "$@"; sleep 0.5; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/drive-failed.png" || :
        cp "$W"/app.log "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null | head -1 || :
    }
    wait_line() {
        for _ in {1..150}; do
            locations | grep -qE "$1" && return
            sleep 0.1
        done
        return 1
    }
    shot() { # OCR at 2x; coordinates are halved back to the screen's.
        grim "$out/$1.png"
        magick "$out/$1.png" -resize 200% "$W/$1-2x.png"
        magick "$W/$1-2x.png" -negate "$W/$1-neg.png"
        for img in "$W/$1-2x.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int(($7 + $9 / 2) / 2) "\t" int(($8 + $10 / 2) / 2) }'
        done > "$W/$1.words"
    }
    at() { # SHOT REGEX: "x y" of the first match
        local r
        r=$(awk -F '\t' -v w="^$2" '$1 ~ w { print $2, $3; exit }' "$W/$1.words")
        [[ -n "$r" ]] && echo "$r"
    }
    find_word() { # SHOT REGEX: capture until OCR finds it (5 tries)
        for _ in 1 2 3 4 5; do
            shot "$1"
            at "$1" "$2" && return
            sleep 0.5
        done
        return 1
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 1000 >/dev/null
    pool=${DRIVE_TOOLS_POOL_MOUNT:-/mnt/raid6}
    dialog_kind() { # SHOT: "x y" of the dialog's "Kind" row (not the list's Kind column)
        awk -F '\t' '$1 == "Kind" && $3 > 200 { print $2, $3; exit }' "$W/$1.words"
    }
    drive_tab() { # NAME PATH: open Properties on PATH and its Drive tab
        "$cargo_target/debug/xxplorer" --select "$2" >"$W/app-$1.log" 2>&1 &
        app=$!
        sleep 2.5
        keys alt-enter
        local pos
        # OCR misses the tab labels on a full-screen capture; the Drive tab sits at a fixed
        # offset from the General tab's first row, "Kind".
        for _ in 1 2 3 4 5; do
            shot "$1-general"
            pos=$(dialog_kind "$1-general")
            [[ -n "$pos" ]] && break
            sleep 0.5
        done
        [[ -n "$pos" ]] || fail "$1: Properties opens"
        set -- $pos
        ptr move $(($1 + 367)) $(($2 - 40)) click
        sleep 1.5
    }
    close() {
        kill "$app"
        wait "$app" 2>/dev/null || :
        if grep -q panicked "$W"/app-*.log; then fail "the app panicked"; fi
    }

    drive_tab pool "$pool"
    find_word drive-pool 'Scrub' >/dev/null || fail "the pool shows its scrub"
    at drive-pool 'drives' >/dev/null || fail "the pool's drive count"
    at drive-pool 'Health' >/dev/null || fail "the Health section"
    at drive-pool 'Integrity' >/dev/null || fail "the Integrity section"
    at drive-pool 'now$' >/dev/null || fail "Scrub now"
    at drive-pool 'TRIM' >/dev/null && fail "no TRIM on spinning disks"
    pass "$pool: drives, health, last scrub and Scrub now; no TRIM on spinning disks"
    close

    drive_tab root /
    find_word drive-root 'TRIM' >/dev/null || fail "/ shows TRIM (SSD)"
    at drive-root 'Optimize' >/dev/null || fail "the Optimize section"
    at drive-root 'Powered' >/dev/null || fail "one drive's power-on time"
    at drive-root 'Wear' >/dev/null || fail "the NVMe wear"
    pass "/: one drive's details, scrub and TRIM"
    close

    mkdir -p "$h/plain"
    "$cargo_target/debug/xxplorer" --select "$h/plain" >"$W/app-plain.log" 2>&1 &
    app=$!
    sleep 2.5
    keys alt-enter
    sleep 1.5
    shot plain
    pos=$(dialog_kind plain)
    [[ -n "$pos" ]] || fail "plain folder: Properties opens"
    set -- $pos
    magick "$out/plain.png" -crop 460x50+$(($1 - 20))+$(($2 - 65)) -resize 300% "$W/tabs.png"
    tesseract "$W/tabs.png" stdout --psm 11 2>/dev/null > "$W/tabs.txt"
    grep -q Permissions "$W/tabs.txt" || fail "plain folder: the tab strip reads (OCR: $(tr '\n' ' ' < "$W/tabs.txt"))"
    grep -q Drive "$W/tabs.txt" && fail "a plain folder has no Drive tab"
    pass "a plain folder has no Drive tab"
    close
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
timeout 120s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS drive tools (captures in $out)"

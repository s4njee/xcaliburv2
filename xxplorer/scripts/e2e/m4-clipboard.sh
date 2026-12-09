#!/usr/bin/env bash
# Run the real Dolphin and xxplorer on a private, headless Wayland seat.
#   cargo build -p xxplorer
#   scripts/e2e/m4-clipboard.sh > /tmp/m4-clipboard.log 2>&1
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")

if [[ "${1:-}" == --nested ]]; then
    cd "${XXPLORER_M4_FIXTURE:?}"
    app= other=
    cleanup() {
        local status=$?
        printf '%s\n' "$status" > result
        for pid in "$app" "$other"; do
            [[ -n "$pid" ]] || continue
            kill "$pid" 2>/dev/null || :
            wait "$pid" 2>/dev/null || :
        done
    }
    trap cleanup EXIT
    "$cargo_target/debug/xxplorer" --select "$PWD/source/travel.txt" > xxplorer.log 2>&1 &
    app=$!
    out=
    for _ in {1..80}; do
        out=$(qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations 2>/dev/null || :)
        [[ "$out" == *"$PWD/source/travel.txt" ]] && break
        sleep 0.1
    done
    [[ "$out" == *"$PWD/source/travel.txt" ]]
    sleep 0.5
    ./input ctrl-x
    dolphin --new-window "$PWD/target" > dolphin.log 2>&1 &
    other=$!
    sleep 2
    ./input ctrl-v
    for _ in {1..80}; do
        [[ -f target/travel.txt && ! -e source/travel.txt ]] && break
        sleep 0.1
    done
    [[ ! -e source/travel.txt ]]
    cmp expected target/travel.txt
    echo 'PASS xxplorer cut to Dolphin paste'
    ./input ctrl-a ctrl-x
    ./input alt-tab ctrl-v
    for _ in {1..80}; do
        [[ -f source/travel.txt && ! -e target/travel.txt ]] && break
        sleep 0.1
    done
    [[ ! -e target/travel.txt ]]
    cmp expected source/travel.txt
    echo 'PASS Dolphin cut to xxplorer paste'
    exit
fi

fixture=$(mktemp -d)
echo "Wayland fixture and logs: $fixture"
for command in labwc dolphin wayland-scanner cc qdbus6; do
    command -v "$command" >/dev/null
done
cargo_dir="${CARGO_HOME:-$HOME/.cargo}"
mapfile -t protocols < <(rg --files "$cargo_dir/registry/src" -g virtual-keyboard-unstable-v1.xml)
[[ "${#protocols[@]}" -gt 0 ]]
wayland-scanner client-header "${protocols[0]}" "$fixture/keyboard.h"
wayland-scanner private-code "${protocols[0]}" "$fixture/keyboard.c"
cc -I "$fixture" "$root/spikes/dnd/virtual-keyboard.c" "$fixture/keyboard.c" \
    -lwayland-client -lxkbcommon -o "$fixture/input"
mkdir -p "$fixture"/{config,runtime,xdg-cache,xdg-config,xdg-data,xdg-state,source,target}
chmod 700 "$fixture/runtime"
printf 'operations clipboard test\n' > "$fixture/expected"
cp "$fixture/expected" "$fixture/source/travel.txt"
export XXPLORER_M4_FIXTURE="$fixture"
export XDG_RUNTIME_DIR="$fixture/runtime" XDG_CONFIG_HOME="$fixture/xdg-config" \
    XDG_DATA_HOME="$fixture/xdg-data" XDG_STATE_HOME="$fixture/xdg-state" XDG_CACHE_HOME="$fixture/xdg-cache"
export QT_QPA_PLATFORM=wayland WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 \
    WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested' "$root/scripts/e2e/m4-clipboard.sh"
timeout 40s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$fixture/config" -S "$startup"
[[ "$(cat "$fixture/result" 2>/dev/null)" == 0 ]]

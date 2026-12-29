#!/usr/bin/env bash
# Capture the implemented xxv screens in every concrete theme on an isolated Linux desktop.
set -euo pipefail

app=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
suite=$(cd "$app/../.." && pwd)
self="$app/scripts/e2e/themes.sh"
themes=(dark light blackbird blackbird-light macos-dark macos-light high-contrast)

if [[ ${1:-} == --capture ]]; then
    work=$2 bin=$3 out=$4 backend=${5:-labwc}
    active_links=$(ip -o link show up | cut -d: -f2 | sed '/^ lo$/d')
    if [[ -n $active_links || -n ${WAYLAND_DISPLAY:-} || -n ${DISPLAY:-} || ${XDG_RUNTIME_DIR:-} != "$work/runtime" ]]; then
        echo "Capture needs a loopback-only network and a private display." >&2
        exit 2
    fi
    compositor='' display_server='' wm='' server='' client=''
    # shellcheck disable=SC2329  # Called by the EXIT trap.
    cleanup() {
        for pid in "$client" "$server" "$wm" "$compositor" "$display_server"; do
            if [[ -n $pid ]]; then
                kill "$pid" 2>/dev/null || :
                wait "$pid" 2>/dev/null || :
            fi
        done
    }
    trap cleanup EXIT
    export PATH="$bin:$PATH"
    ip link set lo up
    case $backend in
        x11)
            # Let Xvfb allocate a free display and disable TCP.
            Xvfb -displayfd 3 -screen 0 1280x800x24 -nolisten tcp \
                3>"$work/display" >"$work/display.log" 2>&1 &
            display_server=$!
            for ((attempt=0; attempt<100; attempt++)); do
                if [[ -s $work/display ]]; then break; fi
                kill -0 "$display_server" || { cat "$work/display.log" >&2; exit 1; }
                sleep 0.1
            done
            if [[ ! -s $work/display ]]; then cat "$work/display.log" >&2; exit 1; fi
            display=$(cat "$work/display")
            export DISPLAY=":$display"
            # GPUI uses an ARGB visual on X11. Use a compositor so capture includes those pixels.
            openbox --sm-disable >"$work/openbox.log" 2>&1 &
            wm=$!
            xcompmgr >"$work/xcompmgr.log" 2>&1 &
            compositor=$!
            snapshot() { import -window root -strip "PNG:$1"; }
            # Probe the menu area below the toolbar. The toolbar and title bar can change
            # when the viewer gets focus or updates its connection stats.
            menu_probe() { import -window root -crop 180x300+980+180 -strip "PNG:$1"; }
            session_menu() {
                local window
                window=$(xdotool search --onlyvisible --name '^xv' | tail -n1)
                xdotool windowfocus --sync "$window"
                xdotool keydown Control_L keydown Alt_L keydown Shift_L sleep 0.2 \
                    key o sleep 0.2 keyup Shift_L keyup Alt_L keyup Control_L
            }
            ;;
        labwc)
            export XDG_CONFIG_DIRS="$work/labwc"
            labwc -C "$work/labwc" >"$work/display.log" 2>&1 &
            compositor=$!
            for ((attempt=0; attempt<100; attempt++)); do
                for socket in "$XDG_RUNTIME_DIR"/wayland-*; do
                    if [[ -S $socket ]]; then export WAYLAND_DISPLAY=${socket##*/}; break 2; fi
                done
                kill -0 "$compositor" || { cat "$work/display.log" >&2; exit 1; }
                sleep 0.1
            done
            : "${WAYLAND_DISPLAY:?labwc did not create a Wayland socket}"
            snapshot() { grim "$1"; }
            menu_probe() { snapshot "$1"; }
            session_menu() { "$work/keyboard" ctrl-alt-shift-o; }
            ;;
        *) echo "Unsupported capture backend: $backend" >&2; exit 2 ;;
    esac

    export XV_CONFIG_DIR="$work/xv"
    "$bin/xv" server --fake-capture --no-advertise --no-audio --no-clipboard --name xxv-fixture \
        </dev/null >"$work/xv.log" 2>&1 &
    server=$!
    for ((attempt=0; attempt<100; attempt++)); do
        if "$bin/xv" server status --json >"$work/status.json" 2>/dev/null &&
            python3 -c 'import json, sys; assert json.load(sys.stdin)["name"] == "xxv-fixture"' \
                <"$work/status.json" 2>/dev/null; then
            break
        fi
        kill -0 "$server" || { cat "$work/xv.log" >&2; exit 1; }
        sleep 0.1
    done
    if ((attempt == 100)); then cat "$work/xv.log" >&2; exit 1; fi

    snapshot "$work/desktop.png"
    wait_for_window() {
        for ((attempt=0; attempt<60; attempt++)); do
            kill -0 "$client" 2>/dev/null || return 1
            snapshot "$work/capture.png"
            if ! cmp -s "$work/desktop.png" "$work/capture.png"; then return; fi
            sleep 0.1
        done
        return 1
    }
    close_window() {
        kill "$client"
        wait "$client" 2>/dev/null || :
        client=
        for ((attempt=0; attempt<60; attempt++)); do
            snapshot "$work/capture.png"
            if cmp -s "$work/desktop.png" "$work/capture.png"; then return; fi
            sleep 0.1
        done
        echo "Window did not close" >&2
        return 1
    }
    for theme in "${themes[@]}"; do
        "$bin/xxv" appearance --theme "$theme"
        for screen in frame appearance sessions; do
            args=()
            if [[ $screen != frame ]]; then args+=(--settings --settings-page "$screen"); fi
            "$bin/xxv" "${args[@]}" >"$work/xxv.log" 2>&1 &
            client=$!
            if ! wait_for_window; then
                echo "xxv did not draw $screen in $theme" >&2
                cat "$work/xxv.log" >&2
                exit 1
            fi
            if [[ $screen == sessions ]]; then
                # Wait for the Settings watcher to read the fixture's config through xv.
                sleep 2
            else
                sleep 0.3
            fi
            snapshot "$out/$screen-$theme.png"
            close_window
        done

        # The synthetic invitation is passed directly over stdin.
        "$bin/xv" server invite --for 30s --view-only |
            sed -nE 's/^PIN ([0-9]{4}),.*/\1/p' |
            XCAL_XV_VIEWER_THEME="$theme" "$bin/xv" --config-dir "$work/viewer" \
                127.0.0.1 --invited --view-only --codec h264 --software-decode --no-audio --no-clipboard \
                >"$work/viewer.log" 2>&1 &
        client=$!
        if ! wait_for_window; then
            echo "xv did not open a session window in $theme" >&2
            cat "$work/viewer.log" >&2
            exit 1
        fi
        sleep 2
        menu_probe "$work/session.png"
        session_menu
        for ((attempt=0; attempt<30; attempt++)); do
            menu_probe "$work/menu.png"
            if ! cmp -s "$work/session.png" "$work/menu.png"; then break; fi
            sleep 0.1
        done
        if cmp -s "$work/session.png" "$work/menu.png"; then
            echo "xv did not open the session menu in $theme" >&2
            exit 1
        fi
        snapshot "$out/session-menu-$theme.png"
        close_window
        # The server rate-limits repeated pairing from one address.
        sleep 5.2
        echo "Captured frame, Appearance, Sessions and session menu in $theme"
    done
    exit
fi

backend=labwc
if [[ ${1:-} == --x11 ]]; then backend=x11; shift; fi
if [[ $(uname -s) != Linux || $# != 1 ]]; then
    echo "Usage on Linux: $0 [--x11] OUT_DIR" >&2
    exit 2
fi
deps=(labwc grim wayland-scanner cc)
if [[ $backend == x11 ]]; then deps=(Xvfb openbox xcompmgr xdotool import); fi
for dependency in cargo python3 dbus-run-session ip unshare timeout "${deps[@]}"; do
    if ! command -v "$dependency" >/dev/null; then
        echo "Missing command: $dependency" >&2
        exit 2
    fi
done
if ! unshare --user --map-root-user --net true; then
    echo "Capturing requires an unprivileged user and network namespace." >&2
    exit 2
fi
# xv and GPUI need separate build graphs on Linux (MONO-12). The fixture uses xv's fake
# backend, which works with the viewer-only build.
cargo build --manifest-path "$suite/Cargo.toml" -p xxv
cargo build --manifest-path "$suite/Cargo.toml" -p xv --no-default-features
bin=$(cargo metadata --manifest-path "$suite/Cargo.toml" --no-deps --format-version=1 |
    python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"] + "/debug")')
out=$(mkdir -p -- "$1" && cd -- "$1" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work"/{home,cache,config,data,labwc,runtime,state}
chmod 700 "$work/runtime"
if [[ $backend == labwc ]]; then
    protocol="$app/scripts/e2e/virtual-keyboard-unstable-v1.xml"
    wayland-scanner client-header "$protocol" "$work/keyboard.h"
    wayland-scanner private-code "$protocol" "$work/keyboard.c"
    cc -I "$work" "$suite/xxplorer/spikes/dnd/virtual-keyboard.c" "$work/keyboard.c" \
        -lwayland-client -lxkbcommon -o "$work/keyboard"
    cat >"$work/labwc/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="dev.xxv.Xxv"><action name="Maximize"/></windowRule>
  </windowRules>
</labwc_config>
XML
fi
env -i PATH="$PATH" HOME="$work/home" XDG_RUNTIME_DIR="$work/runtime" \
    XDG_CACHE_HOME="$work/cache" XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data" \
    XDG_STATE_HOME="$work/state" XDG_CURRENT_DESKTOP="$backend" WLR_BACKENDS=headless \
    WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman LIBGL_ALWAYS_SOFTWARE=1 \
    timeout 180s unshare --user --map-root-user --net dbus-run-session \
        --config-file="$suite/xxplorer/scripts/e2e/session.conf" -- "$self" --capture "$work" "$bin" "$out" "$backend"

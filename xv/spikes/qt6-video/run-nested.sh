#!/usr/bin/env bash
# Runs the spike in a private, headless KWin, so nothing opens on the real desktop.
# Usage: run-nested.sh CLIP SECONDS SCREENSHOT [WIDTHxHEIGHT]
# Prints the spike's JSON line. Needs a build in $BUILD (default ~/.cache/xv-qt6-spike/build).
# With INJECT=SECONDS, ei-inject moves a virtual mouse and presses Alt+Tab and Super in that KWin
# after SECONDS; set XV_SPIKE_GRAB earlier so the window has grabbed them.
set -euo pipefail
clip=$1 seconds=$2 shot=$3 size=${4:-1920x1080}
build=${BUILD:-$HOME/.cache/xv-qt6-spike/build}
socket=xv-qt6-spike-$$
export XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}

dbus-run-session -- bash -c '
    kwin_wayland --virtual --socket "$0" --width "${3%x*}" --height "${3#*x}" >"$4.kwin.log" 2>&1 &
    kwin=$!
    for _ in $(seq 50); do [ -S "$XDG_RUNTIME_DIR/$0" ] && break; sleep 0.1; done
    if [ -n "${INJECT:-}" ]; then "$5/ei-inject" "$INJECT" 2>"$4.inject.log" & fi
    sleep 0.3
    WAYLAND_DISPLAY="$0" QT_QPA_PLATFORM=wayland XV_SPIKE_SECONDS="$1" XV_SPIKE_SCREENSHOT="$4" \
        "$5/xv-qt6-spike" "$2" 2>"$4.log"
    kill $kwin 2>/dev/null; wait $kwin 2>/dev/null || true
' "$socket" "$seconds" "$clip" "$size" "$shot" "$build"

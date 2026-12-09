#!/usr/bin/env bash
# Polish backlog B5 on a private headless labwc and a private bus with a fake plasmashell
# (crates/xx-sys/examples/fake_plasma.rs, which refuses to run on the real session bus):
#   - a copy that runs past 1 s registers with org.kde.JobViewServerV2 and sends progress,
#   - the tray's suspend, resume and cancel reach the job (suspend shows "Paused" in the panel,
#     OUT_DIR/b5-paused.png), and the tray entry ends as cancelled,
#   - a short copy never reaches the tray and, with the window focused, raises no notification,
#   - with no tray running, a copy that finishes while the window is minimized raises a desktop
#     notification.
# The fixture lives under target/ (on disk) so the per-file syncs make the copy take seconds.
# Needs labwc, grim, wayland-scanner, cc, dbus-daemon, and target/debug/{xxplorer,
# spike-set-scale,examples/fake_plasma}.
#   scripts/e2e/polish-b5-jobs.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
files=${B5_FILES:-6000}
if [[ "${1:-}" == --nested ]]; then
    out=$2
    keys() { "$W/keyboard" "$@"; sleep 0.4; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        sed 's/^/  plasma: /' "$W/plasma.log" >> "$W/report" 2>/dev/null || :
        exit 1
    }
    count() { local n; n=$(grep -c "^$1" "$W/plasma.log" 2>/dev/null) || :; echo "${n:-0}"; }
    # wait_for PREFIX COUNT SECONDS
    wait_for() {
        for _ in $(seq $(($3 * 20))); do
            (($(count "$1") >= $2)) && return
            sleep 0.05
        done
        return 1
    }
    plasma() {
        "$cargo_target/debug/examples/fake_plasma" --log "$W/plasma.log" "$@" >"$W/fake.log" 2>&1 &
        fake=$!
        for _ in {1..40}; do grep -q ready "$W/fake.log" 2>/dev/null && return; sleep 0.05; done
        fail "the fake plasmashell did not start: $(cat "$W/fake.log")"
    }
    plasma --script 300:suspendRequested,900:resumeRequested,950:suspendRequested,1600:cancelRequested
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$D/files" >"$W/app.log" 2>&1 &
    sleep 3

    # 1. A long copy reaches the tray, and the tray steers it.
    keys m a n
    keys ctrl-c
    keys d e s enter
    started=$(date +%s%N)
    keys ctrl-v
    wait_for requestView 1 10 || fail "a long copy never registered with the job view server"
    shown=$((($(date +%s%N) - started) / 1000000))
    grep -q "^requestView .* dev.xxplorer.Xxplorer 3$" "$W/plasma.log" ||
        fail "requestView names the desktop entry and offers cancel and suspend"
    ((shown >= 900)) || fail "the job reached the tray after ${shown} ms, before the 1 s delay"
    pass "B5 a long copy shows in the tray after ${shown} ms (desktop entry, cancel + suspend)"
    sleep 0.6
    grim "$out/b5-paused.png"
    wait_for terminate 1 10 || fail "the tray entry was never finished"
    grep -q '^update .*title="Copying"' "$W/plasma.log" || fail "updates carry the title"
    grep -q '^update .*destUrl="file://' "$W/plasma.log" || fail "updates carry the destination"
    pass "B5 progress updates carry the title and destination"
    paused=$(grep -n '^update .*infoMessage="Paused".*suspended=true' "$W/plasma.log" | head -1 | cut -d: -f1)
    [[ -n "$paused" ]] || fail "the tray's suspend paused the job"
    resumed=$(tail -n +"$paused" "$W/plasma.log" | grep -c '^update .*suspended=false' || :)
    ((resumed >= 1)) || fail "the tray's resume continued the job"
    pass "B5 the tray's suspend and resume pause and continue the job"
    grep -q '^terminate .* 1 $' "$W/plasma.log" || fail "the tray's cancel stops the job (code 1)"
    pass "B5 the tray's cancel stops the job and ends its entry as cancelled"
    (($(count notify) == 0)) || fail "the tray showed the job, so no notification"

    # 2. A short copy stays out of the tray; the window is focused, so no notification either.
    keys backspace
    keys s m a
    keys ctrl-c
    keys d e s enter
    keys ctrl-v
    sleep 2
    [[ -e "$D/files/dest/small.txt" ]] || fail "the short copy finished"
    (($(count requestView) == 1)) || fail "a short copy must not reach the tray"
    (($(count notify) == 0)) || fail "a focused window gets no notification"
    pass "B5 a short copy skips the tray and, focused, raises no notification"

    # 3. No tray: a copy finishing while the window is minimized raises a notification.
    kill "$fake"
    wait "$fake" 2>/dev/null || :
    plasma --no-jobs
    keys backspace
    keys m a n
    keys ctrl-c
    keys d e s t 2 enter
    keys ctrl-v
    "$W/titles" minimize dev.xxplorer.Xxplorer
    wait_for notify 1 30 || fail "no notification for a copy that finished while minimized"
    grep -q "^notify Copied 1 item | $D/files/dest2 | dev.xxplorer.Xxplorer | xxplorer | dev.xxplorer.Xxplorer$" \
        "$W/plasma.log" || fail "the notification names the result and the destination"
    [[ $(find "$D/files/dest2/many" -type f | wc -l) == "$files" ]] || fail "the copy is complete"
    pass "B5 without a tray, a copy finishing while minimized raises a notification"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
mkdir -p "$cargo_target"
D=$(mktemp -d "$cargo_target/e2e-b5.XXXXXX")
trap 'rm -rf "$W" "$D"' EXIT
mkdir -p "$D/files/many" "$D/files/dest" "$D/files/dest2" "$W/config" "$W/runtime" \
    "$W/xdg/"{cache,data,config}
chmod 700 "$W/runtime"
echo small > "$D/files/small.txt"
head -c 4096 /dev/urandom > "$D/seed"
for i in $(seq "$files"); do cp "$D/seed" "$D/files/many/f$i"; done
reg="${CARGO_HOME:-$HOME/.cargo}/registry/src"
build() { # NAME SOURCE PROTOCOL HEADER LIBS...
    local name=$1 source=$2 xml header=$4
    xml=$(find "$reg" -name "$3" -print -quit)
    wayland-scanner client-header "$xml" "$W/$header.h"
    wayland-scanner private-code "$xml" "$W/$header.c"
    cc -I "$W" "$root/spikes/dnd/$source" "$W/$header.c" "${@:5}" -o "$W/$name"
}
build keyboard virtual-keyboard.c virtual-keyboard-unstable-v1.xml keyboard -lwayland-client -lxkbcommon
build titles toplevel-titles.c wlr-foreign-toplevel-management-unstable-v1.xml toplevel -lwayland-client
cat > "$W/config/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="dev.xxplorer.Xxplorer"><action name="Maximize"/></windowRule>
  </windowRules>
</labwc_config>
XML
# Job journals go next to the fixture, on disk, like the owner's ~/.local/state.
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$D/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" W D files \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=shadcn-dark XXPLORER_MULTI_INSTANCE=1
# The design's own sizes (the default is 90 %, B13), which the coordinates below assume.
export XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1
printf -v startup '%q --nested %q' "$0" "$out"
timeout 120s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS B5 (paused capture: $out/b5-paused.png)"

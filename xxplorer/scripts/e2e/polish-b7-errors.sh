#!/usr/bin/env bash
# Polish backlog B7 (error and offline states) on a private headless labwc and private bus:
#   - the open folder is deleted: the window shows its parent with an info bar, which can be
#     dismissed (OUT_DIR/b7-moved.png),
#   - a folder without read permission: a warning bar that says why, whose "Why?" opens the
#     permissions doctor, and the doctor's "Go up" returns to the parent (OUT_DIR/b7-denied.png,
#     b7-doctor.png),
#   - Forward to a folder deleted meanwhile: an error bar whose "Go up" opens the nearest
#     existing folder (OUT_DIR/b7-missing.png).
#   - an SFTP share whose sshd goes away: F5 shows an error bar; once the server is back,
#     Reconnect lists the share again (OUT_DIR/b7-disconnected.png).
# Unmounted drives can't be staged without real drives; their wording and action are
# unit-tested in xx-core (problem.rs).
# Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6, sshd, ssh-keygen and target/debug/{xxplorer,
# spike-set-scale}.
#   scripts/e2e/polish-b7-errors.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    H="$W/home"
    keys() { "$W/keyboard" "$@"; sleep 0.5; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.6; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/b7-failed.png" || :
        cp "$W/app.log" "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    location() { locations | head -1 | cut -f1; }
    expect() {
        for _ in {1..50}; do [[ "$(location)" == "$1" ]] && return; sleep 0.1; done
        fail "$2 (location is '$(location)', expected '$1')"
    }
    # Pixels that differ between two captures in the strip where the bar sits.
    changed() {
        magick compare -metric AE -fuzz 10% "$1" "$2" -crop 1000x52+240+52 null: 2>&1 |
            cut -d' ' -f1 || :
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$H/doomed" >"$W/app.log" 2>&1 &
    sleep 3
    expect "$H/doomed" "the app opened the fixture"

    # 1. The open folder is deleted.
    rm -rf "$H/doomed"
    expect "$H" "a deleted folder shows its parent"
    sleep 0.5
    grim "$out/b7-moved.png"
    pass "B7 deleting the open folder shows its parent with a note"
    # Dismiss is at the bar's right end; an action button sits under the message.
    ptr move 1218 80 click
    grim "$out/b7-dismissed.png"
    diff=$(changed "$out/b7-moved.png" "$out/b7-dismissed.png")
    awk -v d="$diff" 'BEGIN { exit !(d > 500) }' || fail "Dismiss removes the bar ($diff px changed)"
    pass "B7 the note can be dismissed"

    # 2. A folder that can't be read.
    keys l o c enter
    expect "$H/locked" "opening the unreadable folder"
    sleep 0.5
    grim "$out/b7-denied.png"
    # The bar's button is Why? (the permissions doctor); its dialog has Go up.
    ptr move 305 118 click
    sleep 1
    grim "$out/b7-doctor.png"
    pos=$(magick "$out/b7-doctor.png" -resize 200% png:- | tesseract stdin stdout --psm 11 tsv 2>/dev/null |
        awk -F '\t' 'NR > 1 && $12 == "Go" { print int(($7 + $9 / 2) / 2) + 14, int(($8 + $10 / 2) / 2); exit }')
    [[ -n "$pos" ]] || fail "the doctor's dialog offers Go up"
    ptr move $pos click
    expect "$H" "Go up from the unreadable folder"
    pass "B7 permission denied: Why? opens the doctor, whose Go up returns to the parent"

    # 3. History leads to a folder deleted meanwhile (typed paths are checked in the location
    #    bar itself, which keeps editing instead).
    keys s t a enter
    expect "$H/stale" "opening the folder that will go"
    keys backspace
    expect "$H" "back to the parent"
    rm -rf "$H/stale"
    keys alt-right
    expect "$H/stale" "Forward to the deleted folder"
    sleep 0.5
    grim "$out/b7-missing.png"
    ptr move 305 118 click
    expect "$H" "Go up from a missing folder opens the nearest existing one"
    pass "B7 a missing folder from history shows a bar whose Go up opens the nearest existing one"

    # 4. A network share whose connection drops: xxplorer's own SFTP mount of a private sshd
    #    that serves only the fixture's share folder.
    sshd_up() {
        : > "$W/ssh/log"
        "$(command -v sshd)" -D -e -f "$W/ssh/sshd.conf" >>"$W/ssh/log" 2>&1 &
        echo $! > "$W/ssh/pid"
        for _ in {1..50}; do grep -q 'Server listening' "$W/ssh/log" && return; sleep 0.1; done
        fail "sshd did not start: $(tail -2 "$W/ssh/log")"
    }
    sshd_down() {
        local pid
        pid=$(cat "$W/ssh/pid")
        # The listener and its per-connection session processes, nothing else.
        kill $(pgrep -P "$pid") "$pid" 2>/dev/null || :
        wait "$pid" 2>/dev/null || :
    }
    if [[ "$B7_SFTP" != 1 ]]; then
        echo "SKIP B7 dropped SFTP share: setuid fusermount3 can't run here (NoNewPrivs)" >> "$W/report"
        echo 0 > "$W/result"
        exit
    fi
    sshd_up
    keys ctrl-l
    keys s f t p shift-semicolon slash slash m a r s enter
    for _ in {1..80}; do
        [[ "$(locations | head -1 | cut -f2)" == 2 && "$(location)" != "$H" ]] && break
        sleep 0.1
    done
    share=$(location)
    [[ "$share" != "$H" && "$(locations | head -1 | cut -f2)" == 2 ]] ||
        fail "connecting to the SFTP share (location '$share', $(cat "$W/ssh/log" | tail -2))"
    sshd_down
    keys f5
    for _ in {1..80}; do [[ "$(locations | head -1 | cut -f2)" == 0 ]] && break; sleep 0.25; done
    [[ "$(locations | head -1 | cut -f2)" == 0 ]] || fail "reloading the dropped share fails"
    sleep 0.5
    grim "$out/b7-disconnected.png"
    sshd_up
    ptr move 305 118 click
    for _ in {1..80}; do [[ "$(locations | head -1 | cut -f2)" == 2 ]] && break; sleep 0.1; done
    [[ "$(locations | head -1 | cut -f2)" == 2 ]] ||
        fail "Reconnect lists the share again (location '$(location)')"
    pass "B7 a dropped SFTP share shows a bar whose Reconnect brings the listing back"
    sshd_down

    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
cleanup() {
    if [[ -s "$W/ssh/pid" ]]; then
        pid=$(cat "$W/ssh/pid")
        kill $(pgrep -P "$pid") "$pid" 2>/dev/null || :
    fi
    chmod -R u+rwx "$W" 2>/dev/null
    rm -rf "$W"
}
trap cleanup EXIT
mkdir -p "$W/home/doomed" "$W/home/locked" "$W/home/stale" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
echo x > "$W/home/doomed/file.txt"
echo x > "$W/home/notes.txt"
chmod 000 "$W/home/locked"
# A private sshd for case 4: loopback only, fixture keys, sftp only, starting in the share.
mkdir -p "$W/ssh" "$W/share" "$W/home/.ssh"
echo a > "$W/share/a.txt"
echo b > "$W/share/b.txt"
port=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
ssh-keygen -q -t ed25519 -N '' -f "$W/ssh/host"
ssh-keygen -q -t ed25519 -N '' -f "$W/home/.ssh/id_ed25519"
echo "[127.0.0.1]:$port $(cut -d' ' -f1,2 "$W/ssh/host.pub")" > "$W/home/.ssh/known_hosts"
cat > "$W/home/.ssh/config" <<CONFIG
Host mars
    HostName 127.0.0.1
    Port $port
    User $(id -un)
    IdentityFile $W/home/.ssh/id_ed25519
CONFIG
cat > "$W/ssh/sshd.conf" <<CONFIG
HostKey $W/ssh/host
ListenAddress 127.0.0.1
Port $port
PidFile $W/ssh/sshd.pid
AuthorizedKeysFile $W/home/.ssh/id_ed25519.pub
StrictModes no
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
Subsystem sftp internal-sftp
ForceCommand internal-sftp -d $W/share
CONFIG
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
# FUSE mounts need the setuid fusermount3, which a no_new_privs session (some sandboxes and
# agent shells) can't use; case 4 is skipped there, and says so.
B7_SFTP=1
grep -Eq '^NoNewPrivs:[[:space:]]*1' /proc/self/status && B7_SFTP=0
export B7_SFTP
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$W/xdg/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$W/home" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=light
# The design's own sizes (the default is 85 %, B13), which the coordinates below assume.
export XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 90s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS B7 (captures in $out)"

#!/usr/bin/env bash
# SFTP menu and right-pane replacement with disposable OpenSSH and a private Wayland/D-Bus session.
# Needs labwc, grim, tesseract, ImageMagick, qdbus6, wayland-scanner, cc, OpenSSH,
# fusermount3 and /dev/fuse.
# Run: scripts/e2e/sftp-right-pane.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
bin=${XXPLORER_E2E_BIN_DIR:-"${CARGO_TARGET_DIR:-$root/../target}/debug"}
scale_bin=${XXPLORER_E2E_SCALE_BIN:-"$bin/spike-set-scale"}

if [[ "${1:-}" == --nested ]]; then
    out=$2
    app=
    trap 'if [[ -n "$app" ]]; then kill "$app" 2>/dev/null || :; wait "$app" 2>/dev/null || :; fi' EXIT
    pass() { echo "PASS $*" >>"$out/report"; }
    fail() { echo "FAIL $*" >>"$out/report"; exit 1; }
    keys() { "$W/keyboard" "$@"; sleep .3; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep .35; }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations 2>/dev/null || :
    }
    expect() {
        for _ in {1..50}; do
            [[ "$(locations)" == "$1" ]] && return
            sleep .15
        done
        fail "unexpected locations: $(locations | tr '\n' ' ')"
    }
    click_word() {
        local label=$1 shot=$2 xy
        local -a clicks=(click)
        if [[ ${3:-} == double ]]; then clicks+=(click); fi
        for _ in {1..24}; do
            if grim "$out/$shot.png"; then
                xy=$(tesseract "$out/$shot.png" stdout --psm 11 tsv 2>/dev/null |
                    awk -F '\t' -v label="$label" '{
                        word = $12
                        gsub(/^[^[:alnum:]]+|[^[:alnum:]]+$/, "", word)
                        # The sidebar lists the same server; only the menu and the dialog count.
                        if (tolower(word) == tolower(label) && $7 > 250) xy = int($7 + $9 / 2) " " int($8 + $10 / 2)
                    } END { if (xy != "") print xy }')
                if [[ -n "$xy" ]]; then
                    read -r x y <<<"$xy"
                    ptr move "$x" "$y" "${clicks[@]}"
                    return
                fi
            fi
            sleep .18
        done
        fail "could not find $label"
    }
    open_form() {
        keys f10
        click_word SFTP menu
    }
    connect_favourite() {
        open_form
        click_word FixtureServer favourite double
    }
    accept_fixture_host() {
        # OCR the button on its own. On the full window Tesseract skips the light button.
        for _ in {1..24}; do
            if grim "$out/trust.png" &&
               magick "$out/trust.png" -crop 125x22+720+453 +repage -resize 300% png:- |
                   tesseract stdin stdout --psm 7 2>/dev/null | grep -Fixq 'Trust and connect'; then
                ptr move 782 464 click
                return
            fi
            sleep .18
        done
        fail "could not find the SSH host verification button"
    }
    expect_remote_right() {
        local rows remote count left
        for _ in {1..60}; do
            rows=$(locations)
            if [[ $(wc -l <<<"$rows") == 2 ]]; then
                IFS=$'\t' read -r remote count < <(head -1 <<<"$rows")
                left=$(tail -1 <<<"$rows")
                if [[ "$remote" == "$XDG_RUNTIME_DIR/xxplorer/sftp/"* && "$count" == 1 &&
                      "$left" == "$a"$'\t1' && -f "$remote/remote.txt" ]]; then
                    printf '%s\n' "$remote"
                    return
                fi
            fi
            sleep .15
        done
        grim "$out/remote-failure.png" || :
        fail "SFTP didn't replace the right pane: $(locations | tr '\n' ' ')"
    }

    "$scale_bin" 1 1280 800 >/dev/null
    a="$W/home/Alpha"
    b="$W/home/Beta"
    "$bin/xxplorer" "$a" >"$out/app.log" 2>&1 &
    app=$!
    expect "$a"$'\t1'
    sleep .6
    keys f3
    expect "$a"$'\t1\n'"$a"$'\t1'
    keys ctrl-f3
    "$bin/xxplorer" "$b"
    expect "$b"$'\t1\n'"$a"$'\t1'
    open_form
    grim "$out/cancel.png"
    keys escape
    expect "$b"$'\t1\n'"$a"$'\t1'
    pass "cancel leaves the second pane as it was"

    connect_favourite
    expect "$b"$'\t1\n'"$a"$'\t1'
    accept_fixture_host
    remote=$(expect_remote_right) || exit 1
    keys home
    expect "$remote"$'\t1\t'"$remote/remote.txt"$'\n'"$a"$'\t1'
    pass "after SSH host verification, SFTP replaces the right pane and preserves the left"

    keys ctrl-f3
    expect "$a"$'\t1\n'"$remote"$'\t1\t'"$remote/remote.txt"
    keys f3
    expect "$a"$'\t1'
    connect_favourite
    remote=$(expect_remote_right) || exit 1
    pass "SFTP creates the right pane when starting from a single pane"
    exit 0
fi

out=$(mkdir -p "$1" && cd "$1" && pwd)
: >"$out/report"
W=$(mktemp -d)
ssh_pid=
cleanup() {
    local mount
    for mount in "$W/runtime"/xxplorer/sftp/*; do
        if findmnt -nr --mountpoint "$mount" -t fuse.xxplorer-sftp >/dev/null; then
            fusermount3 -u "$mount" || :
        fi
    done
    if [[ -n "$ssh_pid" ]]; then kill "$ssh_pid" 2>/dev/null || :; wait "$ssh_pid" 2>/dev/null || :; fi
    rm -rf "$W"
}
trap cleanup EXIT
umask 077
mkdir -p "$W/home/"{Alpha,Beta,.ssh} "$W/ssh" "$W/share" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,config,data}
touch "$W/home/Alpha/one.txt" "$W/home/Beta/two.txt"
printf 'SFTP test payload\n' >"$W/share/remote.txt"
port=$(python3 - <<'PY'
import socket
with socket.socket() as sock:
    sock.bind(("127.0.0.1", 0))
    print(sock.getsockname()[1])
PY
)
ssh-keygen -q -t ed25519 -N '' -f "$W/ssh/host"
ssh-keygen -q -t ed25519 -N '' -f "$W/ssh/client"
cat >"$W/ssh/sshd_config" <<EOF
HostKey $W/ssh/host
ListenAddress 127.0.0.1
Port $port
PidFile $W/ssh/sshd.pid
AuthorizedKeysFile $W/ssh/client.pub
StrictModes no
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
AllowUsers $(id -un)
LogLevel VERBOSE
Subsystem sftp internal-sftp
EOF
cat >"$W/home/.ssh/config" <<EOF
Host right-pane-fixture
    HostName 127.0.0.1
    Port $port
    User $(id -un)
    IdentityFile $W/ssh/client
EOF
cat >"$W/xdg/data/user-places.xbel" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<xbel version="1.0">
  <bookmark href="sftp://right-pane-fixture$W/share">
    <title>FixtureServer</title>
  </bookmark>
</xbel>
EOF
"$(command -v sshd)" -D -e -f "$W/ssh/sshd_config" >"$out/sshd.log" 2>&1 &
ssh_pid=$!
for _ in {1..30}; do
    if rg -q 'Server listening' "$out/sshd.log"; then break; fi
    sleep .1
done
rg -q 'Server listening' "$out/sshd.log"

reg="${CARGO_HOME:-$HOME/.cargo}/registry/src"
build() {
    local name=$1 source=$2 protocol=$3
    shift 3
    local xml
    xml=$(find "$reg" -name "$protocol" -print -quit)
    wayland-scanner client-header "$xml" "$W/$name.h"
    wayland-scanner private-code "$xml" "$W/$name.c"
    cc -I "$W" "$root/spikes/dnd/$source" "$W/$name.c" -lwayland-client "$@" -o "$W/$name"
}
build keyboard virtual-keyboard.c virtual-keyboard-unstable-v1.xml -lxkbcommon
build pointer virtual-pointer.c wlr-virtual-pointer-unstable-v1.xml
cat >"$W/config/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="dev.xxplorer.Xxplorer"><action name="Maximize"/></windowRule>
  </windowRules>
</labwc_config>
XML
export W HOME="$W/home" XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" \
    XDG_STATE_HOME="$W/xdg/state" XDG_CONFIG_HOME="$W/xdg/config" XDG_DATA_HOME="$W/xdg/data" \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=dark XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY SSH_AUTH_SOCK XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$root/scripts/e2e/sftp-right-pane.sh" "$out"
timeout 65s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$out/labwc.log" 2>&1 || :
cat "$out/report"
grep -q '^PASS SFTP creates the right pane when starting from a single pane$' "$out/report"

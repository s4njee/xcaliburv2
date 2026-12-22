#!/usr/bin/env bash
# XXPLORER-N4 (mounts a killed xxplorer left behind) on a private headless labwc and private
# bus, with a private XDG_RUNTIME_DIR. Before launch, two real FUSE mounts are made there the
# way xxplorer makes them (by the leftover_mounts test binary's child mode): one whose process
# is then killed, and one whose process keeps running, as another xxplorer would.
#   1. At launch the dead mount is unmounted and its folder removed.
#   2. The live one is still mounted and still reads.
# Captures OUT_DIR/n4-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# target/debug/{xxplorer,spike-set-scale}, fusermount3 and the leftover_mounts test
# binary (cargo test -p xx-sys --test leftover_mounts --no-run).
#   scripts/e2e/net-n4-leftover-mounts.sh OUT_DIR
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
        grim "$out/n4-failed.png" || :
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
        # Twice the size: 13 px text is small for OCR.
        magick "$out/$1.png" -resize 200% "$W/$1-big.png"
        magick "$W/$1-big.png" -negate "$W/$1-neg.png"
        for img in "$W/$1-big.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int(($7 + $9 / 2) / 2) "\t" int(($8 + $10 / 2) / 2) }'
        done > "$W/$1.words"
    }
    # OCR sometimes adds punctuation ("Here|"); an empty result fails `read` (bash's read of
    # an empty string would otherwise succeed and click nowhere).
    at() {
        local r
        r=$(grep -m1 -E "^$2[|.,:;!]*"$'\t' "$W/$1.words" | cut -f2,3 | tr '\t' ' ')
        [[ -n "$r" ]] && echo "$r"
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    child() { # ROOT: hold an xxplorer-style mount in ROOT; prints the pid
        XX_LEFTOVER_CHILD_ROOT="$1" "$tests" --exact child_holds_a_mount --test-threads=1 \
            >/dev/null 2>&1 &
        local pid=$!
        for _ in {1..200}; do [[ -s "$1/child-path" ]] && break; sleep 0.1; done
        [[ -s "$1/child-path" ]] || fail "the test binary mounts in $1"
        echo "$pid"
    }
    mounted() { grep -qF " $1 " /proc/self/mountinfo; }
    dead_root="$XDG_RUNTIME_DIR/xxplorer/xs" live_root="$XDG_RUNTIME_DIR/xxplorer/sftp"
    mkdir -p "$dead_root" "$live_root"
    dead_pid=$(child "$dead_root")
    live_pid=$(child "$live_root")
    dead=$(cat "$dead_root/child-path") live=$(cat "$live_root/child-path")
    kill -9 "$dead_pid"
    wait "$dead_pid" 2>/dev/null || :
    sleep 0.5
    mounted "$dead" || fail "the killed process's mount stays behind"
    said=$(LC_ALL=C stat "$dead" 2>&1 || :)
    [[ "$said" == *"not connected"* ]] || fail "the dead mount answers ENOTCONN ($said)"

    "$cargo_target/debug/xxplorer" "$h/work" >>"$W/app.log" 2>&1 &
    app=$!
    for _ in {1..50}; do mounted "$dead" || break; sleep 0.1; done
    sleep 1
    grim "$out/n4-launched.png"
    if mounted "$dead"; then fail "the dead mount is unmounted at launch"; fi
    [[ ! -e "$dead" ]] || fail "the dead mount's folder is removed"
    pass "XXPLORER-N4 a killed xxplorer's mount is unmounted at launch"
    mounted "$live" || fail "the live mount stays"
    [[ "$(cat "$live/file")" == x ]] || fail "the live mount still reads"
    [[ -f "$live_root/child-path" ]] || fail "other files stay"
    pass "XXPLORER-N4 a running xxplorer's mount is left alone"

    kill "$app"
    kill -9 "$live_pid"
    wait "$live_pid" 2>/dev/null || :
    fusermount3 -u -z "$live" 2>/dev/null || :
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
# Never let rm reach into a mount: unmount anything left under $W first.
cleanup() {
    awk -v w="$W/" 'index($5, w) == 1 { print $5 }' /proc/self/mountinfo |
        while read -r m; do fusermount3 -u -z "$m" 2>/dev/null || :; done
    rm -rf "$W"
}
trap cleanup EXIT
tests=$(find "$cargo_target/debug" -maxdepth 5 -type f -executable -name 'leftover_mounts-*' \
    -printf '%T@ %p\n' | sort -n | tail -1 | cut -d' ' -f2-)
[[ -x "$tests" ]] || { echo "build it: cargo test -p xx-sys --test leftover_mounts --no-run" >&2; exit 1; }
h="$W/home"
mkdir -p "$h" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
mkdir -p "$h/work" "$W/xdg/config/xxplorer" "$W/xdg/state/xxplorer"
printf '[appearance]\ntheme = "dark"\n' > "$W/xdg/config/xxplorer/config.toml"
for n in alpha bravo charlie; do printf 'some text\n' > "$h/work/$n.txt"; done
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
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$h" W tests \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=shadcn-dark XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 180s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS XXPLORER-N4 leftover mounts (captures in $out)"

#!/usr/bin/env bash
# N18 (thumbnail reads stop when a share drops) on a private headless labwc and private bus.
# A real FUSE mount, made the way xxplorer mounts xs:// folders (the leftover_mounts test
# binary's child mode), serves 30 pictures; previews on shares are on.
#   1. The share's thumbnails are made while its server answers.
#   2. The server is paused (SIGSTOP), the view zoomed so new thumbnails are asked for (their
#      reads hang), and the folder reloaded: after 15 s the bar says it isn't responding.
#   3. A local folder's thumbnails are still made: the hung reads gave their lanes back, and no
#      thumbnail helper is left reading the share.
# Captures OUT_DIR/n18-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# target/debug/{xxplorer,spike-set-scale}, fusermount3 and the leftover_mounts test
# binary (cargo test -p xx-sys --test leftover_mounts --no-run).
#   scripts/e2e/net-n18-thumbnails-dropped-share.sh OUT_DIR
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
        grim "$out/n18-failed.png" || :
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
    child() { # ROOT REMOTE: serve REMOTE in an xxplorer-style mount in ROOT; prints the pid
        XX_LEFTOVER_CHILD_ROOT="$1" XX_LEFTOVER_CHILD_REMOTE="$2" "$tests" --exact \
            child_holds_a_mount --test-threads=1 >/dev/null 2>&1 &
        local pid=$!
        for _ in {1..200}; do [[ -s "$1/child-path" ]] && break; sleep 0.1; done
        [[ -s "$1/child-path" ]] || fail "the test binary mounts in $1"
        echo "$pid"
    }
    words() { cut -f1 "$W/$1.words" | sort -u | tr '\n' ' '; }
    shot() {
        grim "$out/$1.png"
        tesseract "$out/$1.png" stdout --psm 11 tsv 2>/dev/null |
            awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }' \
                > "$W/$1.words"
    }
    made() { find "$XDG_CACHE_HOME/thumbnails" -name '*.png' -type f 2>/dev/null | wc -l; }
    root="$XDG_RUNTIME_DIR/xxplorer/xs"
    mkdir -p "$root"
    server=$(child "$root" "$W/remote")
    share=$(cat "$root/child-path")

    # 1. The share's thumbnails, while it answers.
    "$cargo_target/debug/xxplorer" "$share" >>"$W/app.log" 2>&1 &
    app=$!
    sleep 3
    wait_for items 30 || fail "the share is listed ($(items))"
    for _ in {1..300}; do [[ $(made) -ge 20 ]] && break; sleep 0.1; done
    before=$(made)
    [[ $before -ge 20 ]] || fail "the share's thumbnails are made ($before)"
    pass "N18 the share's thumbnails are made while it answers ($before)"

    # 2. The server stops answering; new thumbnails are asked for; the folder is reloaded.
    kill -STOP "$server"
    keys ctrl-equal ctrl-equal ctrl-equal
    sleep 2
    keys f5
    said=
    for _ in {1..30}; do
        sleep 1
        shot n18-silent
        grep -qiE "^responding" "$W/n18-silent.words" && { said=1; break; }
    done
    [[ -n "$said" ]] || fail "the bar says the share isn't responding ($(words n18-silent))"
    pass "N18 the paused share is reported as not responding"

    # 3. A local folder's thumbnails are still made.
    keys ctrl-l
    "$W/keyboard" shift-grave slash p i c s enter
    sleep 0.4
    for _ in {1..150}; do [[ $(made) -ge $((before + 6)) ]] && break; sleep 0.1; done
    shot n18-local
    [[ $(made) -ge $((before + 6)) ]] ||
        fail "the local folder's 6 thumbnails are made while the share hangs ($(made) of $((before + 6)))"
    if pgrep -f "xxplorer-thumbnailer.*$share" >/dev/null; then
        fail "a thumbnail helper is still reading the share: $(pgrep -af "xxplorer-thumbnailer.*$share")"
    fi
    pass "N18 a local folder's thumbnails are made while the share hangs, and nothing reads it"

    kill -9 "$server"
    kill "$app"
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
mkdir -p "$h/pics" "$W/remote" "$W/xdg/config/xxplorer" "$W/xdg/state/xxplorer"
printf '[appearance]\ntheme = "dark"\n[view]\ndefault_mode = "icons"\n[previews]\nremote = true\n' \
    > "$W/xdg/config/xxplorer/config.toml"
for i in $(seq -w 1 30); do magick -size 240x160 "gradient:#3$((10#$i % 10))a-#e8$((10#$i % 10))" "$W/remote/p$i.png"; done
for i in 1 2 3 4 5 6; do magick -size 240x160 "plasma:fractal" "$h/pics/local$i.png"; done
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
echo "PASS N18 thumbnails on a dropped share (captures in $out)"

#!/usr/bin/env bash
# N19 (Disk Usage on shares) on a private headless labwc and private bus, with `xxdu`. The share
# is a stand-in GVfs folder (`smb-share:server=nas,share=media,user=bob` in the private runtime
# folder's gvfs/), which is where GVfs puts an smb://nas/media mount.
#   1. A folder on the share isn't scanned at once: the window says it's on a network share
#      (state "ask"); Scan scans it, and the scan is kept by the folder's address.
#   2. A local folder is scanned at once.
#   3. Mounted again under another path (signed in as someone else), the folder opens with the
#      kept scan ("cached"), without asking.
# Captures OUT_DIR/n19-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc, qdbus6
# and target/debug/{xxdu,spike-set-scale}.
#   scripts/e2e/net-n19-disk-usage-share.sh OUT_DIR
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
        grim "$out/n19-failed.png" || :
        cp "$W/app.log" "$W/xxdu.log" "$out/" 2>/dev/null || :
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
        magick "$out/$1.png" -negate "$W/$1-neg.png"
        # Light text on a coloured button (Scan): thresholded, then dark on white.
        magick "$out/$1.png" -colorspace Gray -threshold 70% -negate "$W/$1-thr.png"
        for img in "$out/$1.png" "$W/$1-neg.png" "$W/$1-thr.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }'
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
    du_lines() { qdbus6 dev.xxplorer.DiskUsage /dev/xxplorer/DiskUsage dev.xxplorer.DiskUsage1.Locations 2>/dev/null || :; }
    state_of() { du_lines | awk -F '\t' -v root="$1" '$1 == "du" && $2 == root { print $3; exit }'; }
    wait_state() { # ROOT STATE
        for _ in {1..100}; do [[ "$(state_of "$1")" == "$2" ]] && return; sleep 0.1; done
        return 1
    }
    share="$XDG_RUNTIME_DIR/gvfs/smb-share:server=nas,share=media,user=bob"

    # 1. Asked first; Scan scans; kept by address.
    "$cargo_target/debug/xxdu" "$share/Films" >"$W/xxdu.log" 2>&1 &
    xxdu=$!
    wait_state "$share/Films" ask || fail "a share's folder isn't scanned at once ($(du_lines))"
    for _ in {1..10}; do
        sleep 0.6
        shot n19-ask
        grep -qi "^network" "$W/n19-ask.words" && break
    done
    grep -qi "^network" "$W/n19-ask.words" || fail "the window says it's on a network share ($(cut -f1 "$W/n19-ask.words" | tr '\n' ' '))"
    # OCR reads the colon as "s" at times ("smbs//nas").
    grep -qE "^smb.{0,2}//nas/media/Films" "$W/n19-ask.words" ||
        fail "the window names the share's address ($(cut -f1 "$W/n19-ask.words" | tr '\n' ' '))"
    # The middle of the window at 3×, thresholded: white on the blue button reads only so.
    magick "$out/n19-ask.png" -crop 600x300+340+300 +repage -resize 300% -colorspace Gray \
        -threshold 70% -negate "$W/n19-mid.png"
    tesseract "$W/n19-mid.png" stdout --psm 11 tsv 2>/dev/null |
        awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int(340 + ($7 + $9 / 2) / 3) "\t" int(300 + ($8 + $10 / 2) / 3) }' \
            > "$W/n19-mid.words"
    read -r x y < <(at n19-mid Scan) || fail "Scan is on screen ($(cut -f1 "$W/n19-ask.words" | tr '\n' ' '))"
    ptr move "$x" "$y"
    ptr click
    wait_state "$share/Films" done || fail "Scan scans it ($(du_lines))"
    for _ in {1..50}; do compgen -G "$XDG_CACHE_HOME/xxplorer/du/*-share.ncdu.zst" >/dev/null && break; sleep 0.1; done
    compgen -G "$XDG_CACHE_HOME/xxplorer/du/*-share.ncdu.zst" >/dev/null ||
        fail "the scan is kept by address ($(ls "$XDG_CACHE_HOME/xxplorer/du" 2>&1))"
    bytes=$(du_lines | awk -F '\t' -v root="$share/Films" '$2 == root { print $4 }')
    [[ "$bytes" -ge 6000000 ]] || fail "the whole folder is counted ($bytes)"
    pass "N19 a share's folder is scanned only on Scan, and the scan is kept by its address"

    # 2. A local folder is scanned at once.
    "$cargo_target/debug/xxdu" "$h/data" >>"$W/xxdu.log" 2>&1 || :
    wait_state "$h/data" done || fail "a local folder is scanned at once ($(du_lines))"
    pass "N19 a local folder is scanned at once"
    kill "$xxdu"
    wait "$xxdu" 2>/dev/null || :

    # 3. Mounted again elsewhere: the kept scan, without asking.
    again="$XDG_RUNTIME_DIR/gvfs/smb-share:server=nas,share=media,user=alice"
    mv "$share" "$again"
    "$cargo_target/debug/xxdu" "$again/Films" >>"$W/xxdu.log" 2>&1 &
    xxdu=$!
    wait_state "$again/Films" cached || fail "the remounted folder opens with its kept scan ($(du_lines))"
    sleep 0.6
    shot n19-cached
    again_bytes=$(du_lines | awk -F '\t' -v root="$again/Films" '$2 == root { print $4 }')
    [[ "$again_bytes" == "$bytes" ]] || fail "the kept scan is the same ($again_bytes, was $bytes)"
    pass "N19 mounted again under another path, the folder opens with its kept scan"

    kill "$xxdu"
    grep -q panicked "$W/xxdu.log" && fail "xxdu panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
src="$W/src"
mkdir -p "$h" "$src/tree" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
f="$W/runtime/gvfs/smb-share:server=nas,share=media,user=bob/Films"
mkdir -p "$f/2026"
head -c 4M /dev/urandom > "$f/2026/holiday.mkv"
head -c 2M /dev/urandom > "$f/trailer.mp4"
d="$h/data"
mkdir -p "$d/videos" "$d/music" "$d/docs"
head -c 24M /dev/urandom > "$d/videos/film.mkv"
head -c 3M /dev/urandom > "$d/videos/clip.mp4"
head -c 9M /dev/urandom > "$d/music/album.flac"
head -c 2M /dev/urandom > "$d/docs/report.pdf"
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
build titles toplevel-titles.c wlr-foreign-toplevel-management-unstable-v1.xml toplevel -lwayland-client
cat > "$W/config/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="dev.xxplorer.DiskUsage"><action name="Maximize"/></windowRule>
  </windowRules>
</labwc_config>
XML
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$W/xdg/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$h" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=dark XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE XXDU_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 180s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS N19 Disk Usage on shares (captures in $out)"

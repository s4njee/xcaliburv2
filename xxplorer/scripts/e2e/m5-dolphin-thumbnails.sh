#!/usr/bin/env bash
# Thumbnail interop with Dolphin (plan §6.3): Dolphin must accept thumbnails xxplorer wrote
# rather than regenerate them. Runs a separate Dolphin on a private headless labwc with a
# private cache and bus; the owner's Dolphin and cache are untouched.
#   scripts/e2e/m5-dolphin-thumbnails.sh
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    cd "$DT_WORK"
    for f in media/a.jpg media/b.png; do
        for flavor in normal large x-large; do
            "$cargo_target/debug/xxplorer-thumbnailer" "$XDG_CACHE_HOME/thumbnails" "$flavor" \
                "$( [[ $f == *.jpg ]] && echo image/jpeg || echo image/png )" "$PWD/$f"
        done
    done
    find "$XDG_CACHE_HOME/thumbnails" -name '*.png' -printf '%i %s %p\n' | sort > before
    dolphin --new-window "$PWD/media" > dolphin.log 2>&1 &
    other=$!
    sleep 10
    kill "$other" 2>/dev/null || :
    wait "$other" 2>/dev/null || :
    find "$XDG_CACHE_HOME/thumbnails" -name '*.png' -printf '%i %s %p\n' | sort > after
    echo 0 > result
    exit
fi
work=$(mktemp -d)
mkdir -p "$work"/{media,runtime,cache,config,data,state,labwc}
chmod 700 "$work/runtime"
magick -size 400x300 plasma:fractal "$work/media/a.jpg"
magick -size 300x400 gradient:red-blue "$work/media/b.png"
magick -size 320x240 gradient:green-yellow "$work/media/control.png"
cat > "$work/labwc/rc.xml" <<'XML'
<?xml version="1.0"?><labwc_config/>
XML
export XDG_RUNTIME_DIR="$work/runtime" XDG_CACHE_HOME="$work/cache" XDG_CONFIG_HOME="$work/config" \
    XDG_DATA_HOME="$work/data" XDG_STATE_HOME="$work/state" DT_WORK="$work" \
    QT_QPA_PLATFORM=wayland WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman \
    XDG_CURRENT_DESKTOP=labwc
unset WAYLAND_DISPLAY DISPLAY
printf -v startup '%q --nested' "$root/scripts/e2e/m5-dolphin-thumbnails.sh"
timeout 60s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$work/labwc" -S "$startup" > "$work/labwc.log" 2>&1 || :
[[ "$(cat "$work/result" 2>/dev/null)" == 0 ]] || { echo "FAIL run: $work" >&2; exit 1; }
python3 -I - "$work" <<'PY'
import hashlib, os, sys
work = sys.argv[1]
cache = os.path.join(work, "cache/thumbnails")
before = {l.split()[2]: l.split()[0] for l in open(os.path.join(work, "before"))}
after = {l.split()[2]: l.split()[0] for l in open(os.path.join(work, "after"))}
def name(p):
    return hashlib.md5(("file://" + p).encode()).hexdigest() + ".png"
control = name(os.path.join(work, "media/control.png"))
made = [p for p in after if p.endswith(control)]
if not made:
    print("FAIL Dolphin made no thumbnail for the control image; previews didn't run"); sys.exit(1)
print("PASS Dolphin generated the control thumbnail itself:", os.path.relpath(made[0], cache))
changed = [p for p in before if after.get(p) != before[p]]
if changed:
    print("FAIL Dolphin replaced thumbnails xxplorer wrote:", changed); sys.exit(1)
ours = [p for p in after if p in before]
print(f"PASS Dolphin reused all {len(ours)} thumbnails xxplorer wrote (same inodes)")
open(os.path.join(work, "dolphin-made"), "w").write(made[0])
PY
# And the other way: xxplorer's helper must accept Dolphin's thumbnail (KIO omits Thumb::URI).
made=$(cat "$work/dolphin-made")
inode=$(stat -c %i "$made")
XDG_CACHE_HOME="$work/cache" "$cargo_target/debug/xxplorer-thumbnailer" "$work/cache/thumbnails"     normal image/png "$work/media/control.png"
if [[ "$(stat -c %i "$made")" == "$inode" ]]; then
    echo "PASS xxplorer reused Dolphin's thumbnail (same inode)"
else
    echo "FAIL xxplorer regenerated Dolphin's thumbnail" >&2
    exit 1
fi
echo "Fixture: $work"

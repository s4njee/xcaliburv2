#!/usr/bin/env bash
# M5 visual tour on a private headless labwc (keyboard only; nothing on the owner's desktop is
# touched). Captures 1280×800 PNGs of: icon view with thumbnails and a folder preview, Quick Look
# on code (highlighted), Markdown (rendered) and a large image zoomed in, and the F11 inspector
# on a video. Needs labwc, grim, ffmpeg, magick, wayland-scanner, cc, and
# target/debug/{xxplorer,xxplorer-thumbnailer,spike-set-scale}.
#   scripts/e2e/m5-preview-tour.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    keys() { "$TOUR_WORK/input" "$@"; sleep 0.6; }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$TOUR_WORK/media" >"$TOUR_WORK/app.log" 2>&1 &
    sleep 3
    keys ctrl-2
    sleep 4
    grim "$out/m5-icons-thumbnails.png"
    # Space within a second of typing continues the type-ahead, so wait first.
    keys m a i n
    sleep 1.2
    keys space
    sleep 1.5
    grim "$out/m5-quicklook-code.png"
    keys escape n o t e s
    sleep 1.2
    keys space
    sleep 1.5
    grim "$out/m5-quicklook-markdown.png"
    keys escape b i g
    sleep 1.2
    keys space
    sleep 2
    keys equal
    keys equal
    keys equal
    sleep 3
    grim "$out/m5-quicklook-zoom.png"
    keys escape ctrl-1 f11 c l i p
    sleep 3
    grim "$out/m5-inspector-video.png"
    echo 0 > "$TOUR_WORK/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
work=$(mktemp -d)
media="$work/media"
mkdir -p "$media/photos" "$work/config" "$work/runtime" "$work/xdg/cache" "$work/xdg/state" "$work/xdg/data" "$work/xdg/config"
chmod 700 "$work/runtime"
for c in '#1e3a8a' '#f59e0b' '#16a34a' '#db2777'; do
    magick -size 640x480 "plasma:$c-#0a0a0a" "$media/photos/shot-${c#\#}.jpg"
done
magick -size 3000x2000 gradient:'#0f172a-#38bdf8' -fill white -pointsize 160 -gravity center \
    -annotate 0 'zoom' "$media/big.jpg"
ffmpeg -loglevel error -f lavfi -i testsrc2=size=1280x720:rate=25 -f lavfi -i sine=frequency=440 \
    -t 3 -pix_fmt yuv420p -shortest "$media/clip.mp4"
font=$(find /usr/share/fonts -name '*.ttf' -print -quit)
[[ -n "$font" ]] && cp "$font" "$media/sample.ttf"
cat > "$media/main.rs" <<'RS'
use std::collections::HashMap;

/// Count words in a line.
fn count(line: &str) -> HashMap<&str, usize> {
    let mut words = HashMap::new();
    for w in line.split_whitespace() {
        *words.entry(w).or_insert(0) += 1; // tally
    }
    words
}

fn main() {
    println!("{:?}", count("a b a"));
}
RS
cat > "$media/notes.md" <<'MD'
# Release notes

xxplorer **0.5** adds *Quick Look* and the `F11` inspector. See [the plan](plan.md).

## Changes

- Thumbnails shared with Dolphin
- Folder previews
  1. up to four images
  2. drawn inside the folder
- Syntax highlighting

> Decoders run in a separate, resource-limited process.

```
xxplorer-thumbnailer CACHE FLAVOR MIME PATH
```

---

Done.
MD
cargo_dir="${CARGO_HOME:-$HOME/.cargo}"
proto=$(find "$cargo_dir/registry/src" -name virtual-keyboard-unstable-v1.xml -print -quit)
wayland-scanner client-header "$proto" "$work/keyboard.h"
wayland-scanner private-code "$proto" "$work/keyboard.c"
cc -I "$work" "$root/spikes/dnd/virtual-keyboard.c" "$work/keyboard.c" \
    -lwayland-client -lxkbcommon -o "$work/input"
cat > "$work/config/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="dev.xxplorer.Xxplorer"><action name="Maximize"/></windowRule>
  </windowRules>
</labwc_config>
XML
export XDG_RUNTIME_DIR="$work/runtime" XDG_CACHE_HOME="$work/xdg/cache" XDG_STATE_HOME="$work/xdg/state" \
    XDG_DATA_HOME="$work/xdg/data" XDG_CONFIG_HOME="$work/xdg/config" TOUR_WORK="$work" \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=shadcn-dark XXPLORER_MULTI_INSTANCE=1
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1
printf -v startup '%q --nested %q' "$root/scripts/e2e/m5-preview-tour.sh" "$out"
timeout 90s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$work/config" -S "$startup" >"$work/labwc.log" 2>&1 || :
[[ "$(cat "$work/result" 2>/dev/null)" == 0 ]] || { echo "tour failed: $work" >&2; exit 1; }
echo "PASS tour captured in $out (fixture $work)"

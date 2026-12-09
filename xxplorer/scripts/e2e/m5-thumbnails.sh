#!/usr/bin/env bash
# Thumbnails end to end on KWin: icon view requests them, the helper makes them (built-in
# decoders and installed .thumbnailer programs), and they land in the freedesktop cache that
# Dolphin shares. Everything is confined to a temporary XDG home; needs ffmpeg and magick to
# build the fixture.
#   XXPLORER_KWIN_BUS="$DBUS_SESSION_BUS_ADDRESS" \
#     dbus-run-session --config-file=scripts/e2e/session.conf -- \
#     scripts/e2e/m5-thumbnails.sh > /tmp/m5-thumbnails.log 2>&1
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
bin="$cargo_target/debug/xxplorer"
work=$(mktemp -d)
app=
cleanup() {
    if [[ -n "$app" ]]; then
        kill "$app" 2>/dev/null || :
        wait "$app" 2>/dev/null || :
    fi
}
trap cleanup EXIT
: "${XXPLORER_KWIN_BUS:?Set XXPLORER_KWIN_BUS before starting the private bus}"
unset XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
export XDG_STATE_HOME="$work/state" XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data"
export XDG_CACHE_HOME="$work/cache" XXPLORER_THEME=shadcn-dark
media="$work/media"
mkdir -p "$media"
ffmpeg -loglevel error -f lavfi -i testsrc2=size=640x360:rate=10 -t 2 -pix_fmt yuv420p "$media/clip.mp4"
magick -size 800x500 gradient:'#1e3a8a-#f59e0b' "$media/sunset.jpg"
magick -size 300x300 plasma:fractal "$media/plasma.png"
magick -size 600x800 xc:white -fill black -draw "rectangle 50,150 550,160" "$media/report.pdf"
printf '<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"><circle cx="10" cy="10" r="9" fill="#3b82f6"/></svg>' > "$media/logo.svg"
printf 'fn main() {}\n' > "$media/main.rs"

drive() {
    env DBUS_SESSION_BUS_ADDRESS="$XXPLORER_KWIN_BUS" python3 "$root/spikes/dnd/drive.py" "$@"
}
"$bin" "$media" >"$work/app.log" 2>&1 &
app=$!
sleep 2
drive place dev.xxplorer.Xxplorer 200 150 1280 800 "$app"
drive keys ctrl+2

# Every thumbnailable file gets a current entry named md5(uri); text gets none.
check() {
    python3 -I - "$media" "$XDG_CACHE_HOME/thumbnails" <<'PY'
import hashlib, os, struct, sys, urllib.parse
media, cache = sys.argv[1], sys.argv[2]
def uri(p):
    safe = "-._~!$&'()*+,;=:@/"
    return "file://" + "".join(c if c.isalnum() and c.isascii() or c in safe else "%%%02X" % b
                               for b in p.encode() for c in [chr(b)])
def meta(png):
    d = open(png, "rb").read(); i = 8; out = {}
    while i + 8 <= len(d):
        n, = struct.unpack(">I", d[i:i+4]); t = d[i+4:i+8]
        if t == b"tEXt":
            k, v = d[i+8:i+8+n].split(b"\0", 1); out[k.decode()] = v.decode("latin1")
        if t in (b"IDAT", b"IEND"): break
        i += 12 + n
    return out
missing = []
for name in ["clip.mp4", "sunset.jpg", "plasma.png", "report.pdf", "logo.svg"]:
    p = os.path.join(media, name); u = uri(p)
    t = os.path.join(cache, "normal", hashlib.md5(u.encode()).hexdigest() + ".png")
    if not os.path.exists(t):
        missing.append(name); continue
    m = meta(t)
    assert m["Thumb::URI"] == u, (name, m)
    assert int(m["Thumb::MTime"]) == int(os.stat(p).st_mtime), (name, m)
    assert oct(os.stat(t).st_mode & 0o777) == "0o600", name
rs = uri(os.path.join(media, "main.rs"))
assert not os.path.exists(os.path.join(cache, "normal", hashlib.md5(rs.encode()).hexdigest() + ".png"))
sys.exit(1 if missing else 0)
PY
}
for _ in {1..100}; do
    if check 2>/dev/null; then
        echo 'PASS icon view thumbnails: video, JPEG, PNG, PDF, SVG in the shared cache'
        break
    fi
    sleep 0.1
done
check || { echo 'FAIL thumbnails missing or invalid' >&2; ls -R "$XDG_CACHE_HOME" >&2; exit 1; }
[[ ! -d "$XDG_CACHE_HOME/thumbnails/fail" ]] && echo 'PASS no failure entries'
echo "Fixture and logs: $work"

#!/usr/bin/env bash
# Media and document columns (2026-12-03; plan §11) on a private headless labwc and private
# bus, over a fixture ~/Media whose view shows Dimensions, Date taken, Camera, Length, Pages
# and Authors, sorted by Dimensions (largest first):
#   1. the values are read in the background and drawn: the JPEG's camera (EXIF), the WAV's
#      and the video's lengths, the PDF's and the ODT's authors and pages,
#   2. the Dimensions sort puts the video (320 × 240) above big.png (200 × 100) above
#      small.png (20 × 10), and files without dimensions after them.
# Captures OUT_DIR/media-columns.png. Needs labwc, grim, magick, tesseract, python3, ffmpeg,
# wayland-scanner, cc, qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/media-columns.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    h="$W/home"
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/media-columns-failed.png" || :
        cp "$W"/app.log "$out/" 2>/dev/null
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null | head -1 || :
    }
    wait_line() {
        for _ in {1..150}; do
            locations | grep -qE "$1" && return
            sleep 0.1
        done
        return 1
    }
    shot() { # OCR at 2x: the 12 px mono cells read poorly at 1x ("0:03" comes out "3").
        grim "$out/$1.png"
        magick "$out/$1.png" -resize 200% "$W/$1-2x.png"
        magick "$W/$1-2x.png" -negate "$W/$1-neg.png"
        for img in "$W/$1-2x.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }'
        done > "$W/$1.words"
    }
    y_of() { # SHOT REGEX: the word's centre y (in the 2x image)
        awk -F '\t' -v w="^$2" '$1 ~ w { print $3; exit }' "$W/$1.words"
    }
    seen() { [[ -n "$(y_of media-columns "$1")" ]]; }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h/Media" >"$W/app.log" 2>&1 &
    app=$!
    sleep 2.5
    wait_line "^$h/Media"$'\t' || fail "~/Media lists ($(locations))"
    # Values arrive in the background; give the readers (ffprobe for the video) a moment.
    for _ in 1 2 3 4 5; do
        sleep 1
        shot media-columns
        seen 'Hopper' && seen 'EOS' && break
    done
    seen 'EOS' || fail "the JPEG's camera (Canon EOS R5) shows"
    pass "Camera shows the JPEG's EXIF make and model"
    seen 'Hopper' || fail "the PDF's author shows"
    seen 'Lovelace' || fail "the ODT's author shows"
    pass "Authors shows the PDF's and the ODT's authors"
    seen '0:01' || fail "the WAV's length (0:01) shows"
    seen '0:03' || fail "the video's length (0:03) shows"
    pass "Length shows audio and video lengths"
    seen '12$' || fail "the ODT's 12 pages show"
    pass "Pages shows the ODT's page count"

    clip=$(y_of media-columns 'clip') big=$(y_of media-columns 'big') small=$(y_of media-columns 'small')
    note=$(y_of media-columns 'notes')
    [[ -n "$clip" && -n "$big" && -n "$small" && -n "$note" ]] ||
        fail "all rows are readable (clip=$clip big=$big small=$small notes=$note)"
    (( clip < big && big < small && small < note )) ||
        fail "Dimensions sorts largest first, files without any last (clip=$clip big=$big small=$small notes=$note)"
    pass "the Dimensions sort orders by pixels, files without dimensions last"

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
m="$h/Media"
mkdir -p "$W/config" "$W/runtime" "$W/xdg/"{cache,state/xxplorer,data,config/xxplorer} "$m"
chmod 700 "$W/runtime"
python3 -I - "$m" <<'PY'
import os, struct, sys, wave, zipfile, zlib
m = sys.argv[1]

def tiff(ifd0, exif):
    """Little-endian TIFF: IFD0 ASCII entries, then an Exif IFD of ASCII entries."""
    def ifd(entries, at, extra_long=None):
        n = len(entries) + (1 if extra_long else 0)
        data_at = at + 2 + 12 * n + 4
        head, data = struct.pack("<H", n), b""
        rows = [(tag, 2, len(v) + 1, v + b"\0") for tag, v in entries]
        if extra_long:
            rows.append((extra_long[0], 4, 1, None))
        for tag, typ, count, value in sorted(rows, key=lambda r: r[0]):
            if value is None:
                head += struct.pack("<HHII", tag, typ, count, extra_long[1])
            elif len(value) <= 4:
                head += struct.pack("<HHI", tag, typ, count) + value.ljust(4, b"\0")
            else:
                head += struct.pack("<HHII", tag, typ, count, data_at + len(data))
                data += value
        return head + struct.pack("<I", 0) + data
    exif_at = 8 + len(ifd(ifd0, 8, (0x8769, 0)))
    first = ifd(ifd0, 8, (0x8769, exif_at))
    return b"II*\0" + struct.pack("<I", 8) + first + ifd(exif, exif_at)

def jpeg():
    app1 = b"Exif\0\0" + tiff([(0x010F, b"Canon"), (0x0110, b"Canon EOS R5")],
                              [(0x9003, b"2024:07:15 10:00:00")])
    return b"\xff\xd8\xff\xe1" + struct.pack(">H", len(app1) + 2) + app1 + b"\xff\xd9"

def png(w, h):
    raw = b"".join(b"\0" + b"\x40\x80\xc0" * w for _ in range(h))
    chunk = lambda t, d: struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xffffffff)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b""))

def pdf():
    objs = [b"<< /Type /Catalog /Pages 2 0 R >>",
            b"<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>"]
    objs += [b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] >>"] * 3
    objs.append(b"<< /Title (Compilers) /Author (Grace Hopper) >>")
    out, offsets = b"%PDF-1.4\n", []
    for i, body in enumerate(objs, 1):
        offsets.append(len(out))
        out += b"%d 0 obj\n" % i + body + b"\nendobj\n"
    xref = len(out)
    out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objs) + 1)
    out += b"".join(b"%010d 00000 n \n" % o for o in offsets)
    out += b"trailer\n<< /Size %d /Root 1 0 R /Info 6 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(objs) + 1, xref)
    return out

def put(name, data):
    with open(os.path.join(m, name), "wb") as f:
        f.write(data)

put("photo.jpg", jpeg())
put("big.png", png(200, 100))
put("small.png", png(20, 10))
put("report.pdf", pdf())
put("notes.txt", b"no metadata here\n")
with wave.open(os.path.join(m, "tone.wav"), "wb") as w:
    w.setnchannels(1); w.setsampwidth(2); w.setframerate(8000)
    w.writeframes(b"\0\0" * 8000)
with zipfile.ZipFile(os.path.join(m, "essay.odt"), "w") as z:
    z.writestr("mimetype", "application/vnd.oasis.opendocument.text")
    z.writestr("meta.xml", '<?xml version="1.0"?><office:document-meta '
        'xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" '
        'xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0" '
        'xmlns:dc="http://purl.org/dc/elements/1.1/"><office:meta>'
        '<dc:title>Notes</dc:title><meta:initial-creator>Ada Lovelace</meta:initial-creator>'
        '<meta:document-statistic meta:page-count="12"/></office:meta></office:document-meta>')
PY
ffmpeg -v error -f lavfi -i testsrc=size=320x240:rate=10:duration=3 -c:v mpeg4 "$m/clip.mp4"
# The fixture folder's view: list, sorted by Dimensions (largest first), the media columns.
printf 'list dims desc folders-first z2 l0 cols=dims,taken,camera,length,pages,authors widths= panes=219,249\t%s\n' \
    "$m" > "$W/xdg/state/xxplorer/views"
cat > "$W/config/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="dev.xxplorer.Xxplorer"><action name="Maximize"/></windowRule>
  </windowRules>
</labwc_config>
XML
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$W/xdg/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$h" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=shadcn-dark XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 120s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS media columns (captures in $out)"

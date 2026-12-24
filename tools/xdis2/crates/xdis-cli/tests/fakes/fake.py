#!/usr/bin/env python3
"""Fake ffmpeg, ffprobe, vspipe and OCR python for xdis2's tests (plan.md G10.2).

Called through symlinks; the name says which tool. "Media" files are JSON:
{"streams": [...ffprobe streams, video with "packets"...], "chapters": [...]}.
vspipe prints Y4M frames of 2x2 pixels whose bytes say which frame of which file they are; a
piece cut from a file (G27) keeps its "content" and says where it starts, in "first_frame".
Keyframes are every "test_gop" frames of the video (48), and every packet has B-frames.

Test knobs, from the environment:
  XDIS2_FAKE_LOG    append one line per encode, audio, OCR and mux run
  XDIS2_FAKE_FAIL   an encode whose output path contains this fails, with "broken frame"
  XDIS2_FAKE_DELAY  seconds to sleep per progress block of an encode
  XDIS2_FAKE_STEPS  progress blocks of an encode, 3 without it
  XDIS2_FAKE_HOLD   an encode waits after its first progress block until this file exists
  XDIS2_FAKE_HOLD_ONLY  and only if its output path contains this
  XDIS2_FAKE_NO_READER  languages without a model to read them
  XDIS2_FAKE_BAD_PIECE  every piece decodes without its sixth frame
"""
import hashlib
import json
import math
import re
import os
import sys
import time
from fractions import Fraction
from pathlib import Path

VERSION = "n9.1-fake"


def log(line):
    path = os.environ.get("XDIS2_FAKE_LOG")
    if path:
        with open(path, "a") as f:
            host = os.environ.get("XDIS2_FAKE_HOST")
            f.write((f"{host}: " if host else "") + line + "\n")


def die(message, code=1):
    print(message, file=sys.stderr)
    sys.exit(code)


def load(path):
    try:
        return json.loads(Path(path).read_text())
    except (OSError, ValueError) as e:
        die(f"{path}: Invalid data found when processing input ({e})")


def save(path, media, no_replace=False):
    p = Path(path)
    if no_replace and p.exists():
        die(f"File '{path}' already exists. Exiting.")
    p.write_text(json.dumps(media))


def values(args, flag):
    return [args[i + 1] for i, a in enumerate(args[:-1]) if a == flag]


def value(args, flag, default=None):
    v = values(args, flag)
    return v[-1] if v else default


def doubled(rate):
    n, d = (int(x) for x in rate.split("/"))
    return f"{n * 2}/{d}" if d % 2 else f"{n}/{d // 2}"


def progress(frames, total_size, rate, delay=0.0):
    n, d = (int(x) for x in rate.split("/"))
    step = max(1, frames // int(os.environ.get("XDIS2_FAKE_STEPS", "3")))
    done = 0
    while True:
        done = min(frames, done + step)
        last = done == frames
        print(f"frame={done}\nfps=12.5\ntotal_size={total_size * done // max(frames, 1)}")
        print(f"out_time_us={done * d * 1_000_000 // n}\nprogress={'end' if last else 'continue'}", flush=True)
        if last:
            return
        hold()
        time.sleep(delay)


def hold():
    path = os.environ.get("XDIS2_FAKE_HOLD")
    if os.environ.get("XDIS2_FAKE_HOLD_ONLY", "") not in sys.argv[-1]:
        return
    while path and not os.path.exists(path):
        if not os.path.isdir(os.path.dirname(path)):
            die("the test has ended")
        time.sleep(0.02)


def ffprobe(args):
    path = args[-1]
    media = load(path)
    streams = []
    for i, s in enumerate(media.get("streams", [])):
        s = dict(s)
        s.setdefault("index", i)
        if s["codec_type"] == "video":
            s.setdefault("time_base", "1/1000")
        packets = s.pop("packets", 0)
        if "-count_packets" in args or value(args, "-show_entries") in ("packet=pts,dts", "packet=pts_time,flags"):
            s["nb_read_packets"] = str(packets)
        if "-count_frames" in args:
            s["nb_read_frames"] = str(packets // 2 if s.get("test_field_packets") else packets)
        streams.append(s)
    if value(args, "-show_entries") == "format=duration":
        video = streams[0]
        print(media.get("duration", float(video.get("nb_read_packets", 0)) or 12.5))
        return
    sel = value(args, "-select_streams")
    if sel is not None:
        if sel.startswith("v:"):
            streams = [s for s in streams if s["codec_type"] == "video"][int(sel[2:]):][:1]
        else:
            streams = [s for s in streams if s["index"] == int(sel)]
    if value(args, "-show_entries") == "packet=pts_time,flags":
        video = streams[0]
        rate, gop = Fraction(video["avg_frame_rate"]), video.get("test_gop", 48)
        spans = [tuple(float(t) for t in i.split("%")) for i in value(args, "-read_intervals").split(",")]
        for i in range(int(video["nb_read_packets"])):
            t = float(i / rate)
            if any(a <= t <= b for a, b in spans):
                print(f"{t:.6f},{'K__' if i % gop == 0 else '___'}")
        return
    if value(args, "-show_entries") == "packet=pts,dts":
        video = streams[0]
        ticks_per_frame = 1 / (Fraction(video["avg_frame_rate"]) * Fraction(video["time_base"]))
        dts = [round(i * ticks_per_frame) for i in range(int(video["nb_read_packets"]))]
        pts = video.get("test_pts", dts)
        print("\n".join(f"{'N/A' if p is None else p},{d}" for p, d in zip(pts, dts)))
        return
    if "-show_frames" in args:
        print(json.dumps({"frames": media.get("frames", [])}))
        return
    out = {"streams": streams}
    if "-show_chapters" in args:
        out["chapters"] = media.get("chapters", [])
    print(json.dumps(out))


def vspipe(args):
    opts = dict(a.split("=", 1) for a in values(args, "--arg"))
    script = Path(next(a for a in args if a.endswith(".vpy"))).read_text()
    # A script of the user's: `clip = clip[::2]` halves the frames, and `invert` changes them.
    halved = "clip = clip[::2]" in script
    if "source" not in opts:
        sizes = {k: int(v) for k, v in re.findall(r"(width|height|length|fpsnum|fpsden)=(\d+)", script)}
        frames = sizes["length"] // (2 if halved else 1)
        if "broken" in script:
            die("Python exception: name 'broken' is not defined")
        print(f"Width: {sizes['width']}\nHeight: {sizes['height']}\nFrames: {frames}")
        print(f"FPS: {sizes['fpsnum']}/{sizes['fpsden']} (0 fps)\nFormat Name: YUV420P10")
        return
    if "invert" in script and "--info" not in args:
        log("inverted")
    src = load(opts["source"])
    video = src["streams"][int(opts["track"])]
    frames = video["packets"] // 2 if video.get("test_field_packets") else video["packets"]
    # What BestSource reads from broken timestamps, unless it is told the rate.
    rate = opts.get("assume_fps") or video.get("test_inferred_rate", video["avg_frame_rate"])
    if opts["filter_mode"] == "qtgmc":
        frames, rate = frames * 2, doubled(rate)
    if "--info" in args:
        index = Path(f'{opts["index_path"]}.{opts["track"]}.bsindex')
        if not index.exists():
            log("index")
            time.sleep(float(os.environ.get("XDIS2_FAKE_INDEX_DELAY", "0")))
            index.write_text("indexed")
        elif index.read_text() != "indexed":
            frames += 1
        n, d = (int(x) for x in rate.split("/"))
        print(f"Width: {video.get('width', 0)}\nHeight: {video.get('height', 0)}\nFrames: {frames}")
        print(f"FPS: {rate} ({n / d:.3f} fps)\nFormat Name: YUV420P10")
        return
    if not Path(f'{opts["index_path"]}.{opts["track"]}.bsindex').exists():
        die("the source is not indexed")
    start, end = int(value(args, "--start")), int(value(args, "--end"))
    if end >= frames:
        die(f"Requested frame {end} is out of range")
    n, d = (int(x) for x in rate.split("/"))
    content = src.get("content", Path(opts["source"]).name)
    base = src.get("first_frame", 0)
    # XDIS2_FAKE_BAD_PIECE: a piece that lost its sixth frame.
    lost = 1 if "first_frame" in src and os.environ.get("XDIS2_FAKE_BAD_PIECE") else 0
    out = sys.stdout.buffer
    out.write(f"YUV4MPEG2 W2 H2 F{n}:{d} Ip A1:1 C420jpeg\n".encode())
    for frame in range(start, end + 1):
        n = base + frame + (lost if frame >= 5 else 0)
        out.write(b"FRAME\n" + hashlib.md5(f"{content}:{n}".encode()).digest()[:6])
    out.flush()


def ffmpeg(args):
    if args == ["-version"]:
        print(f"ffmpeg version {VERSION} Copyright (c) 2000-2026 the FFmpeg developers")
        return
    inputs, out = values(args, "-i"), args[-1]
    if value(args, "-c:v") == "libsvtav1" and value(args, "-f") == "null":
        print("Svt[info]: SVT [version]:\tSVT-AV1 Encoder Lib v9.9-fake", file=sys.stderr)
        return
    if "cropdetect" in (value(args, "-vf") or ""):
        video = load(inputs[0])["streams"][0]
        # A tenth of the places are dark.
        dark = int(float(value(args, "-ss")) * 10) % 10 == 0
        area = [320, 200, 800, 440] if dark else video.get("test_picture", [video["width"], video["height"], 0, 0])
        for key, n in zip("whxy", area):
            print(f"lavfi.cropdetect.{key}={n}")
        return
    if "metadata=print" in (value(args, "-vf") or ""):
        # The picture gets brighter, and is the most restless and grainy in the middle.
        at = float(value(args, "-ss"))
        near = 100 - abs(at - 15)
        for key, n in {"YAVG": 30 + at, "YDIF": near, "YBITDEPTH": 8, "TOUT": near / 100}.items():
            print(f"lavfi.signalstats.{key}={n}")
        return
    if "libvmaf" in (value(args, "-lavfi") or ""):
        video, reference = load(inputs[0])["streams"][0], y4m(sys.stdin.buffer.read())
        if video["packets"] != reference["frames"]:
            die(f"{video['packets']} frames against {reference['frames']}")
        print(f"[Parsed_libvmaf_4 @ 0x1] VMAF score: {100 - video['test_crf'] / 4}", file=sys.stderr)
        return
    if value(args, "-f") == "streamhash":
        for i, s in enumerate(load(inputs[0])["streams"]):
            if s["codec_type"] in ("video", "audio"):
                print(f"{i},{s['codec_type'][0]},MD5={hashlib.md5(json.dumps(s, sort_keys=True).encode()).hexdigest()}")
        return
    if value(args, "-f") == "srt":
        # XDIS2_FAKE_LONGER_TEXT: the published file has lines that the new reading does not.
        lines = 9 if os.environ.get("XDIS2_FAKE_LONGER_TEXT") else 1
        Path(out).write_text("".join(f"{n}\n00:00:0{n},000 --> 00:00:0{n},500\nhello\n\n" for n in range(1, lines + 1)))
        return
    if value(args, "-f") == "ass":
        log(f"ass {value(args, '-map')}")
        Path(out).write_text("[Script Info]\n[V4+ Styles]\nStyle: Default,Arial,16\n\n[Events]\n"
                             "Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,hello\n")
        return
    if value(args, "-f") == "null":
        # xdis2 verify --decode, from a file or from standard input.
        path = "/dev/stdin" if inputs[0] == "pipe:0" else inputs[0]
        video = load(path)["streams"][0]
        log("decode")
        print(f"frame={video['packets'] - video.get('test_lost', 0)}\nprogress=end")
        return
    if value(args, "-f") == "lavfi":
        save(out, {"streams": [{
            "codec_type": "video", "codec_name": "h264", "pix_fmt": "yuv420p",
            "packets": 50, "start_time": "0.000000", "avg_frame_rate": "25/1",
            "field_order": "tt", "width": 320, "height": 240,
        }]})
        return
    if inputs[0] == "pipe:0":
        return encode(args, out)
    if value(args, "-f") == "sup" and out.endswith("whole.sup"):
        # To be moved: a stream with nothing on the screen.
        Path(out).write_bytes(b"PG" + bytes(8) + bytes([0x80, 0, 0]))
        return
    if value(args, "-f") == "sup":
        save(out, {"pgs": value(args, "-map")})
        return
    if value(args, "-map_chapters") == "1":
        return mux(args, inputs, out)
    if value(args, "-f") == "matroska" and value(args, "-map") == "0:v:0":
        return cut(args, inputs[0], out)
    return audio(args, inputs, out)


def encode(args, out):
    stream = y4m(sys.stdin.buffer.read())
    part = Path(out)
    threads = value(args, "-svtav1-params").split(":")[0]
    log(f"encode {part.name} job={part.parent.parent.name}" + ("" if threads == "lp=3" else f" {threads}"))
    fail = os.environ.get("XDIS2_FAKE_FAIL")
    if fail and fail in out:
        die("[libsvtav1] broken frame")
    progress(stream["frames"], 1000 * stream["frames"], stream["rate"], float(os.environ.get("XDIS2_FAKE_DELAY", "0")))
    video = {
        "codec_type": "video", "codec_name": "av1", "pix_fmt": value(args, "-pix_fmt"),
        "packets": stream["frames"], "start_time": "0.000000", "avg_frame_rate": stream["rate"],
        "test_crf": int(value(args, "-crf")),
        # A frame takes less with a higher CRF.
        "test_data": "x" * (stream["frames"] * (64 - int(value(args, "-crf"))) // 8),
    }
    video.update(colours(args))
    vf = value(args, "-vf") or ""
    for size in re.findall(r"(?:^|,)(?:crop|scale)=(\d+):(\d+)", vf):
        video["width"], video["height"] = map(int, size)
    side = side_data(args)
    if side:
        video["side_data_list"] = side
    save(out, {"streams": [video]}, no_replace="-n" in args)


def y4m(data):
    """The frame count and rate of the fake vspipe's Y4M."""
    header, _, _ = data.partition(b"\n")
    fields = dict((f[:1], f[1:]) for f in header.decode().split()[1:])
    return {"frames": data.count(b"FRAME\n"), "rate": fields["F"].replace(":", "/")}


def cut(args, source, out):
    """A stream copy from `-ss`, landing as FFmpeg does on B-frames: on the keyframe at or before
    3/23 s earlier, keeping the packets from there."""
    src = load(source)
    video = next(s for s in src["streams"] if s["codec_type"] == "video")
    rate, gop = Fraction(video["avg_frame_rate"]), video.get("test_gop", 48)
    at = float(value(args, "-ss", "0"))
    first = math.floor(max(0.0, at - 3 / 23) * rate / gop) * gop
    t = value(args, "-t")
    end = video["packets"] if t is None else min(video["packets"], round((at + float(t)) * rate))
    piece = dict(video, packets=end - first)
    log(f"cut {Path(out).name} frames {first} to {end - 1}")
    save(out, {"streams": [piece], "content": src.get("content", Path(source).name),
               "first_frame": src.get("first_frame", 0) + first})


def colours(args):
    """As FFmpeg from a Y4M input: range and matrix from the options, primaries and transfer
    only from a `setparams` on the frames."""
    tags = {}
    if value(args, "-color_range"):
        tags["color_range"] = value(args, "-color_range")
    if value(args, "-colorspace"):
        tags["color_space"] = value(args, "-colorspace")
    vf = value(args, "-vf") or ""
    if vf.startswith("setparams="):
        names = {"range": "color_range", "colorspace": "color_space",
                 "color_primaries": "color_primaries", "color_trc": "color_transfer"}
        for field in vf[len("setparams="):].split(":"):
            k, _, v = field.partition("=")
            tags[names[k]] = v
    return tags


def side_data(args):
    """`-mastering_display` and `-content_light` as Matroska's header gives them back."""
    out = []
    m = value(args, "-mastering_display")
    if m:
        nums = [int(n) for n in re.findall(r"\d+", m)]
        names = ["green_x", "green_y", "blue_x", "blue_y", "red_x", "red_y",
                 "white_point_x", "white_point_y", "max_luminance", "min_luminance"]
        record = {"side_data_type": "Mastering display metadata"}
        for i, (name, n) in enumerate(zip(names, nums)):
            record[name] = f"{n}/{50000 if i < 8 else 10000}"
        out.append(record)
    light = value(args, "-content_light")
    if light:
        cll, fall = (int(n) for n in light.split(","))
        out.append({"side_data_type": "Content light level metadata",
                    "max_content": cll, "max_average": fall})
    return out


def audio(args, inputs, out):
    src = load(inputs[0])
    tracks = [s for s in src["streams"] if s["codec_type"] == "audio"]
    streams = []
    for i, m in enumerate(values(args, "-map")):
        t = dict(tracks[int(m.split(":")[2])])
        if value(args, f"-c:a:{i}") == "libopus":
            t["codec_name"] = "opus"
        streams.append(t)
    log("audio")
    print("out_time_us=1000000\nprogress=end", flush=True)
    save(out, {"streams": streams})


def mux(args, inputs, out):
    concat = Path(inputs[0])
    if "concat" in values(args, "-f"):
        chunks = [line[6:-1] for line in concat.read_text().splitlines() if line.startswith("file '")]
        medias = [load(concat.parent / c) for c in chunks]
    else:
        medias = [load(concat)]
    video = dict(medias[0]["streams"][0])
    video["packets"] = sum(m["streams"][0]["packets"] for m in medias)
    bsf = value(args, "-bsf:v:0") or ""
    if bsf.startswith("av1_metadata="):
        names = {
            "color_primaries": ("color_primaries", {1: "bt709", 9: "bt2020"}),
            "transfer_characteristics": ("color_transfer", {1: "bt709", 16: "smpte2084", 18: "arib-std-b67"}),
            "matrix_coefficients": ("color_space", {1: "bt709", 9: "bt2020nc"}),
            "color_range": ("color_range", {0: "tv", 1: "pc"}),
        }
        for field in bsf[len("av1_metadata="):].split(":"):
            k, _, v = field.partition("=")
            tag, codes = names[k]
            video[tag] = codes[int(v)]
    loaded = {}
    streams = [video]
    for m in values(args, "-map")[1:]:
        if m.endswith("?"):
            continue
        n, kind, k = m.split(":")
        path = inputs[int(n)]
        if path.endswith(".ass"):
            if "Roboto Medium" not in Path(path).read_text():
                die("the ASS has no look")
            streams.append({"codec_type": "subtitle", "codec_name": "ass"})
            continue
        if path.endswith(".sup"):
            if Path(path).read_bytes()[13:17] != bytes([1920 >> 8, 1920 & 255, 800 >> 8, 800 & 255]):
                die("the pictures are not moved")
            streams.append({"codec_type": "subtitle", "codec_name": "hdmv_pgs_subtitle"})
            continue
        if path.endswith(".srt"):
            streams.append({"codec_type": "subtitle", "codec_name": "subrip", "test_text": Path(path).read_text()})
            continue
        media = loaded.setdefault(path, load(path))
        of = [s for s in media["streams"] if s["codec_type"] == {"a": "audio", "s": "subtitle"}[kind]]
        streams.append(dict(of[int(k)]))
    for font in values(args, "-attach"):
        if not Path(font).is_file():
            die(f"{font}: no such file")
        streams.append({"codec_type": "attachment", "codec_name": "ttf"})
    for flag, entry in zip(args, args[1:]):
        if not flag.startswith("-metadata:s:"):
            continue
        kind, n = flag.split(":")[2:]
        letter = {"video": "v", "audio": "a", "subtitle": "s", "attachment": "t"}
        of = [s for s in streams if letter[s["codec_type"]] == kind]
        key, _, text = entry.partition("=")
        of[int(n)]["tags"] = dict(of[int(n)].get("tags", {}), **{key: text})
    log("mux")
    progress(video["packets"], 100, video["avg_frame_rate"])
    if inputs[1].endswith(".ffmeta"):
        titles = re.findall("title=(.*)", Path(inputs[1]).read_text())
        chapters = [{"tags": {"title": title}} for title in titles]
    else:
        chapters = load(inputs[1]).get("chapters", []) if value(args, "-map_chapters") == "1" else []
    save(out, {"streams": streams, "chapters": chapters})


def ocr(args):
    if args[:2] == ["-", "--check"]:
        missing = os.environ.get("XDIS2_FAKE_NO_READER", "").split()
        print(json.dumps([{"language": code, "code": code, "tesseract": code not in missing,
                           "neural": True} for code in args[2:]]))
        return
    if args[1] == "--language":
        if os.environ.get("XDIS2_FAKE_NO_OCR_LANGUAGE"):
            return
        print({"eng": "en", "spa": "es", "fra": "fr"}.get(args[2], args[2][:2]))
        return
    sup = Path(args[2])
    load(sup)
    log(f"ocr {sup.name}")
    sup.with_suffix(".srt").write_text("1\n00:00:01,000 --> 00:00:02,000\nhello\n\n")
    sup.with_suffix(".json").write_text(json.dumps({
        "language": args[1], "readers": 2, "dictionary": None, "cues": [
            {"start": 1000, "end": 2000, "text": "hello", "other": "he11o", "picture": "UE5H"},
            {"start": 3000, "end": 4000, "text": "", "picture": "UE5H"}]}))


TOOLS = {"ffmpeg": ffmpeg, "ffprobe": ffprobe, "vspipe": vspipe, "ocr-python": ocr}

if __name__ == "__main__":
    TOOLS[Path(sys.argv[0]).name](sys.argv[1:])

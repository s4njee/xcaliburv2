#!/usr/bin/env python3
"""Fake ffmpeg, ffprobe, vspipe and OCR python for xdis2's tests (plan.md G10.2).

Called through symlinks; the name says which tool. "Media" files are JSON:
{"streams": [...ffprobe streams, video with "packets"...], "chapters": [...]}.

Test knobs, from the environment:
  XDIS2_FAKE_LOG    append one line per encode, audio, OCR and mux run
  XDIS2_FAKE_FAIL   an encode whose output path contains this fails, with "broken frame"
  XDIS2_FAKE_DELAY  seconds to sleep per progress block of an encode
  XDIS2_FAKE_HOLD   an encode waits after its first progress block until this file exists
"""
import json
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
    step = max(1, frames // 3)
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
        if "-count_packets" in args or value(args, "-show_entries") == "packet=pts,dts":
            s["nb_read_packets"] = str(packets)
        if "-count_frames" in args:
            s["nb_read_frames"] = str(packets // 2 if s.get("test_field_packets") else packets)
        streams.append(s)
    sel = value(args, "-select_streams")
    if sel is not None:
        if sel.startswith("v:"):
            streams = [s for s in streams if s["codec_type"] == "video"][int(sel[2:]):][:1]
        else:
            streams = [s for s in streams if s["index"] == int(sel)]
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
    print(json.dumps({"frames": end - start + 1, "rate": rate}))


def ffmpeg(args):
    if args == ["-version"]:
        print(f"ffmpeg version {VERSION} Copyright (c) 2000-2026 the FFmpeg developers")
        return
    inputs, out = values(args, "-i"), args[-1]
    if value(args, "-c:v") == "libsvtav1" and value(args, "-f") == "null":
        print("Svt[info]: SVT [version]:\tSVT-AV1 Encoder Lib v9.9-fake", file=sys.stderr)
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
    if value(args, "-f") == "sup":
        save(out, {"pgs": value(args, "-map")})
        return
    if inputs[0].endswith(".ffconcat"):
        return mux(args, inputs, out)
    return audio(args, inputs, out)


def encode(args, out):
    stream = json.loads(sys.stdin.read())
    part = Path(out)
    log(f"encode {part.name} job={part.parent.parent.name}")
    fail = os.environ.get("XDIS2_FAKE_FAIL")
    if fail and fail in out:
        die("[libsvtav1] broken frame")
    progress(stream["frames"], 1000 * stream["frames"], stream["rate"], float(os.environ.get("XDIS2_FAKE_DELAY", "0")))
    video = {
        "codec_type": "video", "codec_name": "av1", "pix_fmt": value(args, "-pix_fmt"),
        "packets": stream["frames"], "start_time": "0.000000", "avg_frame_rate": stream["rate"],
    }
    video.update(colours(args))
    side = side_data(args)
    if side:
        video["side_data_list"] = side
    save(out, {"streams": [video]}, no_replace="-n" in args)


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
    chunks = [line[6:-1] for line in concat.read_text().splitlines() if line.startswith("file '")]
    medias = [load(concat.parent / c) for c in chunks]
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
        if path.endswith(".srt"):
            streams.append({"codec_type": "subtitle", "codec_name": "subrip"})
            continue
        media = loaded.setdefault(path, load(path))
        of = [s for s in media["streams"] if s["codec_type"] == {"a": "audio", "s": "subtitle"}[kind]]
        streams.append(dict(of[int(k)]))
    for flag, entry in zip(args, args[1:]):
        if not flag.startswith("-metadata:s:"):
            continue
        kind, n = flag.split(":")[2:]
        of = [s for s in streams if s["codec_type"][0] == kind]
        key, _, text = entry.partition("=")
        of[int(n)]["tags"] = dict(of[int(n)].get("tags", {}), **{key: text})
    log("mux")
    progress(video["packets"], 100, video["avg_frame_rate"])
    chapters = load(inputs[1]).get("chapters", []) if value(args, "-map_chapters") == "1" else []
    save(out, {"streams": streams, "chapters": chapters})


def ocr(args):
    if args[1] == "--language":
        if os.environ.get("XDIS2_FAKE_NO_OCR_LANGUAGE"):
            return
        print({"eng": "en", "spa": "es", "fra": "fr"}.get(args[2], args[2][:2]))
        return
    sup = Path(args[2])
    load(sup)
    log(f"ocr {sup.name}")
    sup.with_suffix(".srt").write_text("1\n00:00:01,000 --> 00:00:02,000\nhello\n")


TOOLS = {"ffmpeg": ffmpeg, "ffprobe": ffprobe, "vspipe": vspipe, "ocr-python": ocr}

if __name__ == "__main__":
    TOOLS[Path(sys.argv[0]).name](sys.argv[1:])

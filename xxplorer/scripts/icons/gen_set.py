#!/usr/bin/env python3
"""Generate one icon per catalog entry in a chosen style, using crops of that style's sheet as
image-to-image references so the set stays consistent.

Usage: gen_set.py KEYFILE STYLE OUTROOT [name ...]   (skips icons that already exist)
"""
import base64, io, json, sys, time, pathlib, urllib.request, urllib.error
import concurrent.futures as cf
from PIL import Image

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from catalog import CATALOG  # noqa: E402

API = "https://api.meshy.ai/openapi/v1/image-to-image"
MODEL = "nano-banana-2"
# Only recover tasks created after this (Unix ms), so rejected icons are not fetched again.
SINCE = int(__import__("os").environ.get("RECOVER_SINCE", "0"))

STYLE_NOTES = {
    "flat": "Flat vector style: off-white page, the thick side spine in the accent colour, flat solid colours, no gradients.",
    "soft3d": "Soft gradient style: front-facing off-white page with a thin rim and the corner fold in the accent colour, soft gradients, gentle shadow.",
    "sonoma": "Native macOS Finder style: crisp white page with a fine accent-coloured rim and a small curled corner, glyph printed flat in the accent colour, very soft realistic shadow.",
    "graphite": "macOS dark-mode style: dark charcoal-grey page with a thin accent-coloured rim and a corner fold in the accent colour, the glyph glowing gently in the accent colour, soft low-key lighting.",
}

# What the folder and the page look like in each style (default: a blue folder, a light page).
FOLDER = {
    "graphite": "the same dark slate-grey folder as the reference, with its blue inner sheet",
}
# Background to draw on: dark icons need a light ground, or background removal eats their fill.
GROUND = {
    # Mid grey: on light grey, background removal also cut out light glyphs.
    "graphite": "plain flat medium grey #8c8c8c background",
}
PAGE = {
    "graphite": "dark charcoal-grey like the references, never white or light",
}

# Sheet cells used as references per shape: 0 folder, 1 text page, 3 code page.
REF_CELLS = {"folder": [0], "page": [1, 3], "object": [0, 1]}


def refs(style, cells):
    sheet = Image.open(HERE.parent.parent / "assets/kind-icons/reference-sheets" / f"{style}.png").convert("RGB")
    w = sheet.width // 3
    out = []
    for i in cells:
        x, y = (i % 3) * w, (i // 3) * w
        buf = io.BytesIO()
        sheet.crop((x, y, x + w, y + w)).save(buf, "PNG")
        out.append("data:image/png;base64," + base64.b64encode(buf.getvalue()).decode())
    return out


def prompt(style, shape, desc):
    if shape == "folder":
        folder = FOLDER.get(style, "the same blue folder as the reference")
        if desc.startswith("a plain folder"):
            subject = (f"{folder}, plain, with nothing at all on its front: no glyph, no symbol, "
                       "no paper sheet, no folded or curled corner")
        else:
            subject = (f"{folder}, with {desc}, debossed directly into the folder's front surface "
                       "in a slightly darker tone of the folder's own colour, as on macOS Finder "
                       "folders; nothing sits in front of or on the folder: no paper sheet, no "
                       "document, no folded or curled corner")
    elif shape == "page":
        page = PAGE.get(style, "light off-white like the references, never dark")
        subject = (f"the same document page as the reference ({desc}); the page itself is "
                   f"{page}, and the glyph sits on the page; one single page with nothing behind "
                   "or beside it: no folder, no second page, no badge")
    else:
        subject = (f"{desc}, drawn as if it belonged to this icon set; it is not a document page: "
                   "no folded or curled corner, no coloured side spine or stripe, and no folder")
    return (
        "The reference images are icons from one file-manager icon set. "
        f"Draw ONE new icon for the same set: {subject}. "
        "Match the references exactly: rendering style, silhouette and proportions, corner fold, edges, "
        "lighting, viewing angle, outline weight and level of detail. "
        f"{STYLE_NOTES[style]} "
        f"A single icon, centred, alone, filling about 80% of a square canvas, {GROUND.get(style, 'plain flat background')}. "
        "No text, letters, numbers, labels, logos or watermarks."
    )


def call(method, url, key, body=None):
    data = json.dumps(body).encode() if body is not None else None
    for attempt in range(6):
        r = urllib.request.Request(url, data=data, method=method, headers={
            "Authorization": f"Bearer {key}", "Content-Type": "application/json"})
        try:
            with urllib.request.urlopen(r, timeout=90) as resp:
                return json.load(resp)
        except urllib.error.HTTPError as e:
            if e.code in (429, 500, 502, 503) and attempt < 5:
                time.sleep(5 * (attempt + 1))
                continue
            raise RuntimeError(f"HTTP {e.code}: {e.read()[:300]!r}") from None
        except (urllib.error.URLError, OSError, TimeoutError):
            if attempt < 5:
                time.sleep(5 * (attempt + 1))
                continue
            raise


def one(name, style, key, ref_sets, outdir):
    shape, desc = CATALOG[name]
    ref_urls = ref_sets[shape]
    tid = call("POST", API, key, {
        "ai_model": MODEL, "prompt": prompt(style, shape, desc), "aspect_ratio": "1:1",
        "remove_background": True, "reference_image_urls": ref_urls})["result"]
    for _ in range(150):
        t = call("GET", f"{API}/{tid}", key)
        if t["status"] in ("SUCCEEDED", "FAILED", "CANCELED"):
            break
        time.sleep(4)
    if t["status"] != "SUCCEEDED":
        return name, f"{t['status']} {t.get('task_error')}", 0
    download(t["image_urls"][0], outdir / f"{name}.png")
    return name, "ok", t.get("consumed_credits", 0)


def download(url, dest):
    for attempt in range(6):
        try:
            with urllib.request.urlopen(url, timeout=120) as resp:
                dest.write_bytes(resp.read())
            return
        except (urllib.error.URLError, OSError, TimeoutError):
            if attempt == 5:
                raise
            time.sleep(5 * (attempt + 1))


def recover(style, key, outdir, names):
    """Download finished tasks from earlier runs whose result never reached disk."""
    want = {prompt(style, *CATALOG[n]): n for n in names}
    got = 0
    for page in range(1, 6):
        tasks = call("GET", f"{API}?page_num={page}&page_size=100&sort_by=-created_at", key)
        if not tasks:
            break
        for t in tasks:
            n = want.get(t.get("prompt"))
            if t.get("created_at", 0) < SINCE:
                continue
            if n and t["status"] == "SUCCEEDED" and not (outdir / f"{n}.png").exists():
                download(t["image_urls"][0], outdir / f"{n}.png")
                got += 1
    return got


def main():
    key = pathlib.Path(sys.argv[1]).expanduser().read_text().strip()
    style, outdir = sys.argv[2], pathlib.Path(sys.argv[3]) / sys.argv[2]
    outdir.mkdir(parents=True, exist_ok=True)
    names = sys.argv[4:] or list(CATALOG)
    names = [n for n in names if not (outdir / f"{n}.png").exists()]
    if names:
        print(f"{style}: recovered {recover(style, key, outdir, names)} finished tasks", flush=True)
        names = [n for n in names if not (outdir / f"{n}.png").exists()]
    ref_sets = {shape: refs(style, cells) for shape, cells in REF_CELLS.items()}
    spent = 0
    with cf.ThreadPoolExecutor(6) as ex:
        futs_names = {ex.submit(one, n, style, key, ref_sets, outdir): n for n in names}
        for f in cf.as_completed(futs_names):
            try:
                name, status, credits = f.result()
            except Exception as e:  # keep going; rerun picks up misses
                name, status, credits = futs_names[f], f"error {e}", 0
            spent += credits or 0
            print(f"{style}/{name}: {status}", flush=True)
    print(f"{style}: {spent} credits", flush=True)


if __name__ == "__main__":
    main()

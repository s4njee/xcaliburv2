#!/usr/bin/env python3
"""Generate one 3x3 file-type icon sheet per style through Meshy text-to-image.

Usage: gen.py KEYFILE OUTDIR [style ...]
The API key is read from KEYFILE (never printed). Results: OUTDIR/<style>.png + prompts.json.
"""
import json, sys, time, urllib.request, concurrent.futures as cf, pathlib

API = "https://api.meshy.ai/openapi/v1/text-to-image"
MODEL = "nano-banana-2"

LAYOUT = (
    "A 3x3 grid sprite sheet of nine file-type icons for a desktop file manager app. "
    "Every icon is centred in its own cell, the same size, with generous equal spacing, "
    "identical lighting, perspective and rendering style across all nine. "
    "Row 1: a folder (blue #3b82f6 / #60a5fa), a plain text document (slate grey glyph lines), "
    "a PDF document (red accent). "
    "Row 2: a source code file (violet accent, angle brackets </> glyph), an image file "
    "(green accent, mountain-and-sun glyph), a video file (orange accent, play triangle glyph). "
    "Row 3: an audio file (pink accent, music note glyph), a zip archive (amber accent, zipper glyph), "
    "a spreadsheet (emerald accent, grid glyph). "
    "Documents share one page silhouette with a folded top-right corner; only the glyph and accent colour change. "
    "Absolutely no text, letters, numbers, labels or watermarks anywhere. "
    "Plain solid dark charcoal #171717 background, no cell borders, no grid lines. "
)

STYLES = {
    "flat": (
        "Flat paper",
        "Style: clean flat vector icons. Off-white pages, crisp geometric shapes, solid flat colours, "
        "no gradients, no shadows except a single very subtle flat offset, consistent corner radii. "
        "Modern Linux icon theme look, extremely legible at small sizes.",
    ),
    "soft3d": (
        "Soft gradient 3D",
        "Style: polished premium desktop-OS icons. Soft vertical gradients, gentle ambient occlusion and a "
        "soft drop shadow beneath each icon, pages with a slight paper texture and a softly shaded fold, "
        "a glossy rounded folder with a lighter front flap. Front-facing, refined and realistic but not photographic.",
    ),
    "glass": (
        "Frosted glass",
        "Style: glassmorphism. Each icon is a translucent frosted-glass panel with blurred refraction, "
        "thin bright specular edges and a faint inner glow; the glyph glows softly in its accent colour inside the glass. "
        "The folder is tinted blue glass. Elegant, futuristic, subtle.",
    ),
    "duotone": (
        "Duotone line",
        "Style: minimal duotone line icons. Uniform medium-weight rounded strokes in light grey #e5e5e5 for the "
        "outlines, and a single flat accent-colour fill on one inner part of each icon (the glyph or the corner fold). "
        "Geometric, airy, consistent stroke width, in the spirit of the Lucide icon set. No gradients, no shadows.",
    ),
    "clay": (
        "Matte clay",
        "Style: soft 3D matte clay / plasticine render, three-quarter view, chunky rounded edges, puffy glyphs, "
        "pastel versions of the accent colours, soft studio lighting with gentle contact shadows. Playful but tidy, "
        "every icon at the same angle.",
    ),
    "sonoma": (
        "macOS Sonoma",
        "Style: native macOS (Big Sur to Sonoma) Finder icons. A light sky-blue folder with a slightly darker "
        "back tab and a softly embossed front, subtle top-to-bottom gradient; documents are crisp white pages with a "
        "small curled corner and a fine grey edge, glyphs printed flat in their accent colour. Very soft, realistic "
        "drop shadow below each icon, gentle studio light from above. Clean, precise, restrained, front-facing. "
        "No logos of any company.",
    ),
    "liquidglass": (
        "Liquid Glass",
        "Style: macOS 26 Tahoe 'Liquid Glass' icons. Each icon is a thick, clear, rounded glass object that refracts "
        "and slightly magnifies what is behind it, with bright specular rim highlights along the top edges, a soft "
        "inner glow and gentle colour tint in its accent colour; layered depth with the glyph floating on a "
        "frosted inner layer. The folder is tinted sky-blue glass. Luminous, polished, front-facing. "
        "No logos of any company.",
    ),
    "graphite": (
        "Graphite",
        "Style: native macOS icons in dark mode. A deep slate/graphite folder with a subtle blue tint and a soft "
        "lit top edge; documents are dark charcoal-grey pages with a faint lighter border and folded corner, glyphs "
        "glowing gently in their accent colours. Low-key soft lighting, refined subtle gradients, a faint drop shadow. "
        "Elegant and calm, designed to sit on a dark window. No logos of any company.",
    ),
    "aqua": (
        "Aqua",
        "Style: classic Mac OS X Aqua era icons (Leopard / Snow Leopard). Rich, glossy, skeuomorphic: a blue folder "
        "with a glassy sheen and a darker tab, realistic paper documents with fine texture, a gentle curl and a crisp "
        "shadow, glyphs with a subtle bevel and highlight, strong specular gloss and reflections, slight three-quarter "
        "lighting from the top left. Detailed and luxurious but tidy. No logos of any company.",
    ),
    "tinted": (
        "Tinted",
        "Style: macOS 26 'tinted' icon mode. Every icon is monochrome in one cool blue-grey tint family, translucent "
        "with a softly frosted body, bright thin specular edges, and the glyph shown as a lighter tinted cut-out. Only "
        "a whisper of each accent colour on the glyph. Minimal, cohesive, calm, front-facing, soft shadow. "
        "No logos of any company.",
    ),
}


def req(method, url, key, body=None):
    data = json.dumps(body).encode() if body is not None else None
    r = urllib.request.Request(url, data=data, method=method, headers={
        "Authorization": f"Bearer {key}", "Content-Type": "application/json"})
    with urllib.request.urlopen(r, timeout=60) as resp:
        return json.load(resp)


def run(style, key, out):
    name, desc = STYLES[style]
    prompt = LAYOUT + desc
    tid = req("POST", API, key, {"ai_model": MODEL, "prompt": prompt, "aspect_ratio": "1:1"})["result"]
    for _ in range(200):
        t = req("GET", f"{API}/{tid}", key)
        if t["status"] in ("SUCCEEDED", "FAILED", "CANCELED"):
            break
        time.sleep(4)
    if t["status"] != "SUCCEEDED":
        return style, f"{t['status']}: {t.get('task_error')}", None
    dest = out / f"{style}.png"
    with urllib.request.urlopen(t["image_urls"][0], timeout=120) as resp:
        dest.write_bytes(resp.read())
    return style, f"ok ({t.get('consumed_credits')} credits)", {"name": name, "prompt": prompt, "task": tid}


def main():
    key = pathlib.Path(sys.argv[1]).expanduser().read_text().strip()
    out = pathlib.Path(sys.argv[2]); out.mkdir(parents=True, exist_ok=True)
    styles = sys.argv[3:] or list(STYLES)
    meta_path = out / "prompts.json"
    meta = json.loads(meta_path.read_text()) if meta_path.exists() else {}
    with cf.ThreadPoolExecutor(len(styles)) as ex:
        for style, status, info in ex.map(lambda s: run(s, key, out), styles):
            print(f"{style}: {status}")
            if info:
                meta[style] = info
    meta_path.write_text(json.dumps(meta, indent=2))


if __name__ == "__main__":
    main()

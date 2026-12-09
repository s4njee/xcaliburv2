#!/usr/bin/env bash
# Render the design artboards to PNG at 1280×800 with headless Chrome, for side-by-side checks
# (plan §9 M2 exit):
#   scripts/design/render.sh OUT_DIR
# Writes OUT_DIR/design-{list,icons,columns,context-menu}-{dark,light}.png. The artboards are
# drawn in shadcn dark; the light versions swap each shadcn-dark token colour for its
# shadcn-light value (design/mkit-tokens.json). Fonts come from the bundled Geist files, so no
# network access is needed. Uses a throwaway Chrome profile.
set -euo pipefail
here=$(cd "$(dirname "$0")/../.." && pwd)
out=$(mkdir -p "$1" && cd "$1" && pwd)
site="$out/site"
rm -rf "$site" && mkdir -p "$site/fonts"
cp "$here"/design/*.dc.html "$site/"
cp "$here/scripts/design/support.js" "$site/"
cp "$here"/../crates/gui/blackbird/assets/fonts/*.ttf "$site/fonts/"
python3 -I - "$site" "$here/design/mkit-tokens.json" <<'PY'
import json, pathlib, re, sys
site = pathlib.Path(sys.argv[1])
tokens = json.load(open(sys.argv[2]))["color"]["tokens"]
fonts = """<style>
@font-face{font-family:Geist;font-weight:400;src:url(fonts/Geist-Regular.ttf)}
@font-face{font-family:Geist;font-weight:500;src:url(fonts/Geist-Medium.ttf)}
@font-face{font-family:Geist;font-weight:600;src:url(fonts/Geist-SemiBold.ttf)}
@font-face{font-family:'Geist Mono';font-weight:400;src:url(fonts/GeistMono-Regular.ttf)}
@font-face{font-family:'Geist Mono';font-weight:500;src:url(fonts/GeistMono-Medium.ttf)}
</style>"""
# First token wins for a colour used by several (text/accent share #fafafa in dark).
swap = {}
for t in tokens:
    d, l = t["value"].get("shadcn-dark"), t["value"].get("shadcn-light")
    if d and l:
        swap.setdefault(d.lower(), l.lower())
swap["#60a5fa"] = "#2563eb"  # folder stroke, as xx_ui::theme::Palette
for f in site.glob("*.dc.html"):
    s = f.read_text()
    s = re.sub(r'<link rel="(preconnect|stylesheet)"[^>]*fonts\.(googleapis|gstatic)[^>]*>', "", s)
    s = s.replace("<style>", fonts + "\n<style>", 1)
    f.write_text(s)
    light = re.sub(r"#[0-9a-fA-F]{6}\b", lambda m: swap.get(m.group(0).lower(), m.group(0)), s)
    light = light.replace("rgba(0,0,0,0.251)", "rgba(0,0,0,0.071)").replace(
        "rgba(0,0,0,0.376)", "rgba(0,0,0,0.102)")
    (site / f.name.replace(".dc.html", "-light.dc.html")).write_text(light)
PY
chrome=$(command -v google-chrome-stable || command -v chromium || command -v google-chrome)
shoot() { # page hash out
  "$chrome" --headless=new --no-first-run --no-default-browser-check --disable-gpu \
    --user-data-dir="$out/chrome-profile" --hide-scrollbars --force-device-scale-factor=1 \
    --window-size=1280,800 --virtual-time-budget=3000 --screenshot="$3" \
    "file://$site/$1#$2" >/dev/null 2>&1
}
for theme in dark light; do
  sfx=$([ $theme = light ] && echo -light || true)
  shoot "Main$sfx.dc.html" view=list "$out/design-list-$theme.png"
  shoot "Main$sfx.dc.html" view=icons "$out/design-icons-$theme.png"
  shoot "Main$sfx.dc.html" view=columns "$out/design-columns-$theme.png"
  shoot "ContextMenu$sfx.dc.html" "" "$out/design-context-menu-$theme.png"
done
ls "$out"/design-*.png

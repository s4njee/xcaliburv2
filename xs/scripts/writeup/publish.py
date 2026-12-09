#!/usr/bin/env python3
"""Copy a weekly writeup from docs/ into the dashboard, as /writeup/ (latest) and /writeup/<date>/.

    python3 scripts/writeup/publish.py 2026.10.23

Reads docs/<date>.writeup.html and docs/<date>/ (charts.json and the PNGs render.mjs drew), and
writes into the dashboard that serves dashboard.mk7s.dev, which is deployed only from the engineer
worktree (XSDASH, default ~/projects/xsyncv4-engineer/benchmarks/dashboard):

    writeup/index.html, writeup/<date>/index.html   pages; vite.config.ts builds every one
    public/writeup/<date>/                          charts.json and the fallback PNGs

The page in docs/ points at its figures relatively and has no script, so it reads on its own; the
published copies point at /writeup/<date>/ and load src/writeup.ts (fluid backdrop, live figures).
Then build and deploy from the dashboard: `pnpm build`, and `npx --yes wrangler@4.151.1 deploy` in relay/.
"""
import os
import shutil
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def main() -> None:
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    date = sys.argv[1]
    dash = Path(os.environ.get('XSDASH', Path.home() / 'projects/xsyncv4-engineer/benchmarks/dashboard'))
    page = (ROOT / 'docs' / f'{date}.writeup.html').read_text()
    figures = ROOT / 'docs' / date

    marker = '<!-- writeup:script -->'
    if marker not in page:
        sys.exit(f'{date}.writeup.html has no {marker} line')
    page = (page.replace(marker, '<script type="module" src="/src/writeup.ts"></script>')
            .replace(f'src="{date}/', f'src="/writeup/{date}/')
            .replace(f'data-charts="{date}/', f'data-charts="/writeup/{date}/'))

    for out in (dash / 'writeup' / 'index.html', dash / 'writeup' / date / 'index.html'):
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(page)
        print('wrote', out)
    public = dash / 'public' / 'writeup' / date
    public.mkdir(parents=True, exist_ok=True)
    for f in sorted(figures.iterdir()):
        if f.suffix in ('.png', '.json'):
            shutil.copy2(f, public / f.name)
    print('copied figures to', public)


if __name__ == '__main__':
    main()

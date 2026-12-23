#!/usr/bin/env python3
"""Screenshots of each view of xxplorer on a Mac, in each theme, beside the design boards
(MAC-T4), in one command:

    scripts/mac/shots.py [--binary PATH] [--theme THEME]… OUT_DIR [VIEW…]

Writes OUT_DIR/THEME-VIEW.png and OUT_DIR/index.html, which shows each one next to its board in
design/mac/, if it has one. The app draws the pictures itself, so this needs no Screen Recording
permission and works while the window is behind others. They lack what the system draws: the
close, minimise and zoom buttons, the window's shadow, and Quick Look's own previews.
"""

import argparse
import html
import os
import struct
import subprocess
import sys
import time
import zlib
from pathlib import Path

import app
from app import App, Disk, Failed

THEMES = ["blackbird", "blackbird-light", "dark", "light"]
BOARDS = app.ROOT / "xxplorer" / "design" / "mac"
VIEWS = {}


def view(function):
    VIEWS[function.__name__.strip("_").replace("_", "-")] = function
    return function


@view
def list_(ui, alpha):
    ui.keys("cmd-2")


@view
def icons(ui, alpha):
    ui.keys("cmd-1")


@view
def groups(ui, alpha):
    pass  # STATE has it.


@view
def columns(ui, alpha):
    ui.keys("cmd-3")


@view
def gallery(ui, alpha):
    ui.keys("cmd-4")


@view
def getinfo(ui, alpha):
    ui.keys("cmd-2", "cmd-i")


@view
def quicklook(ui, alpha):
    ui.keys("cmd-2", "cmd-y")


@view
def preview(ui, alpha):
    ui.keys("cmd-2", "cmd-shift-p")


@view
def split(ui, alpha):
    ui.keys("cmd-2", "f3")


@view
def item_menu(ui, alpha):
    ui.keys("cmd-1", "shift-f10")


@view
def palette(ui, alpha):
    ui.keys("cmd-2", "cmd-shift-k")


@view
def computer(ui, alpha):
    ui.keys("cmd-shift-c")


@view
def downloads(ui, alpha):
    ui.keys("cmd-2", "cmd-shift-y")


@view
def settings(ui, alpha):
    ui.keys("cmd-,")


# What the app remembers of the folder before it starts, for what no key sets.
STATE = {"groups": "icons name asc folders-first z2 l0 cols=modified,size,kind group=modified"}


def fixture(disk):
    """The folder the boards show."""
    home = disk.path / "home"
    alpha = home / "Alpha"
    alpha.mkdir(parents=True)
    for name, text in [("folder-a", None), ("folder-b", None), ("one.txt", ""), ("two.txt", "")]:
        (alpha / name).mkdir() if text is None else (alpha / name).write_text(text)
    for i in range(1, 15):
        (alpha / f"note-{i}.txt").write_text("A line of text for the preview pane.\n" * 4)
    for name, count, when in [("old-{}.pdf", 5, "2026-11-20 10:00"), ("plan-{}.md", 17, "2021-03-02")]:
        for i in range(1, count + 1):
            file = alpha / name.format(i)
            file.write_text("# Plan\n")
            stamp = time.mktime(time.strptime(when.split()[0], "%Y-%m-%d"))
            os.utime(file, (stamp, stamp))
    dusk(alpha / "Harbour at dusk.jpg")
    return home, alpha


def dusk(path, width=1200, height=800):
    """A picture: a sky from blue to orange over dark water."""
    top, low, sea = (38, 52, 84), (232, 164, 104), (24, 32, 48)
    rows = bytearray()
    for y in range(height):
        t = y / (height * 0.7)
        color = sea if t > 1 else tuple(int(a + (b - a) * t * t) for a, b in zip(top, low))
        rows += b"\0" + bytes(color) * width

    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    png = path.with_suffix(".png")
    png.write_bytes(
        b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(bytes(rows))) + chunk(b"IEND", b""))
    subprocess.run(["sips", "-s", "format", "jpeg", str(png), "--out", str(path)],
                   check=True, stdout=subprocess.DEVNULL)
    png.unlink()


def shoot(ui, out):
    """Save the window once it has stopped changing: thumbnails arrive and panes slide in."""
    last, end = None, time.monotonic() + 15
    while time.monotonic() < end:
        ui.ask(f"shot {out}")
        now = out.read_bytes()
        if now == last:
            return
        last = now
        time.sleep(0.4)
    print(f"{out.name} was still changing after 15 s", file=sys.stderr)


def page(out, themes, views):
    rows = []
    for name in views:
        rows.append(f"<h2>{name}</h2>")
        for theme in themes:
            board = BOARDS / f"{theme}-{name}.webp"
            beside = (f'<figure><img src="{html.escape(os.path.relpath(board, out))}">'
                      f"<figcaption>{theme}, the board</figcaption></figure>") if board.exists() else ""
            rows.append(f'<div><figure><img src="{theme}-{name}.png">'
                        f"<figcaption>{theme}</figcaption></figure>{beside}</div>")
    (out / "index.html").write_text(
        "<!doctype html><meta charset=utf-8><title>xxplorer on a Mac</title><style>"
        "body{font:14px system-ui;margin:24px;background:#f4f4f5;color:#18181b}"
        "div{display:grid;grid-template-columns:1fr 1fr;gap:16px;margin-bottom:16px}"
        "figure{margin:0}img{width:100%;border-radius:8px}</style>"
        "<h1>xxplorer on a Mac</h1>" + "\n".join(rows))


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("out", type=Path)
    parser.add_argument("views", nargs="*", metavar="VIEW", help=", ".join(VIEWS))
    parser.add_argument("--binary", type=Path, help="an xxplorer built with the test-shots feature")
    parser.add_argument("--theme", action="append", choices=THEMES)
    args = parser.parse_args()
    if unknown := set(args.views) - set(VIEWS):
        parser.error(f"no view {', '.join(sorted(unknown))}; there are {', '.join(VIEWS)}")
    binary = (args.binary or app.build("test-shots")).absolute()
    out = args.out.absolute()
    out.mkdir(parents=True, exist_ok=True)
    themes, views = args.theme or THEMES, args.views or [*VIEWS]
    failed = 0
    with Disk() as disk:
        home, alpha = fixture(disk)
        count = sum(1 for _ in alpha.iterdir())
        for theme in themes:
            for name in views:
                try:
                    state = home / "Library" / "Application Support" / "xxplorer"
                    state.mkdir(parents=True, exist_ok=True)
                    (state / "views").write_text(f"{STATE[name]}\t{alpha}\n" if name in STATE else "")
                    # A run for each, so none shows what the one before left open.
                    with App(binary, home, alpha, theme=theme, log=out / "xxplorer.log") as ui:
                        ui.at(alpha, count)
                        ui.ask("size 1280 800")
                        ui.select(alpha / "Harbour at dusk.jpg")
                        VIEWS[name](ui, alpha)
                        shoot(ui, out / f"{theme}-{name}.png")
                except Failed as why:
                    failed += 1
                    print(f"FAIL {theme}-{name}: {why}")
    page(out, themes, views)
    print(f"{len(themes) * len(views) - failed} screenshots; open {out / 'index.html'}")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()

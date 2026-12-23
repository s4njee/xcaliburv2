#!/usr/bin/env python3
"""Measures xxplorer against the Mac's speed budgets (MAC-T5, plan.md §8.1), in one command:

    scripts/mac/budgets.py [--binary PATH] [--runs N] [--json FILE]

It builds the release app with the test socket and takes the best of N runs of each measurement,
since anything else the Mac is doing only makes them slower. Exits 1 if one is over its budget.
Times are the UI thread's, up to the frame being ready for the screen. Nothing is dropped from
the system's file cache first, so a launch right after starting the Mac takes longer.
"""

import argparse
import json
import os
import statistics
import sys
import time
from pathlib import Path

import app
from app import App, Disk

# What is measured: the budget, and its unit.
BUDGETS = {
    "launch to a folder of 200 items": (400, "ms"),
    "open 1,000 items": (50, "ms"),
    "open 100,000 items, first ones": (50, "ms"),
    "open 100,000 items, all": (800, "ms"),
    "scroll 100,000 items in a list, slowest frame in 100": (8.3, "ms"),
    "scroll 100,000 items as icons, slowest frame in 100": (8.3, "ms"),
    "memory with a folder of 200 items": (150, "MB"),
    "memory added by 100,000 items": (120, "MB"),
    # While any of its window shows, GPUI asks at each refresh of the display (120 a second)
    # whether there is something to draw. The rest is ours.
    "processor use when idle": (2, "%"),
    "wakeups when idle": (130, "a second"),
    "processor use when hidden": (0.3, "%"),
    "wakeups when hidden": (5, "a second"),
}


def files(folder, count):
    folder.mkdir(parents=True)
    kinds = ("txt", "jpg", "rs", "pdf", "zip")
    for i in range(count):
        os.close(os.open(folder / f"item {i}.{kinds[i % 5]}", os.O_CREAT | os.O_WRONLY, 0o644))


def slowest_in_100(frames):
    return statistics.quantiles(frames, n=100)[98]


def at_rest(ui, seconds, how, got):
    before = ui.ask("usage")
    time.sleep(seconds)
    after = ui.ask("usage")
    got[f"processor use when {how}"] = (after["cpu"] - before["cpu"]) / seconds * 100
    got[f"wakeups when {how}"] = (after["wakeups"] - before["wakeups"]) / seconds


def one_run(binary, home, idle):
    small, thousand, big = home / "Small", home / "Thousand", home / "Big"
    got = {}
    with App(binary, home, small) as ui:
        ui.wait("the first folder", lambda: ui.pane()[:2] == (str(small), 200), seconds=60)
        ui.ask("draw")
        got["launch to a folder of 200 items"] = (time.monotonic() - ui.started) * 1000
        ui.ask("size 1280 800")
        time.sleep(3)
        at_rest(ui, idle, "idle", got)
        memory = ui.ask("usage")["memory"] / 1e6
        got["memory with a folder of 200 items"] = memory
        got["open 1,000 items"] = ui.ask(f"open {thousand}")[1]
        first, whole = ui.ask(f"open {big}")
        got["open 100,000 items, first ones"] = first
        got["open 100,000 items, all"] = whole
        for keys, name in (("cmd-2", "in a list"), ("cmd-1", "as icons")):
            ui.keys(keys)
            time.sleep(1)
            frames = ui.ask("scroll 700 400 -90 600")
            got[f"scroll 100,000 items {name}, slowest frame in 100"] = slowest_in_100(frames)
        ui.keys("cmd-2")
        got["memory added by 100,000 items"] = ui.ask("usage")["memory"] / 1e6 - memory
        ui.keys("cmd-h")
        time.sleep(2)
        at_rest(ui, idle, "hidden", got)
        ui.quit()
    return got


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--binary", type=Path, help="a release xxplorer with test-socket")
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--idle", type=float, default=10, help="seconds to watch it idle")
    parser.add_argument("--json", type=Path, help="write every run's numbers here")
    args = parser.parse_args()
    # Without test-shots: that adds GPUI's checks, which take time.
    binary = (args.binary or app.build("test-socket", release=True)).absolute()
    with Disk(1024) as disk:
        home = disk.path / "home"
        for name, count in (("Small", 200), ("Thousand", 1000), ("Big", 100_000)):
            files(home / name, count)
        runs = [one_run(binary, home, args.idle) for _ in range(args.runs)]
    if args.json:
        args.json.write_text(json.dumps(runs, indent=1) + "\n")
    print(f"load average {os.getloadavg()[0]:.1f} on {os.cpu_count()} processors")
    over = 0
    for name, (budget, unit) in BUDGETS.items():
        values = [run[name] for run in runs]
        best = min(values)
        over += best > budget
        verdict = "OVER" if best > budget else "ok"
        every = " ".join(f"{value:.1f}" for value in values)
        print(f"{verdict:4} {name}: {best:.1f} {unit} (budget {budget}; runs {every})")
    sys.exit(1 if over else 0)


if __name__ == "__main__":
    main()

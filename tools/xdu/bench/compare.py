#!/usr/bin/env python3
"""Time xdu against ncdu on a tree of a million files (plan.md, XDU-1).

Makes the tree in a temporary folder below DIR, checks that both count the same, times each
scan with the cache warm, taking turns, and removes the tree. The files are empty or sparse, so
the tree takes inodes but almost no space.

Usage: compare.py XDU DIR [--files N] [--runs N] [--nice-run CMD]
"""
import argparse
import json
import os
import shlex
import statistics
import subprocess
import tempfile
import time


def make(root, files):
    """Folders of 10 to 1,000 files, two levels deep, like caches and source trees mixed."""
    made = 0
    sizes = [10, 40, 100, 300, 1000]
    i = 0
    while made < files:
        folder = os.path.join(root, f"group-{i % 97:02}", f"folder-{i:05}")
        os.makedirs(folder)
        here = min(sizes[i % len(sizes)], files - made)
        at = os.open(folder, os.O_RDONLY)
        for n in range(here):
            f = os.open(f"file-{n:04}.dat", os.O_CREAT | os.O_WRONLY, 0o644, dir_fd=at)
            os.ftruncate(f, n * 37)
            os.close(f)
        os.close(at)
        made += here
        i += 1


def totals(xdu, args):
    out = subprocess.run([xdu, "--progress=json", "-o", "/dev/null", *args], check=True, capture_output=True)
    done = json.loads(out.stderr.splitlines()[-1])
    return done["items"], done["bytes"]


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("xdu")
    ap.add_argument("dir")
    ap.add_argument("--files", type=int, default=1_000_000)
    ap.add_argument("--runs", type=int, default=7)
    ap.add_argument("--nice-run", default="", help="a command to run each program under")
    args = ap.parse_args()
    xdu = os.path.abspath(args.xdu)
    threads = min(32, 2 * os.cpu_count())
    ncdu = ["ncdu", "--ignore-config", "-0", "-x", "-o"]
    tools = {
        "xdu": lambda root: [xdu, "--progress=never", "-o", "/dev/null", root],
        "ncdu (1 thread, its default)": lambda root: [*ncdu, "/dev/null", root],
        f"ncdu -t{threads}": lambda root: [*ncdu, "/dev/null", f"-t{threads}", root],
    }
    with tempfile.TemporaryDirectory(prefix="xdu-bench-", dir=args.dir) as root:
        make(root, args.files)
        # ncdu prints no totals: read its export with xdu.
        with tempfile.NamedTemporaryFile(dir=args.dir, suffix=".json") as scan:
            subprocess.run([*ncdu, scan.name, root], check=True)
            theirs = totals(xdu, ["-f", scan.name])
        ours = totals(xdu, [root])
        print(f"{ours[0]:,} items, {ours[1]:,} bytes on disk; ncdu agrees: {ours == theirs}", flush=True)
        if ours != theirs:
            raise SystemExit(f"ncdu counts {theirs}")
        times = {name: [] for name in tools}
        for run in range(args.runs + 1):
            for name, command in tools.items():
                start = time.monotonic()
                subprocess.run([*shlex.split(args.nice_run), *command(root)], check=True)
                # The first round only warms the cache.
                if run:
                    times[name].append(time.monotonic() - start)
        for name, t in times.items():
            print(f"{name:30} median {statistics.median(t):6.2f} s   min {min(t):6.2f}   max {max(t):6.2f}")


if __name__ == "__main__":
    main()

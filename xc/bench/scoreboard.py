#!/usr/bin/env python3
"""How fast xc is next to the programs that it replaces (backlog DD7.2).

Makes a folder of files that is the same on every computer, then runs each job with xc and with
every other program for it that is installed. The runs take turns, so that other work on the
computer slows all of them alike, and the fastest run of each counts.

  scoreboard.py target/release/xc                    a table for this computer
  scoreboard.py NEW --against OLD --limit 1.15       fail when NEW is slower than OLD by more

With --against only the two are compared, on .tar.zst and .tar.gz.
"""

import argparse
import os
from pathlib import Path
import random
import shlex
import shutil
import subprocess
import sys
import tempfile
import time

MIB = 1 << 20
WORDS = 4000


def make_tree(root, mib, files):
    """`files` small files of text, and as many bytes again in a few large ones, half of them text."""
    rng = random.Random(20261224)
    words = ["".join(rng.choices("etaoinshrdlucmfw", k=rng.randint(2, 11))) for _ in range(WORDS)]
    weights = [1 / (rank + 1) for rank in range(WORDS)]
    text = " ".join(rng.choices(words, weights, k=8 * MIB // 6)).encode()

    def prose(size):
        start = rng.randrange(max(len(text) - size, 1))
        return text[start:start + size]

    small = mib * MIB // 2 // files
    for number in range(files):
        folder = root / "small" / f"{number // 100:03}"
        folder.mkdir(parents=True, exist_ok=True)
        (folder / f"{number:05}.txt").write_bytes(prose(rng.randint(1, 2 * small)))
    large = root / "large"
    large.mkdir()
    for number in range(4):
        with (large / f"{number}.bin").open("wb") as out:
            left = mib * MIB // 8
            while left > 0:
                size = min(left, MIB)
                out.write(prose(size) if number % 2 else rng.randbytes(size))
                left -= size


class Board:
    def __init__(self, work, runs):
        self.work = work
        self.runs = runs
        home = work / "home"
        home.mkdir()
        self.env = {**os.environ, "HOME": str(home), "XDG_DATA_HOME": str(home / "data"),
                    "XDG_CONFIG_HOME": str(home / "config"), "XDG_CACHE_HOME": str(home / "cache")}

    def once(self, command):
        for name in ("out", "made"):
            path = self.work / name
            if path.is_dir():
                shutil.rmtree(path)
            else:
                path.unlink(missing_ok=True)
        (self.work / "out").mkdir()
        started = time.monotonic()
        done = subprocess.run(["bash", "-o", "pipefail", "-c", command], cwd=self.work, env=self.env,
                              stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        elapsed = time.monotonic() - started
        if done.returncode:
            sys.exit(f"{command}\n{done.stderr.decode(errors='replace')}")
        made = self.work / "made"
        return elapsed, made.stat().st_size if made.exists() else None

    def fastest(self, commands):
        """The fastest run of each command, and the size of what it made."""
        best = {}
        for number in range(self.runs):
            order = list(commands)
            # Nobody always runs first.
            for name in order[number % len(order):] + order[:number % len(order)]:
                elapsed, size = self.once(commands[name])
                if name not in best or elapsed < best[name][0]:
                    best[name] = (elapsed, size)
        return best


def creating(xc):
    return {
        "create .tar.zst": f"{xc} -q create --format tar.zst made tree",
        "create .tar.gz": f"{xc} -q create --format tar.gz made tree",
    }


def extracting(xc):
    return {
        "extract .tar.zst": f"{xc} -q extract tree.tar.zst -C out",
        "extract .tar.gz": f"{xc} -q extract tree.tar.gz -C out",
    }


# What each job is with other programs, and the programs that it takes.
OTHERS = {
    "create .tar.zst": {
        "tar, zstd": (["tar", "zstd"], "tar -cf - tree | zstd -q -3 -T0 > made"),
        "bsdtar": (["bsdtar"], "bsdtar --zstd -cf made tree"),
    },
    "create .tar.gz": {
        "tar, pigz": (["tar", "pigz"], "tar -cf - tree | pigz > made"),
        "tar, gzip": (["tar", "gzip"], "tar -cf - tree | gzip > made"),
    },
    "extract .tar.zst": {
        "tar, zstd": (["tar", "zstd"], "zstd -qdc tree.tar.zst | tar -xf - -C out"),
        "bsdtar": (["bsdtar"], "bsdtar -xf tree.tar.zst -C out"),
    },
    "extract .tar.gz": {
        "tar, pigz": (["tar", "pigz"], "pigz -dc tree.tar.gz | tar -xf - -C out"),
        "tar, gzip": (["tar", "gzip"], "gzip -dc tree.tar.gz | tar -xf - -C out"),
        "bsdtar": (["bsdtar"], "bsdtar -xf tree.tar.gz -C out"),
    },
    "create .tar.zst.age": {
        "tar, zstd, age": (["tar", "zstd", "age"],
                           "tar -cf - tree | zstd -q -3 -T0 | age -r $(cat age.pub) > made"),
    },
    "create .tar.zst, with checksums": {
        "tar, zstd, b3sum": (["tar", "zstd", "b3sum"],
                             "tar -cf - tree | zstd -q -3 -T0 > made && "
                             "find tree -type f -print0 | xargs -0 b3sum > sums"),
    },
    "create .7z": {
        "7z": (["7z"], "7z a -bso0 -bsp0 made.7z tree && mv made.7z made"),
    },
}


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("xc", type=Path)
    parser.add_argument("--against", type=Path, help="an earlier xc, to compare with")
    parser.add_argument("--limit", type=float, default=1.15,
                        help="how many times as long as --against a job may take")
    parser.add_argument("--mib", type=int, default=512, help="size of the test data")
    parser.add_argument("--files", type=int, default=20000, help="number of small files")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--dir", help="where to put the test data")
    options = parser.parse_args()

    xc = shlex.quote(str(options.xc.resolve(strict=True)))
    with tempfile.TemporaryDirectory(dir=options.dir) as work:
        work = Path(work)
        make_tree(work / "tree", options.mib, options.files)
        board = Board(work, options.runs)
        for end in ("zst", "gz"):
            board.once(f"{xc} -q create tree.tar.{end} tree")
        if options.against:
            old = shlex.quote(str(options.against.resolve(strict=True)))
            return compare(board, xc, old, options.limit)

        jobs = {**creating(xc), **extracting(xc)}
        age = xc_key(board, xc)
        jobs["create .tar.zst.age"] = f"{xc} -q create --encrypt age -r {age} --format tar.zst made tree"
        jobs["create .tar.zst, with checksums"] = (
            f"{xc} -q create --format tar.zst --manifest --overwrite made tree")
        jobs["create .7z"] = f"{xc} -q create --format 7z made tree"
        print("| Job | Program | Time | Next to xc | Size |\n|---|---|---:|---:|---:|")
        for job, command in jobs.items():
            commands = {"xc": command}
            for name, (needs, other) in OTHERS[job].items():
                if all(shutil.which(program) for program in needs):
                    commands[name] = other
            best = board.fastest(commands)
            for name, (elapsed, size) in best.items():
                size = f"{size / MIB:.1f} MiB" if size else ""
                print(f"| {job} | {name} | {elapsed:.2f} s | {elapsed / best['xc'][0]:.2f}× | {size} |",
                      flush=True)
    return 0


def xc_key(board, xc):
    """A new recipient, in age.pub too."""
    subprocess.run(["bash", "-c", f"{xc} -q key new bench >/dev/null && {xc} key show bench > age.pub"],
                   cwd=board.work, env=board.env, check=True)
    return "$(cat age.pub)"


def compare(board, new, old, limit):
    slower = []
    print("| Job | Before | Now | Change |\n|---|---:|---:|---:|")
    for job in [*creating(new), *extracting(new)]:
        commands = {"new": {**creating(new), **extracting(new)}[job],
                    "old": {**creating(old), **extracting(old)}[job]}
        best = board.fastest(commands)
        if best["new"][0] > best["old"][0] * limit:
            # Once more before anyone has to look: a shared computer is not always the same.
            again = board.fastest(commands)
            best = {name: min(best[name], again[name]) for name in best}
        before, now = best["old"][0], best["new"][0]
        print(f"| {job} | {before:.2f} s | {now:.2f} s | {(now / before - 1) * 100:+.0f}% |", flush=True)
        if now > before * limit:
            slower.append(job)
    if slower:
        print(f"\nMore than {(limit - 1) * 100:.0f}% slower: {', '.join(slower)}")
    return 1 if slower else 0


if __name__ == "__main__":
    sys.exit(main())

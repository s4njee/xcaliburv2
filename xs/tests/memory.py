#!/usr/bin/env python3
"""Fails when xs's memory grows with the tree it copies (OPT-G1 in xs/backlog.md).

Copies synthetic trees at one size and at twice that size, fresh and again with nothing to do, and
compares the peak resident memory of each end. The far end is the one measured, so a push measures
the receiver and a pull the sender. A stand-in ssh runs it on this machine.

    memory.py [--xs PATH] [--entries N]

Both ends hold up to 32,768 listed entries and a bounded queue of writes, so the smaller tree has to
be well past that: with 20,000 entries the receiver is still filling them. Above a floor, doubling the
tree may add at most BYTES_PER_ENTRY for each added entry. A flat directory is not among the shapes:
its sender holds every name in it by design (OPT-M10).
"""

import argparse
import concurrent.futures
import os
import pathlib
import resource
import shlex
import subprocess
import sys
import tempfile
import time

HERE = pathlib.Path(__file__).resolve()
BYTES_PER_ENTRY = 150
# Allocator and scheduling noise between two runs of one copy.
NOISE = 6 << 20
# Growth below these peaks passes. How full the bounded queues get depends on which end is faster,
# and each end's peak levels off. On a Mac a sender took 15, 30, 40 and 42 MiB for 80,000, 160,000,
# 320,000 and 640,000 files, and the receiver of a first copy, which holds every directory that
# waits for its files, 80, 100 and 107 MiB for 80,000, 160,000 and 320,000 entries.
FLOOR = 48 << 20
FIRST_COPY_FLOOR = 128 << 20
# Files in each directory, by shape.
SHAPES = {"many small directories": 1, "wide directories": 200}


def serve(report, program, arguments):
    """Runs the far end, and writes its peak memory to `report`."""
    code = subprocess.call([program, *arguments])
    peak = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
    part = pathlib.Path(report + ".part")
    part.write_text(str(peak if sys.platform == "darwin" else peak * 1024))
    part.rename(report)
    return code


def make_tree(root, entries, files):
    root.mkdir()
    for number in range(entries // (files + 1)):
        # Two levels, so that the top directory is not a huge one itself.
        directory = root / str(number // 200) / f"directory-{number}"
        directory.mkdir(parents=True)
        for file in range(files):
            (directory / f"file-{file}").touch()


def peak(xs, source, dest, pull, work):
    report = work / "peak"
    report.unlink(missing_ok=True)
    far = shlex.join([sys.executable, "-IS", str(HERE), "--serve", str(report), str(xs)])
    ends = [f"host:{source}/", f"{dest}/"] if pull else [f"{source}/", f"host:{dest}/"]
    command = [str(xs), "-a", "-e", str(HERE.with_name("fakessh.sh")), f"--rsync-path={far}", "--no-fallback", *ends]
    subprocess.run(command, check=True, env={**os.environ, "XSYNC_CONFIG": ""}, stdin=subprocess.DEVNULL)
    # The client is done when the far end says so, which is a little before that one exits.
    for _ in range(200):
        if report.exists():
            return int(report.read_text())
        time.sleep(0.05)
    raise SystemExit("memory.py: the far end reported nothing")


def measure(xs, entries, files, work):
    """The peaks by far end and run, for a tree and for one twice its size."""
    found = {}
    for size in (entries, 2 * entries):
        source = work / f"source-{size}"
        make_tree(source, size, files)
        for end, pull in (("receiver", False), ("sender", True)):
            for run in ("fresh", "no-op"):
                found.setdefault((end, run), []).append(peak(xs, source, work / f"{end}-{size}", pull, work))
    return found


def main():
    if sys.argv[1:2] == ["--serve"]:
        return serve(sys.argv[2], sys.argv[3], sys.argv[4:])
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--xs", type=pathlib.Path, default=HERE.parents[2] / "target/debug/xs")
    parser.add_argument("--entries", type=int, default=80_000)
    options = parser.parse_args()
    xs, failed = options.xs.resolve(), False
    limit = options.entries * BYTES_PER_ENTRY + NOISE
    with tempfile.TemporaryDirectory(prefix="xs-memory-") as scratch, concurrent.futures.ThreadPoolExecutor() as pool:
        jobs = {}
        for shape, files in SHAPES.items():
            work = pathlib.Path(scratch, str(files))
            work.mkdir()
            jobs[shape] = pool.submit(measure, xs, options.entries, files, work)
        print(f"Peak memory in MiB at {options.entries} and {2 * options.entries} entries: at most {limit / 2**20:.1f} more,")
        print(f"or {FLOOR >> 20} in all ({FIRST_COPY_FLOOR >> 20} for the receiver of a first copy)")
        for shape, job in jobs.items():
            for (end, run), (small, large) in job.result().items():
                floor = FIRST_COPY_FLOOR if (end, run) == ("receiver", "fresh") else FLOOR
                grew = large > floor and large - small > limit
                failed |= grew
                print(f"{'FAIL' if grew else 'ok  '} {shape}, {end}, {run}: {small / 2**20:.1f} -> {large / 2**20:.1f}")
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())

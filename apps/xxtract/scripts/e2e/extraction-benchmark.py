#!/usr/bin/env python3
"""Build and verify the deterministic 1 GB progress fixture."""

import argparse
import gzip
import io
import re
import statistics
import tarfile
from pathlib import Path

COUNT = 1_250
SIZE = 800_000
FRAME = re.compile(r"^frame duration: ([0-9.]+)(ns|µs|ms|s)$")
TO_MS = {"ns": 0.000001, "µs": 0.001, "ms": 1, "s": 1_000}


def payload(index):
    line = f"xxtract test item {index:04d}\n".encode()
    return (line * ((SIZE + len(line) - 1) // len(line)))[:SIZE]


def member(index):
    return f"item-{index:04d}.bin"


def create(archive_path):
    with (
        archive_path.open("xb") as output,
        gzip.GzipFile(filename="", fileobj=output, mode="wb", compresslevel=1, mtime=0) as compressed,
        tarfile.open(fileobj=compressed, mode="w|") as archive,
    ):
        for index in range(COUNT):
            entry = tarfile.TarInfo(f"batch/{member(index)}")
            entry.size = SIZE
            archive.addfile(entry, io.BytesIO(payload(index)))
    print(f"Wrote {archive_path} ({COUNT:,} members, {COUNT * SIZE:,} unpacked bytes)")


def verify(directory):
    for index in range(COUNT):
        name = member(index)
        if (directory / name).read_bytes() != payload(index):
            raise SystemExit(f"Unexpected bytes in {name}")
    if len(list(directory.iterdir())) != COUNT:
        raise SystemExit(f"Expected exactly {COUNT:,} members")
    print(f"Verified {COUNT * SIZE:,} output bytes across {COUNT:,} files")


def verify_job_log(path):
    expected = ["info\tExtracting", *(f"ok\tbatch/{member(i)}" for i in range(COUNT)), "ok\tComplete"]
    actual = path.read_text().splitlines()
    if actual != expected:
        missing = len(set(expected) - set(actual))
        unexpected = len(set(actual) - set(expected))
        raise SystemExit(f"Job log differs: {missing} missing lines, {unexpected} unexpected lines or out of order")
    print(f"Verified {len(actual):,} ordered job log lines")


def frames(log_path):
    lines = log_path.read_text().splitlines()
    starts = [i for i, line in enumerate(lines) if "extraction started" in line]
    ends = [i for i, line in enumerate(lines) if "extraction finished" in line]
    if len(starts) != 1 or len(ends) != 1 or ends[0] <= starts[0]:
        raise SystemExit("Expected startup and completion markers for one extraction")
    samples = []
    for line in lines[starts[0] + 1 : ends[0]]:
        if match := FRAME.fullmatch(line):
            samples.append(float(match[1]) * TO_MS[match[2]])
    if not samples:
        raise SystemExit("No GPUI frames measured in the extraction window")
    print(f"Frames {len(samples):,}, first {samples[0]:.3f} ms")
    if steady := samples[1:]:
        print(f"Steady median {statistics.median(steady):.3f} ms, max {max(steady):.3f} ms")
    print(f"Worst {max(samples):.3f} ms, {sum(sample >= 8 for sample in samples)} at or above 8 ms")
    return samples


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("create").add_argument("archive", type=Path)
    report = commands.add_parser("report")
    report.add_argument("batch", type=Path, help="the extracted batch directory")
    report.add_argument("trace", type=Path, help="xxtract stderr with frame measurements enabled")
    report.add_argument("--job-log", type=Path, help="the saved xxtract job log")
    args = parser.parse_args()
    if args.command == "create":
        create(args.archive)
    else:
        verify(args.batch)
        frames(args.trace)
        if args.job_log:
            verify_job_log(args.job_log)


if __name__ == "__main__":
    main()

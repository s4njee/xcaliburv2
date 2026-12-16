#!/usr/bin/env python3
"""Measure the CPU cost of writing a tar.zst manifest and check it with b3sum."""

import argparse
import csv
import json
import os
from pathlib import Path
import random
import resource
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

MIB = 1024 * 1024
CPU_SECONDS_PER_GB = 0.100


def prepare(path, size, case):
    with path.open("wb") as output:
        if case == "sparse":
            for offset in (size // 8, size // 2, size * 7 // 8):
                output.seek(offset)
                output.write(b"xc manifest sparse verification\n")
            output.truncate(size)
        else:
            rng = random.Random(673)
            for _ in range(size // MIB):
                output.write(rng.randbytes(MIB))


def cpu_seconds():
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    return usage.ru_utime + usage.ru_stime


def create(args, source, archive, manifest):
    command = [args.binary, "create", archive.name, source.name, "--no-config",
               "--level=3", "--reproducible", "--progress=never"]
    if args.threads:
        command.extend(["--threads", str(args.threads)])
    if manifest:
        command.append("--manifest")
    env = {**os.environ, "LC_ALL": "C", "SOURCE_DATE_EPOCH": "1700000000"}
    start = time.perf_counter()
    cpu = cpu_seconds()
    subprocess.run(command, cwd=source.parent, env=env, check=True,
                   stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
    return cpu_seconds() - cpu, time.perf_counter() - start


def b3sum(binary, path, prefix_bytes=None):
    if prefix_bytes is None or prefix_bytes == path.stat().st_size:
        return subprocess.check_output([binary, "--no-names", path], text=True).strip()
    with path.open("rb") as source, subprocess.Popen(
        [binary, "--no-names", "-"], stdin=subprocess.PIPE, stdout=subprocess.PIPE
    ) as child:
        with child.stdin:
            while prefix_bytes:
                chunk = source.read(min(prefix_bytes, MIB))
                if not chunk:
                    raise RuntimeError("archive ends inside its digested prefix")
                child.stdin.write(chunk)
                prefix_bytes -= len(chunk)
        digest = child.stdout.read().decode("ascii").strip()
        if child.wait():
            raise RuntimeError("b3sum could not hash the archive prefix")
        return digest


def verify(args, source, plain, archive, sidecar):
    with sidecar.open(encoding="utf-8") as records:
        header = json.loads(records.readline())
        member = json.loads(records.readline())
        if records.readline():
            raise RuntimeError("expected a single member")
    if member["path"] != source.name or member["size"] != source.stat().st_size:
        raise RuntimeError("manifest describes the wrong member")
    if member["digests"]["blake3"] != b3sum(args.b3sum, source):
        raise RuntimeError("member digest differs from b3sum")
    expected = header["archive"]["digests"]["blake3"]
    prefix_bytes = header["archive"]["bytes"]
    if not 0 < prefix_bytes == plain.stat().st_size <= archive.stat().st_size:
        raise RuntimeError("manifest archive prefix length differs from the plain archive")
    if (b3sum(args.b3sum, archive, prefix_bytes) != expected
            or b3sum(args.b3sum, plain) != expected):
        raise RuntimeError("archive prefix or plain archive digest differs from b3sum")


def measure(args, root, case):
    source = root / "input"
    plain = root / "plain.tar.zst"
    archive = root / "manifested.tar.zst"
    sidecar = root / "manifested.tar.zst.manifest"
    size = args.mib * MIB
    prepare(source, size, case)
    plain_cpu, observed_cpu, plain_wall, overhead = [], [], [], []
    archive_sizes = set()
    for trial in range(args.repeat + 1):
        order = [(False, plain), (True, archive)]
        if trial % 2:
            order.reverse()
        times = {enabled: create(args, source, dest, enabled) for enabled, dest in order}
        if trial == 0:
            verify(args, source, plain, archive, sidecar)
        else:
            plain_cpu.append(times[False][0])
            observed_cpu.append(times[True][0])
            plain_wall.append(times[False][1])
            overhead.append((times[True][0] - times[False][0]) / (size / 1e9))
        archive_sizes.add(archive.stat().st_size)
        for path in (plain, archive, sidecar):
            path.unlink()
    source.unlink()
    if len(archive_sizes) != 1:
        raise RuntimeError("archive lengths changed between trials")
    return (size, archive_sizes.pop(), statistics.median(plain_cpu), statistics.median(observed_cpu),
            size / 1e9 / statistics.median(plain_wall), statistics.median(overhead))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/release/xc"))
    parser.add_argument("--b3sum", default="b3sum")
    parser.add_argument("--case", choices=("sparse", "incompressible", "both"), default="both")
    parser.add_argument("--mib", type=int, default=2048)
    parser.add_argument("--repeat", type=int, default=7, help="number of timed pairs after warmup")
    parser.add_argument("--threads", type=int, help="number of zstd workers")
    parser.add_argument("--directory", type=Path, help="parent directory for temporary benchmark data")
    parser.add_argument("--check", action="store_true", help="fail if any case exceeds the CPU target")
    args = parser.parse_args()
    if min(args.mib, args.repeat, args.threads if args.threads is not None else 1) < 1:
        parser.error("sizes, trial counts and thread counts must be positive")
    args.binary = args.binary.resolve(strict=True)
    args.b3sum = shutil.which(args.b3sum)
    if args.b3sum is None:
        parser.error("stock b3sum is required to verify both digests")

    rows = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    rows.writerow(["case", "input_bytes", "archive_bytes", "plain_cpu_s", "manifest_cpu_s",
                   "plain_GB_s", "extra_cpu_s_per_GB", "target_met"])
    cases = ("sparse", "incompressible") if args.case == "both" else (args.case,)
    passed = True
    with tempfile.TemporaryDirectory(dir=args.directory, prefix="xc-manifest-") as temp:
        root = Path(temp)
        for case in cases:
            size, archive, plain, observed, rate, extra = measure(args, root, case)
            meets_target = extra < CPU_SECONDS_PER_GB
            rows.writerow([case, size, archive, f"{plain:.4f}", f"{observed:.4f}",
                           f"{rate:.3f}", f"{extra:.4f}", "yes" if meets_target else "no"])
            sys.stdout.flush()
            passed &= meets_target
    return 1 if args.check and not passed else 0


if __name__ == "__main__":
    sys.exit(main())

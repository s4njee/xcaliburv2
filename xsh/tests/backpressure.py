#!/usr/bin/env python3
"""Copy a large corpus through four TCP lanes and sample both processes' RSS."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from failures import stop
from lan import lan, namespace, ns, pair
from phase1 import config, daemon, environment


MIB = 1 << 20


def rss(pid):
    try:
        status = Path(f"/proc/{pid}/status").read_text()
    except FileNotFoundError:
        return 0
    return next((int(line.split()[1]) * 1024 for line in status.splitlines() if line.startswith("VmRSS:")), 0)


def sender_rss(pid):
    children = Path(f"/proc/{pid}/task/{pid}/children")
    try:
        pids = children.read_text().split()
    except FileNotFoundError:
        pids = []
    return rss(pid) + sum(rss(child) for child in pids)


def disk_limit(path):
    dev = path.stat().st_dev
    device = f"{os.major(dev)}:{os.minor(dev)}"
    block_device = Path("/sys/dev/block", device).resolve()
    devices = {device}
    if (block_device / "partition").exists():
        devices.add((block_device.parent / "dev").read_text().strip())
    group = Path("/proc/self/cgroup").read_text().strip().split("::", 1)[1].lstrip("/")
    limit = Path("/sys/fs/cgroup", group, "io.max").read_text()
    rows = [line.split() for line in limit.splitlines() if line]
    assert any(row[0] in devices and "wbps=10000000" in row for row in rows), limit


def measure(xs, client, server_pid, left, slow_disk, transcript):
    arguments = ["-aW", "-j4", "--lanes=4", "--no-auto-compress", "--progress=json"]
    if slow_disk:
        arguments.append("--fsync")
    started = time.monotonic()
    with subprocess.Popen(
        [*ns(left), xs, *arguments, "source/", "xsh:server/received/"], cwd=client,
        env=environment(xs, client), stdout=subprocess.DEVNULL, stderr=transcript,
    ) as copy:
        try:
            samples = []
            while copy.poll() is None:
                samples.append((time.monotonic() - started, sender_rss(copy.pid), rss(server_pid)))
                time.sleep(.2)
            elapsed = time.monotonic() - started
            transcript.seek(0)
            diagnostics = transcript.read()
            assert copy.returncode == 0, diagnostics[-6000:]
            start = next(event for event in map(json.loads, diagnostics.splitlines()) if event["type"] == "start")
            assert start["transport"]["data_transport"] == "tcp" and start["transport"]["lanes"] == 4, start
            return elapsed, samples
        finally:
            stop(copy)


def exercise(binaries, root, left, right, size, slow_disk):
    client, server = root / "client", root / "server"
    port = 47820
    config(client, port, "192.0.2.1")
    config(server, port, "192.0.2.2")
    pair(binaries / "xshd", client, server, ns(left), ns(right), port)
    source = client / "source"
    source.mkdir()
    for part in range(8):
        with (source / f"part-{part}").open("wb") as file:
            file.truncate(size // 8)

    # The source is sparse to avoid a preparation write. Whole-file transfer without
    # compression sends every byte. Require dense destination allocation after copy.
    with daemon(binaries / "xshd", server, prefix=ns(right)) as receiver, tempfile.TemporaryFile() as transcript:
        elapsed, samples = measure(binaries / "xs-rs", client, receiver.pid, left, slow_disk, transcript)
    sink = server / "received"
    for original in sorted(source.iterdir()):
        received = sink / original.name
        assert received.stat().st_blocks * 512 >= original.stat().st_size
        subprocess.run(["cmp", "--", original, received], check=True)

    assert len(samples) >= 2
    stable = [sample for sample in samples if elapsed / 4 <= sample[0] <= elapsed / 2]
    late = [sample for sample in samples if sample[0] >= 3 * elapsed / 4]
    assert stable and late, "transfer was too short to measure memory growth"
    growth = [max(row[i] for row in late) - max(row[i] for row in stable) for i in (1, 2)]
    report = {
        "bytes": size,
        "seconds": round(elapsed, 3),
        "mb_per_sec": round(size / elapsed / 1_000_000, 3),
        "sender_peak_mib": round(max(row[1] for row in samples) / MIB, 1),
        "receiver_peak_mib": round(max(row[2] for row in samples) / MIB, 1),
        "sender_growth_mib": round(growth[0] / MIB, 1),
        "receiver_growth_mib": round(growth[1] / MIB, 1),
    }
    print(json.dumps(report), flush=True)
    # Growth after warm-up should stay within one transmit lane's queue budget.
    assert max(growth) <= 48 * MIB, report
    if slow_disk:
        assert size / elapsed <= 11_000_000, report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=lambda value: Path(value).resolve())
    parser.add_argument("--scratch", required=True, type=lambda value: Path(value).resolve())
    parser.add_argument("--gib", type=int, default=1)
    parser.add_argument("--slow-disk", action="store_true", help="use fsync and verify a 10 MB/s cgroup write limit")
    args = parser.parse_args()
    if args.gib < 1:
        parser.error("--gib must be positive")
    if args.slow_disk:
        disk_limit(args.scratch)
    with tempfile.TemporaryDirectory(prefix="xsh-backpressure-", dir=args.scratch) as scratch, namespace() as left, namespace() as right:
        lan(left, right)
        exercise(args.binaries, Path(scratch), left, right, args.gib << 30, args.slow_disk)


if __name__ == "__main__":
    main()

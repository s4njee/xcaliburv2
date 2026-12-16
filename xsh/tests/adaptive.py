#!/usr/bin/env python3
"""Verify adaptive lanes against per-flow bandwidth and a shared bottleneck."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from lan import block_tcp, lan, namespace, ns, pair
from phase1 import config, daemon, daemon_status, environment


PORT = 47820


def qdisc(pid, *args):
    subprocess.run([*ns(pid), "tc", "qdisc", "replace", "dev", "xsh0", "root", *args], check=True)


def transfer(binaries, clients, network, name, paths, source, dest, jobs=None):
    client, server = clients
    left, right = network
    xs = binaries / "xs-rs"
    xsh = binaries / "xsh"
    direction = "bytes_out" if paths[0].startswith("xsh:") else "bytes_in"
    before = daemon_status(xsh, server)[direction]
    options = ["-aW", "--no-auto-compress", "--progress=json"]
    if jobs is not None:
        options += [f"-j{jobs}"]
    log = client / f"{name}.jsonl"
    peak = 0
    started = time.monotonic()
    with log.open("wb") as output, subprocess.Popen(
        [*ns(left), xs, *options, *paths], cwd=client, env=environment(xs, client),
        stdout=subprocess.DEVNULL, stderr=output,
    ) as process:
        try:
            while process.poll() is None:
                sockets = subprocess.check_output(
                    [*ns(right), "ss", "-Htn", "state", "established", "sport", "=", f":{PORT}"],
                    timeout=5,
                )
                peak = max(peak, len(sockets.splitlines()))
                assert time.monotonic() - started < 65, (name, log.read_text(), (server / "daemon.log").read_text())
                time.sleep(.08)
            assert process.returncode == 0, (name, log.read_text(), (server / "daemon.log").read_text())
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()
    subprocess.run(["cmp", source, dest], check=True, timeout=10)
    measured = daemon_status(xsh, server)[direction] - before
    size = source.stat().st_size
    assert size <= measured < size + (128 << 10), (name, size, measured)
    events = [json.loads(line) for line in log.read_text().splitlines()]
    first = next(event["transport"] for event in events if event["type"] == "start")
    last = next(event["transport"] for event in events if event["type"] == "done")
    print(f"{name} used {first['data_transport']} {first['lanes']} -> {last['lanes']} active lanes, "
          f"{peak} TCP sockets at peak, byte verification passed", flush=True)
    assert first["requested_lanes"] == min(jobs or 8, 16), first
    assert first["adaptive"] == last["adaptive"] == (jobs != 1), (first, last)
    return first, last, peak


def exercise(binaries, root, left, right):
    client, server = root / "client", root / "server"
    xshd = binaries / "xshd"
    config(client, PORT, "192.0.2.1")
    config(server, PORT, "192.0.2.2")
    pair(xshd, client, server, ns(left), ns(right), PORT)
    (client / "payload").write_bytes(os.urandom(96 << 20))
    (client / "shared-source").write_bytes(os.urandom(24 << 20))
    (client / "small").write_bytes(b"small")
    peers = (client, server)
    network = (left, right)
    with daemon(xshd, server, prefix=ns(right)):
        start, done, peak = transfer(binaries, peers, network, "small", ("small", "xsh:server/small"),
                                     client / "small", server / "small")
        assert start["data_transport"] == "tcp" and start["lanes"] == done["lanes"] == 1 and peak <= 1
        for jobs in (1, 64):
            start, done, peak = transfer(binaries, peers, network, f"-j{jobs}", ("small", f"xsh:server/small{jobs}"),
                                         client / "small", server / f"small{jobs}", jobs=jobs)
            assert start["lanes"] == done["lanes"] == 1 and peak <= 1, (start, done, peak)

        for pid in network:
            qdisc(pid, "fq", "maxrate", "24mbit")
        for name, paths, source, dest, jobs in (
            ("per-flow push", ("payload", "xsh:server/payload"), client / "payload", server / "payload", 3),
            ("per-flow pull", ("xsh:server/payload", "restored"), server / "payload", client / "restored", 2),
        ):
            start, done, peak = transfer(binaries, peers, network, name, paths, source, dest, jobs=jobs)
            assert start["data_transport"] == "tcp" and start["lanes"] == 1 and done["lanes"] == peak == jobs, (start, done, peak)

        qdisc(left, "tbf", "rate", "24mbit", "burst", "64kb", "latency", "400ms")
        start, done, peak = transfer(binaries, peers, network, "shared cap", ("shared-source", "xsh:server/shared"),
                                     client / "shared-source", server / "shared", jobs=3)
        assert start["data_transport"] == "tcp" and start["lanes"] == done["lanes"] == 1 and peak == 2, (start, done, peak)

        block_tcp(left, reject=True)
        for name, paths, source, dest in (
            ("TCP blocked push", ("small", "xsh:server/fallback"), client / "small", server / "fallback"),
            ("TCP blocked pull", ("xsh:server/fallback", "fallback"), server / "fallback", client / "fallback"),
        ):
            start, done, peak = transfer(binaries, peers, network, name, paths, source, dest, jobs=3)
            assert start["data_transport"] == "quic" and start["lanes"] == done["lanes"] == 3 and peak == 0, (start, done, peak)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="xsh-adaptive-") as scratch, namespace() as left, namespace() as right:
        lan(left, right)
        exercise(args.binaries, Path(scratch), left, right)


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Measure verified xsh copies across delay, loss, rate, and reordering profiles."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from lan import block_tcp, lan, namespace, ns, pair
from phase1 import config, daemon, run


# Apply each leg's parameters on egress at both ends. Delay is one way;
# the reported profile name gives the round trip. Loss and rate are per leg.
PROFILES = (
    ("baseline", ("delay", "0ms")),
    ("rtt-20ms", ("delay", "10ms")),
    ("rtt-100ms", ("delay", "50ms")),
    ("loss-0.1pct", ("loss", "0.1%")),
    ("loss-1pct", ("loss", "1%")),
    ("rate-100mbit", ("rate", "100mbit")),
    ("rate-1gbit", ("rate", "1gbit")),
    ("reorder-25pct", ("delay", "10ms", "2ms", "reorder", "25%", "50%")),
)


def copy(binaries, client, server, left, profile, payload_bytes, lanes, expected_mode):
    started = time.monotonic()
    output = run(binaries / "xs-rs", client, "-aW", "--no-auto-compress", f"--lanes={lanes}",
                 "--progress=json", "source/", "xsh:server/received/", prefix=ns(left), timeout=120)
    elapsed = time.monotonic() - started
    events = [json.loads(line) for line in output.stderr.splitlines()]
    transport = next(event["transport"] for event in events if event["type"] == "start")
    assert transport["data_transport"] == expected_mode and transport["lanes"] == lanes, transport
    assert transport["kex"] == "X25519MLKEM768", transport
    if expected_mode == "quic":
        assert transport["reason"] == "tcp_unavailable" and elapsed < 15, (elapsed, transport)
    subprocess.run([binaries / "xsum", "diff", client / "source", server / "received"], check=True, timeout=20)
    (server / "received" / "payload").unlink()
    print(json.dumps({
        "profile": profile,
        "bytes": payload_bytes,
        "elapsed_seconds": round(elapsed, 3),
        "mbps": round(payload_bytes * 8 / elapsed / 1_000_000, 2),
        "data_transport": transport["data_transport"],
        "reason": transport["reason"],
        "verified": True,
    }), flush=True)


def exercise(binaries, root, left, right):
    client, server = root / "client", root / "server"
    xshd = binaries / "xshd"
    port = 47820
    config(client, port, "192.0.2.1")
    config(server, port, "192.0.2.2")
    (client / "source").mkdir()
    payload_bytes = 8 << 20
    (client / "source" / "payload").write_bytes(os.urandom(payload_bytes))
    pair(xshd, client, server, ns(left), ns(right), port)

    with daemon(xshd, server, prefix=ns(right)):
        for profile, settings in PROFILES:
            for pid in (left, right):
                subprocess.run([*ns(pid), "tc", "qdisc", "replace", "dev", "xsh0", "root", "netem", *settings], check=True)
            copy(binaries, client, server, left, profile, payload_bytes, 0, "quic_control")
        for pid in (left, right):
            subprocess.run([*ns(pid), "tc", "qdisc", "del", "dev", "xsh0", "root"], check=True)
        block_tcp(left, reject=False)
        copy(binaries, client, server, left, "tcp-drop", payload_bytes, 3, "quic")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="xsh-netem-") as scratch, namespace() as left, namespace() as right:
        lan(left, right)
        exercise(args.binaries, Path(scratch), left, right)


if __name__ == "__main__":
    main()

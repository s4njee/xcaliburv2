#!/usr/bin/env python3
"""Check large QUIC packets, and paths that do not carry them. Needs root in a network namespace."""

import argparse
import hashlib
from pathlib import Path
import subprocess
import tempfile
import time

from lan import lan, namespace, ns, pair
from phase1 import config, daemon, environment, run

PORT = 47820
MIB = 1 << 20


def command(pid, *args):
    return subprocess.run([*ns(pid, mount=True), *args], check=True, capture_output=True, text=True).stdout


def received(pid):
    """Bytes and packets that arrived. Offloads are off, so these are packets as on a cable."""
    return [int(command(pid, "cat", f"/sys/class/net/xsh0/statistics/rx_{what}")) for what in ("bytes", "packets")]


def limit(pids, size):
    """Silently drop larger packets in both directions, as a router that sends no errors does."""
    for pid in pids:
        command(pid, "nft", "add table inet xsh_mtu; add chain inet xsh_mtu input "
                     "{ type filter hook input priority 0; }; flush chain inet xsh_mtu input; "
                     f"add rule inet xsh_mtu input meta length > {size} drop")


def transfer(binaries, client, pids, name, mib, shrink=None):
    xsh = binaries / "xsh"
    block = bytes(range(256)) * (MIB // 256)
    expected = hashlib.sha256(block * mib).hexdigest()
    script = f"python3 -c 'import sys; b = bytes(range(256)) * 4096\nfor _ in range({mib}): sys.stdout.buffer.write(b)'"
    before, started = received(pids[0]), time.monotonic()
    with subprocess.Popen([*ns(pids[0], mount=True), xsh, "server", script], stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, env=environment(xsh, client)) as process:
        digest = hashlib.sha256()
        digest.update(process.stdout.read(mib // 2 * MIB))
        if shrink:
            limit(pids, shrink)
        digest.update(process.stdout.read())
        errors = process.stderr.read()
    elapsed = time.monotonic() - started
    assert process.returncode == 0, errors
    assert digest.hexdigest() == expected, f"{name}: the data changed"
    assert b"lost the connection" not in errors, errors
    size, packets = (a - b for a, b in zip(received(pids[0]), before))
    average = size // packets
    print(f"{name}: {mib} MiB in {elapsed:.1f} s, {average} bytes per packet")
    return average


def exercise(binaries, root, left, right):
    pids = (left, right)
    client, server = root / "client", root / "server"
    config(client, PORT, "192.0.2.1")
    config(server, PORT, "192.0.2.2")
    for pid in pids:
        # /sys belongs to the namespace that mounted it, and xsh reads the interfaces there.
        command(pid, "mount", "-t", "sysfs", "sysfs", "/sys")
        command(pid, "ethtool", "-K", "xsh0", "gro", "off", "gso", "off", "tso", "off", "tx-udp-segmentation", "off")
    mtu = lambda pid, size: command(pid, "ip", "link", "set", "xsh0", "mtu", str(size))
    prefixes = [ns(pid, mount=True) for pid in pids]
    pair(binaries / "xshd", client, server, *prefixes, PORT)
    run(binaries / "xshd", server, "peers", "grant", "client", "login", prefix=prefixes[1])

    with daemon(binaries / "xshd", server, prefix=prefixes[1]):
        ordinary = transfer(binaries, client, pids, "Ordinary interfaces", 64)
        assert 1300 < ordinary <= 1514
    for pid in pids:
        mtu(pid, 9000)
    with daemon(binaries / "xshd", server, prefix=prefixes[1]):
        average = transfer(binaries, client, pids, "Jumbo interfaces", 256)
        assert average > 4000, "large packets were not used"
        average = transfer(binaries, client, pids, "A path that shrinks", 256, shrink=1500)
        average = transfer(binaries, client, pids, "Jumbo interfaces, smaller path", 64)
        assert 1200 < average <= 1514
        for pid in pids:
            command(pid, "nft", "delete", "table", "inet", "xsh_mtu")
        # This peer announces the default limit, as one without our iroh patch does.
        mtu(left, 1500)
        average = transfer(binaries, client, pids, "A peer that takes only ordinary packets", 64)
        assert 1300 < average <= 1514


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    with (tempfile.TemporaryDirectory(prefix="xsh-mtu-") as scratch, namespace(mount=True) as left,
          namespace(mount=True) as right):
        lan(left, right)
        exercise(args.binaries, Path(scratch), left, right)

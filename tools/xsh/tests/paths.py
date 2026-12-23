#!/usr/bin/env python3
"""Check that data takes the better of two links, whichever was dialed. Needs root in a network namespace."""

import argparse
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
    return {name: int(command(pid, "cat", f"/sys/class/net/{name}/statistics/rx_bytes")) for name in ("xsh0", "xsh1")}


def exercise(binaries, root, left, right):
    pids = (left, right)
    prefixes = [ns(pid, mount=True) for pid in pids]
    # The peers know each other on xsh0. The better link is xsh1. Virtual links all claim the same
    # speed, so here the better one is the one with large packets, and its answers take longer.
    subprocess.run(["ip", "link", "add", "xsh1", "mtu", "9000", "netns", str(left), "type", "veth",
                    "peer", "name", "xsh1", "mtu", "9000", "netns", str(right)], check=True)
    for pid, address in zip(pids, ("198.51.100.1", "198.51.100.2")):
        command(pid, "mount", "-t", "sysfs", "sysfs", "/sys")
        command(pid, "ip", "address", "add", f"{address}/30", "dev", "xsh1")
        command(pid, "ip", "link", "set", "xsh1", "up")
        command(pid, "tc", "qdisc", "add", "dev", "xsh1", "root", "netem", "delay", "1ms", "limit", "100000")
    client, server = root / "client", root / "server"
    for home in (client, server):
        config(home, PORT, "0.0.0.0")
    pair(binaries / "xshd", client, server, *prefixes, PORT)
    run(binaries / "xshd", server, "peers", "grant", "client", "login", prefix=prefixes[1])
    xsh = binaries / "xsh"

    def transfer(name):
        """How much of a transfer each link carried."""
        with subprocess.Popen([*prefixes[0], xsh, "server", "head -c 1M /dev/zero; read -r go; head -c 128M /dev/zero"],
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=environment(xsh, client)) as process:
            assert len(process.stdout.read(MIB)) == MIB
            # Time to find the better link. The rest starts only once the counters have been read.
            time.sleep(1)
            counts = received(left)
            process.stdin.write(b"go\n")
            process.stdin.close()
            assert len(process.stdout.read()) == 128 * MIB
        assert process.returncode == 0
        share = {link: (count - counts[link]) / MIB for link, count in received(left).items()}
        print(f"{name}: {share['xsh0']:.0f} MiB on the dialed link, {share['xsh1']:.0f} on the better one")
        return share

    with daemon(binaries / "xshd", server, prefix=prefixes[1]):
        for number in range(5):
            share = transfer(f"New connection {number + 1}")
            assert share["xsh1"] > 120 > 10 > share["xsh0"], share
        with daemon(binaries / "xshd", client, prefix=prefixes[0]):
            for number in range(3):
                share = transfer(f"Kept connection {number + 1}")
                assert share["xsh1"] > 120 > 10 > share["xsh0"], share
            for pid in pids:
                command(pid, "ip", "link", "set", "xsh1", "down")
            share = transfer("Without the better link")
            assert share["xsh0"] > 120, share
            for pid in pids:
                command(pid, "ip", "link", "set", "xsh1", "up")
            deadline = time.monotonic() + 90
            while transfer("With it again")["xsh1"] < 120:
                assert time.monotonic() < deadline, "the kept connection never returned to the better link"
                time.sleep(3)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    with (tempfile.TemporaryDirectory(prefix="xsh-paths-") as scratch, namespace(mount=True) as left,
          namespace(mount=True) as right):
        lan(left, right)
        exercise(args.binaries, Path(scratch), left, right)

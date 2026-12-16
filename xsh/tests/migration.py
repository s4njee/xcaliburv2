#!/usr/bin/env python3
"""Move one xsh client to a new IP while its transfer is running."""

import argparse
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import tempfile
import time

from failures import stop, wait_until
from lan import lan, namespace, ns, pair
from phase1 import config, daemon, daemon_status, environment


PORT = 47820
OLD = "192.0.2.1"
SERVER = "192.0.2.2"
NEW = "198.51.100.1"


def command(pid, *args, **options):
    return subprocess.run([*ns(pid), *args], check=True, **options)


def new_path(pid, name="new_path"):
    response = command(pid, "nft", "-j", "list", "counter", "ip", "xsh_move", name,
                       capture_output=True)
    return next(item["counter"]["bytes"] for item in json.loads(response.stdout)["nftables"]
                if "counter" in item)


def move_client(left, right):
    # Keep the server's advertised address reachable. New client sockets use the
    # replacement source address on this link, and the old address stops working.
    command(left, "ip", "address", "add", f"{NEW}/30", "dev", "xsh0")
    command(left, "ip", "route", "replace", f"{SERVER}/32", "dev", "xsh0", "src", NEW)
    command(right, "ip", "route", "replace", f"{NEW}/32", "dev", "xsh0", "src", SERVER)
    command(right, "nft", "-f", "-", text=True, input=f"""
table ip xsh_move {{
    counter new_path {{ }}
    counter new_tcp {{ }}
    chain input {{
        type filter hook input priority filter;
        ip saddr {OLD} drop
        ip saddr {NEW} udp dport {PORT} counter name new_path
        ip saddr {NEW} tcp dport {PORT} counter name new_tcp
    }}
    chain output {{
        type filter hook output priority filter;
        ip daddr {OLD} drop
        ip daddr {NEW} udp sport {PORT} counter name new_path
        ip daddr {NEW} tcp sport {PORT} counter name new_tcp
    }}
}}
""")
    command(left, "ip", "address", "del", f"{OLD}/30", "dev", "xsh0")


def exercise(binaries, root, left, right, lanes, pull, adaptive, reset, full):
    client, server = root / "client", root / "server"
    xs, xshd = binaries / "xs-rs", binaries / "xshd"
    config(client, PORT, OLD)
    config(server, PORT, SERVER)
    command(left, "ip", "route", "replace", "default", "dev", "xsh0")
    command(right, "ip", "route", "replace", "default", "dev", "xsh0")
    pair(xshd, client, server, ns(left), ns(right), PORT)
    fixed = lanes == 3
    source_home = server if pull else client
    if fixed:
        (source_home / "source").mkdir()
        sources = [source_home / "source" / f"payload-{i}" for i in range(6)]
    else:
        sources = [source_home / "payload"]
    for source in sources:
        with source.open("wb") as payload:
            size_mib = 2048 if full else 8 if fixed else 16
            for _ in range(size_mib):
                payload.write(os.urandom(1 << 20))
    dest = (client if pull else server) / "received"
    dest.mkdir()
    source_arg = "source/" if fixed else "payload"
    paths = (f"xsh:server/{source_arg}", "received/") if pull else (source_arg, "xsh:server/received/")
    options = ["-j3"] if adaptive else [f"--lanes={lanes}"]
    if fixed:
        options.append("-j6")
    rate = "100m" if full else "2m" if fixed else "1m"
    cutoff = (secrets.randbelow(1023) + 1) << 20 if full else 1 << 20
    if full:
        print(f"Will reset after the receiver writes at least {cutoff >> 20} MiB", flush=True)
    with daemon(xshd, server, prefix=ns(right)), tempfile.TemporaryFile() as log:
        with subprocess.Popen(
            [*ns(left), xs, "-aW", "--no-auto-compress", f"--bwlimit={rate}", *options,
             "--progress=json", *paths], cwd=client,
            env=environment(xs, client), stdout=subprocess.DEVNULL, stderr=log,
        ) as transfer:
            try:
                def writing():
                    assert transfer.poll() is None, "transfer exited before the network change"
                    return any(path.stat().st_size >= cutoff for path in dest.glob(".payload*.*"))

                wait_until(writing, 75 if full else 12, "the receiver did not reach the interruption point")
                if fixed:
                    def lanes_are_busy():
                        report = command(right, "ss", "-Htin", "state", "established", "sport", "=", f":{PORT}",
                                         capture_output=True, text=True).stdout
                        counter = "bytes_acked" if pull else "bytes_received"
                        counts = re.findall(rf"\b{counter}:(\d+)", report)
                        return sum(int(count) > 100_000 for count in counts) == lanes

                    wait_until(lanes_are_busy, 6, "not every fixed lane began carrying file data")
                assert not any((dest / source.name).exists() for source in sources), "the incomplete file was published"
                if reset:
                    def live_socket():
                        peers = command(right, "ss", "-Htn", "state", "established", "sport", "=", f":{PORT}",
                                        capture_output=True, text=True).stdout.splitlines()
                        return {row.split()[-1] for row in peers}

                    old_socket, = live_socket()
                    command(right, "ss", "-Ktn", "sport", "=", f":{PORT}", "dst", OLD,
                            capture_output=True, text=True)
                    moved = time.monotonic()
                    wait_until(lambda: bool(live_socket() - {old_socket}), 2, "the reset socket was not replaced")
                    redial = time.monotonic() - moved
                else:
                    move_client(left, right)
                moved = time.monotonic()
                if not reset and (lanes or adaptive):
                    expected = 1 if adaptive else lanes

                    def connected():
                        tcp = command(right, "ss", "-Htn", "state", "established", "sport", "=", f":{PORT}",
                                      capture_output=True).stdout.splitlines()
                        return sum(f"{NEW}:".encode() in row for row in tcp) >= expected

                    wait_until(connected, 8, "the TCP lanes never reconnected from the new IP")
                    redial = time.monotonic() - moved
                    print(f"{expected} TCP lanes connected from the new IP in {redial:.3f}s", flush=True)
                if not reset:
                    wait_until(lambda: new_path(right) > 0, 16, "no authenticated flow reached the new address")
                wait_until(lambda: transfer.poll() is not None, 180 if full else 45,
                           "copy did not finish after the interruption")
                log.seek(0)
                transcript = log.read()
                assert transfer.returncode == 0, (transcript[-4000:], (server / "daemon.log").read_text())
                events = list(map(json.loads, transcript.splitlines()))
                start = next(event["transport"] for event in events if event["type"] == "start")
                assert start["data_transport"] == ("tcp" if lanes or adaptive else "quic_control"), start
                assert start["adaptive"] == adaptive, start
                assert (server / "daemon.log").read_text().count(" RTT ") == 1, "QUIC was reconnected"
                for source in sources:
                    subprocess.run(["cmp", source, dest / source.name], check=True)
                snapshot = daemon_status(binaries / "xsh", server)
                measured = snapshot["bytes_out" if pull else "bytes_in"]
                size = sum(source.stat().st_size for source in sources)
                assert size <= measured < size + max(128 << 10, size // 512), (size, measured)
                if lanes or adaptive:
                    assert redial < 2, redial
                if reset:
                    print(f"Verified a byte-exact {('pull' if pull else 'push')} after a TCP reset, "
                          f"one QUIC connection and a replacement lane in {redial:.3f}s", flush=True)
                else:
                    data_bytes = new_path(right, "new_tcp" if lanes or adaptive else "new_path")
                    assert data_bytes > sum(source.stat().st_size for source in sources) // 2, data_bytes
                    print(f"Verified {start['data_transport']} {'pull' if pull else 'push'} after {OLD} became {NEW}, "
                          f"with {data_bytes} bytes on the new path and one QUIC connection", flush=True)
            except Exception:
                log.seek(0)
                print(log.read().decode(errors="replace")[-3000:], flush=True)
                print((server / "daemon.log").read_text(), flush=True)
                print(command(right, "ss", "-Htn", "sport", "=", f":{PORT}",
                              capture_output=True, text=True).stdout, flush=True)
                raise
            finally:
                stop(transfer)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=lambda value: Path(value).resolve())
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--lanes", type=int, choices=(0, 3), default=0)
    mode.add_argument("--adaptive", action="store_true")
    mode.add_argument("--reset", action="store_true", help="reset one TCP lane without changing addresses")
    parser.add_argument("--full", action="store_true", help="reset at a random point in a 2 GiB transfer")
    parser.add_argument("--scratch", type=Path, help="temporary disk filesystem for the transfer")
    parser.add_argument("--pull", action="store_true")
    args = parser.parse_args()
    if args.full and (not args.reset or args.scratch is None):
        parser.error("--full requires --reset and --scratch")
    with tempfile.TemporaryDirectory(prefix="xsh-migration-", dir=args.scratch) as scratch, namespace() as left, namespace() as right:
        lan(left, right)
        exercise(args.binaries, Path(scratch), left, right, 1 if args.reset else args.lanes,
                 args.pull, args.adaptive, args.reset, args.full)


if __name__ == "__main__":
    main()

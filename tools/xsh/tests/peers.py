#!/usr/bin/env python3
"""Verify paired-peer observations on an isolated loopback network."""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import socket
import tempfile
import time

from phase1 import config, daemon, listeners, run


def identity(xshd, home):
    return json.loads(run(xshd, home, "identity", "--json").stdout)


def peers(xsh, home, *options):
    rows = json.loads(run(xsh, home, "peers", "--json", *options).stdout)
    return {row["name"]: row for row in rows}


def exercise(binaries, previous, root):
    xsh, xshd = binaries / "xsh", binaries / "xshd"
    client = root / "client"
    config(client, 0)
    client_key = identity(xshd, client)
    fixture = [("remote", xshd)]
    if previous is not None:
        fixture.append(("legacy", previous / "xshd"))

    with ExitStack() as stack:
        for number in range(3):
            silent = stack.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM))
            silent.bind(("127.0.0.1", 0))
            name = f"silent{number}"
            home = root / name
            port = silent.getsockname()[1]
            config(home, port)
            run(xshd, client, "peers", "add", name, identity(xshd, home)["key"],
                "--address", f"127.0.0.1:{port}")

        targets = {}
        for name, program in fixture:
            port, sockets = stack.enter_context(listeners(True))
            home = root / name
            config(home, port)
            public = identity(program, home)
            run(program, home, "peers", "add", "client", client_key["key"], "--role", "guest")
            addresses = () if name == "remote" else ("--address", f"127.0.0.1:{port}")
            run(xshd, client, "peers", "add", name, public["key"], "--role", "guest", *addresses)
            targets[name] = (home, program, sockets, public)
            if name == "remote":
                (client / ".config/xcalibur/hosts.toml").write_text(
                    f'[[host]]\nname = "remote"\naddress = "127.0.0.1"\nport = {port}\n')

        initial = peers(xsh, client)
        assert len(initial) == 3 + len(targets) and all(row["reachable"] is None for row in initial.values())
        assert all(row["last_seen_unix_secs"] is None for row in initial.values())
        assert initial["remote"]["role"] == "guest"

        with ExitStack() as running:
            for home, program, sockets, _ in targets.values():
                running.enter_context(daemon(program, home, sockets))
            fleet = {row["name"]: row for row in json.loads(run(xsh, client, "fleet", "--json").stdout)}
            assert fleet["remote"]["reachable"] and fleet["remote"]["uptime_secs"] < 60, fleet
            assert fleet["remote"]["protocol_version"] == 2 and not fleet["remote"]["older_protocol"], fleet
            assert fleet["silent0"]["reachable"] is False and fleet["silent0"]["last_error"], fleet
            if "legacy" in fleet:
                assert fleet["legacy"]["reachable"] and fleet["legacy"]["older_protocol"], fleet
            started = time.monotonic()
            checked = peers(xsh, client, "--probe")
            elapsed = time.monotonic() - started
            assert elapsed < 12, ("three silent peers were not probed in parallel", elapsed)
            assert len(checked) == len(initial)
            for number in range(3):
                row = checked[f"silent{number}"]
                assert row["reachable"] is False and row["error"] and row["last_seen_unix_secs"] is None, row
            for name, (home, program, _, public) in targets.items():
                row = checked[name]
                assert row["reachable"] is True and row["path"] == "direct", row
                assert row["fingerprint"] == public["fingerprint"] and row["last_seen_unix_secs"] > 0, row
                version = run(program, home, "--version").stdout.decode().split()[-1]
                assert row["version"] == (None if name == "legacy" else version), row

        remembered = peers(xsh, client)["remote"]
        assert remembered["reachable"] is None and remembered["last_seen_unix_secs"] == checked["remote"]["last_seen_unix_secs"]
        assert remembered["version"] == checked["remote"]["version"], remembered

        home, program, sockets, _ = targets["remote"]
        with daemon(program, home, sockets):
            inbound = peers(xsh, home)["client"]
            assert inbound["fingerprint"] == client_key["fingerprint"] and inbound["role"] == "guest", inbound
            assert inbound["reachable"] is None and inbound["last_seen_unix_secs"] > 0 and inbound["path"] == "direct", inbound
        print(f"Verified {len(checked)} paired rows, parallel timeouts in {elapsed:.3f}s, and observations across restart")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=lambda value: Path(value).resolve())
    parser.add_argument("--previous-binaries", type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="xsh-peers-") as scratch:
        exercise(args.binaries, args.previous_binaries, Path(scratch))

#!/usr/bin/env python3
"""Move a laptop to a new address in the middle of a shell. Needs root in a network namespace."""

import argparse
import re
from pathlib import Path
import tempfile
import time

from lan import lan, namespace, ns, pair
from migration import OLD, PORT, SERVER, command, move_client, new_path
from phase1 import config, daemon, environment, run
from shell import Terminal


def exercise(binaries, root, left, right):
    xsh, xshd = binaries / "xsh", binaries / "xshd"
    client, server = root / "client", root / "server"
    config(client, PORT, OLD)
    config(server, PORT, SERVER)
    command(left, "ip", "route", "replace", "default", "dev", "xsh0")
    command(right, "ip", "route", "replace", "default", "dev", "xsh0")
    pair(xshd, client, server, ns(left), ns(right), PORT)
    run(xshd, server, "peers", "grant", "client", "login")
    (server / ".bash_profile").write_text("unset PROMPT_COMMAND PS0\nPS1='READY> '\n")
    (server / ".profile").write_text("PS1='READY> '\n")
    with daemon(xshd, server, prefix=ns(right)):
        term = Terminal([*ns(left), xsh, "server"], environment(xsh, client) | {"TERM": "xterm"})
        term.expect(rb"READY> ")
        term.type("stty -echo; i=0; while [ $i -lt 1000 ]; do i=$((i+1)); echo line-$i; sleep .02; done; echo counted\r")
        before = term.expect(rb"(.*line-50\r)")[1]
        move_client(left, right)
        started = time.monotonic()
        after = term.expect(rb"(.*)counted\r", timeout=60)[1]
        lines = [int(number) for number in re.findall(rb"line-(\d+)\r", before + after)]
        assert lines == list(range(1, 1001)), lines
        assert new_path(right) > 0, "nothing came from the new address"
        migrated = b"lost the connection" not in after
        term.type("exit 2\r")
        assert term.finish() == 2
        how = "on the same connection" if migrated else "after a reconnect"
        print(f"Verified a shell across an address change {how}, with no line lost, "
              f"in {time.monotonic() - started:.1f}s")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="xsh-move-") as scratch, namespace() as left, namespace() as right:
        lan(left, right)
        exercise(args.binaries, Path(scratch), left, right)

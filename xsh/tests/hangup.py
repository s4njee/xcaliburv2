#!/usr/bin/env python3
"""Check that copies which succeed are recorded so, on a server too busy to keep up with its clients."""

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import tempfile
import time

from peers import identity
from phase1 import config, daemon, run

COPIES = 200


def exercise(binaries, root):
    client, server = root / "client", root / "server"
    config(client, 47830)
    config(server, 47831)
    xshd = binaries / "xshd"
    run(xshd, client, "peers", "add", "server", identity(xshd, server)["key"], "--address", "127.0.0.1:47831")
    run(xshd, server, "peers", "add", "client", identity(xshd, client)["key"], "--address", "127.0.0.1:47830")
    (client / "file").write_bytes(b"x")

    def records():
        rows = [json.loads(line) for path in server.rglob("audit*") if path.is_file() for line in path.read_text().splitlines()]
        return Counter(row["event"] for row in rows
                       if row.get("service", "").startswith("xs.") and "probe" not in row["service"])

    # The clients hang up long before such a daemon gets to write its records.
    with daemon(xshd, server, prefix=("chrt", "--idle", "0", "taskset", "--cpu-list", "0,1")):
        with ThreadPoolExecutor(24) as pool:
            list(pool.map(lambda number: run(binaries / "xs-rs", client, "-aW", "file", f"xsh:server/copy-{number}",
                                             timeout=120), range(COPIES)))
        deadline = time.monotonic() + 30
        while sum(records().values()) < COPIES and time.monotonic() < deadline:
            time.sleep(.1)
        assert records() == {"end": COPIES}, records()
    print(f"Verified the records of {COPIES} copies whose clients hung up at once")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="xsh-hangup-") as scratch:
        exercise(args.binaries, Path(scratch))

#!/usr/bin/env python3
"""Verify the authorized host-stats stream and its shared cadence."""

import argparse
from contextlib import ExitStack, contextmanager
import json
from pathlib import Path
import select
import subprocess
import tempfile
import time

from phase1 import config, daemon, environment, listeners, run


@contextmanager
def subscription(xsh, home, count=None):
    options = [] if count is None else ["--count", str(count)]
    with subprocess.Popen(
        [xsh, "stats", "server", *options], cwd=home, env=environment(xsh, home),
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, bufsize=0,
    ) as child:
        try:
            yield child
        finally:
            if child.poll() is None:
                child.kill()
                child.wait()


def read_sample(child):
    assert select.select([child.stdout], [], [], 8)[0], "stats stream stalled"
    line = child.stdout.readline()
    assert line, child.stderr.read()
    return json.loads(line)


def exercise(binaries, root):
    xsh, xshd = binaries / "xsh", binaries / "xshd"
    with listeners(True) as (port, sockets):
        server = root / "server"
        config(server, port)
        pin = json.loads(run(xshd, server, "identity", "--json").stdout)["key"]
        server_config = server / ".config/xcalibur/xsh.toml"
        for name in ("owner", "permitted", "guest", "stranger"):
            home = root / name
            config(home, port)
            key = json.loads(run(xshd, home, "identity", "--json").stdout)["key"]
            run(xshd, home, "peers", "add", "server", pin, "--address", f"127.0.0.1:{port}")
            if name == "stranger":
                continue
            role = "owner" if name == "owner" else "guest"
            with server_config.open("a") as output:
                output.write(f'\n[peers.{name}]\nkey = "{key}"\nrole = "{role}"\n')
                if name == "permitted":
                    output.write('grants = ["stats"]\n')

        with daemon(xshd, server, sockets):
            refused = run(xsh, root / "guest", "stats", "server", "--count", "1", ok=False)
            assert b"requires the stats grant" in refused.stderr and not refused.stdout, refused
            stranger = run(xsh, root / "stranger", "stats", "server", "--count", "1", ok=False)
            assert b"refused" in stranger.stderr and not stranger.stdout, stranger

            with ExitStack() as active:
                owner = active.enter_context(subscription(xsh, root / "owner", 3))
                permitted = active.enter_context(subscription(xsh, root / "permitted", 3))
                owner_samples, moments = [], []
                for _ in range(3):
                    owner_samples.append(read_sample(owner))
                    moments.append(time.monotonic())
                intervals = [end - start for start, end in zip(moments, moments[1:])]
                assert all(.7 <= gap <= 3.5 for gap in intervals), intervals
                assert owner.wait(timeout=5) == 0, owner.stderr.read()
                stdout, stderr = permitted.communicate(timeout=6)
                assert permitted.returncode == 0, stderr
                guest_samples = list(map(json.loads, stdout.splitlines()))
                assert len(guest_samples) == 3 and sum(sample in owner_samples for sample in guest_samples) >= 2
                for sample in owner_samples:
                    host = sample["host"]
                    assert host["cpus"] and all(0 <= value <= 100 for value in host["cpus"]), host
                    assert 0 < host["mem_available"] <= host["mem_total"], host
                    assert all(host[key] >= 0 for key in ("net_rx", "net_tx", "disk_read", "disk_write")), host
                    assert isinstance(sample["gpus"], list), sample

            with subscription(xsh, root / "owner") as active:
                read_sample(active)
                active.terminate()
                assert active.wait(timeout=2) == 0, active.stderr.read()
                deadline = time.monotonic() + 2
                while True:
                    status = json.loads(run(xsh, server, "status", "--json").stdout)
                    if not status["services"].get("stats"):
                        break
                    assert time.monotonic() < deadline, status
                    time.sleep(.05)

            with subscription(xsh, root / "permitted") as active:
                read_sample(active)
                status = json.loads(run(xsh, server, "status", "--json").stdout)
                assert status["services"].get("stats") == 1 and status["bytes_out"] > 0, status
                started = time.monotonic()
                run(xshd, server, "peers", "remove", "permitted")
                assert active.wait(timeout=2) != 0
                assert time.monotonic() - started < 2

    print(f"Verified owner and granted guest samples, shared {intervals[0]:.3f}s cadence, refusals, shutdown and live revocation")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="xsh-stats-") as scratch:
        exercise(args.binaries, Path(scratch))

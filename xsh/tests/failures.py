#!/usr/bin/env python3
"""Check that a failing transfer leaves no incomplete file behind."""

import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from lan import block_tcp, lan, namespace, ns, pair
from phase1 import config, daemon, environment, run


def wait_until(predicate, seconds, message):
    deadline = time.monotonic() + seconds
    while not predicate():
        if time.monotonic() >= deadline:
            raise AssertionError(message)
        time.sleep(.02)


def stop(transfer):
    if transfer.poll() is None:
        transfer.terminate()
        try:
            transfer.wait(timeout=5)
        except subprocess.TimeoutExpired:
            transfer.kill()
            transfer.wait()


def revoke(binaries, client, server, left, right, mode, lanes):
    xs, xshd = binaries / "xs-rs", binaries / "xshd"
    dest = server / f"revoked-{mode}"
    dest.mkdir()
    with subprocess.Popen(
        [*ns(left), xs, "-aW", "--no-auto-compress", "--bwlimit=1m", f"--lanes={lanes}",
         "--progress=json", "source/", f"xsh:server/{dest.name}/"],
        cwd=client, env=environment(xs, client), stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
    ) as transfer:
        try:
            def writing():
                assert transfer.poll() is None, "transfer exited before revocation"
                return any(path.stat().st_size > 0 for path in dest.glob(".payload.*"))

            wait_until(writing, 15, "the receiver did not begin writing")
            started = time.monotonic()
            run(xshd, server, "peers", "remove", "client", prefix=ns(right), timeout=1)
            assert transfer.wait(timeout=max(0, 1 - (time.monotonic() - started))) != 0
            elapsed = time.monotonic() - started
            assert elapsed < 1, elapsed
            events = [json.loads(line) for line in transfer.stderr if line.startswith(b"{")]
            transport = next(event["transport"] for event in events if event["type"] == "start")
            assert transport["data_transport"] == mode and transport["lanes"] == lanes, transport
            wait_until(lambda: not list(dest.iterdir()), 3, f"files left after revocation: {list(dest.iterdir())}")
            print(f"Verified {mode} revocation during a write in {elapsed:.3f}s", flush=True)
        finally:
            stop(transfer)


def full_disk(xs, client, server, left):
    dest = server / "full-disk"
    dest.mkdir()
    subprocess.run(["mount", "-t", "tmpfs", "-o", "size=1M", "tmpfs", dest], check=True)
    try:
        result = run(
            xs, client, "-aW", "--lanes=3", "--progress=json", "source/", "xsh:server/full-disk/",
            ok=False, prefix=ns(left),
        )
        assert result.returncode == 11, result
        events = [json.loads(line) for line in result.stderr.splitlines() if line.startswith(b"{")]
        transport = next(event["transport"] for event in events if event["type"] == "start")
        assert transport["data_transport"] == "tcp" and transport["lanes"] == 3, transport
        wait_until(lambda: not list(dest.iterdir()), 3, f"files left after ENOSPC: {list(dest.iterdir())}")
        print("Verified TCP lane transfer exits 11 on ENOSPC and cleans up", flush=True)
    finally:
        subprocess.run(["umount", dest], check=True)


def dead_peer(xs, client, server, left):
    source = client / "slow-source"
    source.mkdir()
    with (source / "payload").open("wb") as payload:
        for _ in range(32):
            payload.write(os.urandom(1 << 20))

    with ExitStack() as cleanup:
        transfers = []
        for mode, lanes in (("quic_control", 0), ("tcp", 3)):
            dest = server / f"dead-peer-{mode}"
            dest.mkdir()
            stderr = cleanup.enter_context(tempfile.TemporaryFile())
            copy = cleanup.enter_context(subprocess.Popen(
                [*ns(left), xs, "-aW", "--no-auto-compress", "--bwlimit=1m", f"--lanes={lanes}",
                 "--progress=json", "slow-source/", f"xsh:server/{dest.name}/"],
                cwd=client, env=environment(xs, client), stdout=subprocess.DEVNULL, stderr=stderr,
            ))
            cleanup.callback(stop, copy)
            transfers.append((copy, stderr, dest, mode, lanes))

        def writing():
            for copy, stderr, _, mode, _ in transfers:
                status = copy.poll()
                if status is not None:
                    stderr.seek(0)
                    raise AssertionError((mode, status, stderr.read(), (server / "daemon.log").read_text()))
            return all(any(path.stat().st_size > 0 for path in dest.glob(".payload.*"))
                       for _, _, dest, _, _ in transfers)

        wait_until(writing, 15, "the receiver did not begin writing both transfers")
        nft = [*ns(left), "nft"]
        table = ["table", "inet", "xsh_dead_peer"]
        subprocess.run([*nft, "add", *table], check=True)
        cleanup.callback(subprocess.run, [*nft, "delete", *table], check=True)
        # Drop QUIC in both directions while leaving the TCP lanes connected.
        for hook in ("input", "output"):
            subprocess.run([*nft, "add", "chain", "inet", "xsh_dead_peer",
                            f"{hook} {{ type filter hook {hook} priority 0; policy accept; }}"], check=True)
            subprocess.run([*nft, "add", "rule", "inet", "xsh_dead_peer", hook, "meta", "l4proto", "udp", "drop"],
                           check=True)
        started = time.monotonic()
        for copy, stderr, dest, mode, lanes in transfers:
            status = copy.wait(timeout=max(0, 15 - (time.monotonic() - started)))
            elapsed = time.monotonic() - started
            assert elapsed < 15, elapsed
            stderr.seek(0)
            transcript = stderr.read()
            assert status == 30, (mode, status, transcript[-4000:])
            events = list(map(json.loads, transcript.splitlines()))
            transport = next(event["transport"] for event in events if event["type"] == "start")
            assert transport["data_transport"] == mode and transport["lanes"] == lanes, transport
            done = next(event for event in events if event["type"] == "done")
            assert done["exit_code"] == 30 and not done["success"], done
            wait_until(lambda: not list(dest.iterdir()), max(0, 15 - (time.monotonic() - started)),
                       f"files left after timeout: {list(dest.iterdir())}")
            print(f"Verified {mode} exit 30 in {elapsed:.3f}s after control packets stopped", flush=True)


def bandwidth_limit(xs, client, server, left, mode):
    source = client / f"paced-{mode}"
    source.mkdir()
    files = {str(i): os.urandom(1 << 20) for i in range(3)}
    for name, data in files.items():
        (source / name).write_bytes(data)
    for paths, destination in (
        ((f"{source.name}/", f"xsh:server/{source.name}/"), server / source.name),
        ((f"xsh:server/{source.name}/", f"{source.name}-pull/"), client / f"{source.name}-pull"),
    ):
        copy = run(xs, client, "-aW", "--no-auto-compress", "--bwlimit=1m", "--lanes=3", "--progress=json",
                   *paths, prefix=ns(left))
        events = list(map(json.loads, copy.stderr.splitlines()))
        transport = next(event["transport"] for event in events if event["type"] == "start")
        assert transport["data_transport"] == mode and transport["lanes"] == 3, transport
        start = next(event["elapsed_ms"] for event in events if event["type"] == "progress")
        end = next(event["elapsed_ms"] for event in events if event["type"] == "done")
        elapsed = (end - start) / 1000
        assert elapsed >= 2.9, elapsed
        assert all((destination / name).read_bytes() == data for name, data in files.items())
        print(f"Verified {mode} bandwidth limit for {destination.name} in {elapsed:.3f}s", flush=True)


def exercise(binaries, root, left, right):
    client, server = root / "client", root / "server"
    xshd = binaries / "xshd"
    port = 47820
    config(client, port, "192.0.2.1")
    config(server, port, "192.0.2.2")
    (client / "source").mkdir()
    (client / "source" / "payload").write_bytes(os.urandom(8 << 20))
    for mode, lanes in (("quic_control", 0), ("tcp", 3), ("quic", 3)):
        pair(xshd, client, server, ns(left), ns(right), port)
        if mode == "quic":
            block_tcp(left, reject=True)
        with daemon(xshd, server, prefix=ns(right)):
            if mode == "tcp":
                full_disk(binaries / "xs-rs", client, server, left)
                dead_peer(binaries / "xs-rs", client, server, left)
            if lanes:
                bandwidth_limit(binaries / "xs-rs", client, server, left, mode)
            revoke(binaries, client, server, left, right, mode, lanes)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="xsh-failures-") as scratch, namespace() as left, namespace() as right:
        lan(left, right)
        exercise(args.binaries, Path(scratch), left, right)


if __name__ == "__main__":
    main()

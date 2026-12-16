#!/usr/bin/env python3
"""Run the randomized xsh fault matrix against an ordinary directory mirror."""

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from contextlib import ExitStack
import ctypes
import json
import os
from pathlib import Path
import random
import secrets
import signal
import struct
import subprocess
import tempfile
import time

from lan import lan, namespace, ns, pair
from migration import NEW, OLD, PORT, SERVER, command, move_client
from phase1 import config, daemon, environment


MIB = 1 << 20
CASES = ("sender-killed", "receiver-killed", "tcp-reset", "quic-dropped", "address-changed")
LIVE_RETRIES = ("tcp-reset", "address-changed")
PAYLOAD = "payload"


class Publication:
    """Use inotify so a briefly published partial file cannot escape a stat poll."""

    MODIFY = 0x0002
    MOVED_FROM = 0x0040
    MOVED_TO = 0x0080
    CREATE = 0x0100
    DELETE = 0x0200
    OVERFLOW = 0x4000
    EVENT = struct.Struct("iIII")

    def __init__(self, dest):
        libc = ctypes.CDLL(None, use_errno=True)
        self.fd = libc.inotify_init1(os.O_CLOEXEC | os.O_NONBLOCK)
        if self.fd < 0:
            error = ctypes.get_errno()
            raise OSError(error, os.strerror(error))
        mask = self.MODIFY | self.MOVED_FROM | self.MOVED_TO | self.CREATE | self.DELETE
        if libc.inotify_add_watch(self.fd, os.fsencode(dest), mask) < 0:
            error = ctypes.get_errno()
            os.close(self.fd)
            raise OSError(error, os.strerror(error))
        self.dest = dest / PAYLOAD
        self.count = 0

    def close(self):
        os.close(self.fd)

    def check(self, size):
        while True:
            try:
                events = os.read(self.fd, 64 << 10)
            except BlockingIOError:
                break
            for at, mask, name in self.events(events):
                assert not mask & self.OVERFLOW, "lost publication events"
                if name != os.fsencode(PAYLOAD):
                    continue
                assert mask == self.MOVED_TO, ("the final filename was changed outside atomic publication", at, mask)
                self.count += 1
                assert self.count == 1, "the payload was published more than once"
        if self.count:
            assert self.dest.stat().st_size == size, "a partial payload was published"
        else:
            # The kernel may just have queued the rename after the last read.
            # Check the length now and consume its event on the next poll.
            try:
                length = self.dest.stat().st_size
            except FileNotFoundError:
                return
            assert length == size, ("a partial payload was published", length)

    def events(self, data):
        offset = 0
        while offset < len(data):
            watch, mask, _, length = self.EVENT.unpack_from(data, offset)
            offset += self.EVENT.size
            name = data[offset:offset + length].split(bytes(1), 1)[0]
            offset += length
            yield watch, mask, name


def watch_until(predicate, publication, size, seconds, message):
    deadline = time.monotonic() + seconds
    while True:
        publication.check(size)
        if predicate():
            return
        if time.monotonic() >= deadline:
            raise AssertionError(message)
        time.sleep(.025)


def staged_bytes(dest):
    largest = 0
    for name in dest.glob(f".{PAYLOAD}.*"):
        try:
            allocated = name.stat().st_blocks * 512
        except FileNotFoundError:
            continue
        largest = max(largest, allocated)
    return largest


def sockets(pid):
    output = command(pid, "ss", "-Htn", "state", "established", "sport", "=", f":{PORT}",
                     capture_output=True, text=True).stdout
    return {line.split()[-1] for line in output.splitlines()}


def drop_quic(pid):
    command(pid, "nft", "-f", "-", text=True, input="""
table inet xsh_retry {
    chain input {
        type filter hook input priority filter;
        meta l4proto udp drop
    }
    chain output {
        type filter hook output priority filter;
        meta l4proto udp drop
    }
}
""")


def start_copy(stack, binaries, client, left, paths, paced, log):
    options = ["-aW", "--delete", "--no-auto-compress", "--lanes=1", "--progress=json"]
    if paced:
        options.append("--bwlimit=160m")
    process = stack.enter_context(subprocess.Popen(
        [*ns(left), binaries / "xs-rs", *options, *paths], cwd=client,
        env=environment(binaries / "xs-rs", client), stdout=subprocess.DEVNULL,
        stderr=log, start_new_session=True,
    ))

    def clean():
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGTERM)
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()

    stack.callback(clean)
    return process


def transport(log):
    log.seek(0)
    events = [json.loads(line) for line in log if line.startswith(b"{")]
    return next(event["transport"] for event in events if event["type"] == "start")


def verify(source, dest):
    assert {item.name for item in dest.iterdir()} == {PAYLOAD, "empty"}, list(dest.iterdir())
    assert (dest / "empty").is_dir() and not list((dest / "empty").iterdir())
    original, received = source.stat(), (dest / PAYLOAD).stat()
    assert (original.st_mode, original.st_size, original.st_mtime_ns) == (
        received.st_mode, received.st_size, received.st_mtime_ns,
    )
    with source.open("rb") as expected, (dest / PAYLOAD).open("rb") as actual:
        while block := expected.read(4 * MIB):
            assert actual.read(len(block)) == block, f"payload differs at offset {expected.tell() - len(block)}"


def trial(binaries, root, corpus, case, number, cutoff, size):
    started = time.monotonic()
    killed = case in ("sender-killed", "receiver-killed")
    pull = case == "sender-killed"
    with ExitStack() as fixture:
        directory = Path(fixture.enter_context(tempfile.TemporaryDirectory(prefix=f"{case}-{number}-", dir=root)))
        left, right = (fixture.enter_context(namespace()) for _ in range(2))
        lan(left, right)
        for pid in (left, right):
            command(pid, "ip", "route", "replace", "default", "dev", "xsh0")
        client, server = directory / "client", directory / "server"
        config(client, PORT, OLD)
        config(server, PORT, SERVER)
        pair(binaries / "xshd", client, server, ns(left), ns(right), PORT)
        source = (server if pull else client) / "source"
        dest = (client if pull else server) / "received"
        dest.mkdir()
        source.mkdir()
        (source / "empty").mkdir()
        os.link(corpus, source / PAYLOAD)
        paths = ("xsh:server/source/", "received/") if pull else ("source/", "xsh:server/received/")
        publication = Publication(dest)
        fixture.callback(publication.close)
        first_log = fixture.enter_context(tempfile.TemporaryFile())
        retry_log = fixture.enter_context(tempfile.TemporaryFile())

        try:
            with daemon(binaries / "xshd", server, prefix=ns(right), allow_killed=killed) as peer, ExitStack() as attempt:
                first = start_copy(attempt, binaries, client, left, paths, True, first_log)

                def at_cutoff():
                    assert first.poll() is None, "first transfer exited before its planned fault"
                    return staged_bytes(dest) >= cutoff

                watch_until(at_cutoff, publication, size, 120, "receiver did not reach the planned fault")
                interrupted_at = staged_bytes(dest)
                assert cutoff <= interrupted_at < size, interrupted_at
                assert publication.count == 0 and not (dest / PAYLOAD).exists()
                fault_at = time.monotonic()
                recovery = None
                if killed:
                    peer.kill()
                    assert peer.wait(timeout=5) == -signal.SIGKILL
                elif case == "tcp-reset":
                    old, = sockets(right)
                    command(right, "ss", "-Ktn", "sport", "=", f":{PORT}", "dst", OLD, capture_output=True)
                    watch_until(lambda: bool(sockets(right) - {old}), publication, size, 2,
                                "reset TCP lane was not replaced")
                    recovery = time.monotonic() - fault_at
                elif case == "quic-dropped":
                    drop_quic(left)
                    attempt.callback(command, left, "nft", "delete", "table", "inet", "xsh_retry")
                elif case == "address-changed":
                    move_client(left, right)
                    watch_until(lambda: any(peer.startswith(f"{NEW}:") for peer in sockets(right)), publication,
                                size, 2, "address change did not replace the TCP lane")
                    recovery = time.monotonic() - fault_at

                watch_until(lambda: first.poll() is not None, publication, size, 180, "first transfer stalled")
                initial_status = first.returncode
                assert transport(first_log)["data_transport"] == "tcp"
                if case in LIVE_RETRIES:
                    assert initial_status == 0, "live retry failed"
                    assert publication.count == 1
                    assert (server / "daemon.log").read_text().count(" RTT ") == 1, "QUIC reconnected"
                else:
                    assert initial_status != 0, "fault did not interrupt the transfer"
                    if case == "quic-dropped":
                        assert initial_status == 30, initial_status
                        assert time.monotonic() - fault_at < 17, "dead-peer detection was late"

            leftovers = sorted(path.name for path in dest.iterdir() if path.name.startswith("."))
            # Retry the same mirror with the original paths and an unthrottled link.
            # --delete is active in both attempts, including during crash recovery.
            with daemon(binaries / "xshd", server, prefix=ns(right)), ExitStack() as attempt:
                retry = start_copy(attempt, binaries, client, left, paths, False, retry_log)
                watch_until(lambda: retry.poll() is not None, publication, size, 180, "retry stalled")
                assert retry.returncode == 0, retry.returncode
                assert transport(retry_log)["data_transport"] == "tcp"
            publication.check(size)
            assert publication.count == 1, publication.count
            verify(corpus, dest)
        except Exception as error:
            details = []
            for label, log in (("first", first_log), ("retry", retry_log)):
                log.seek(0)
                details.append(f"{label}: {log.read()[-3000:].decode(errors='replace')}")
            daemon_log = server / "daemon.log"
            if daemon_log.exists():
                details.append(daemon_log.read_text(errors="replace"))
            raise AssertionError(f"{case} run {number}: {error}\n" + "\n".join(details)) from error

        return {
            "case": case, "run": number, "bytes": size, "cutoff": cutoff, "interrupted_at": interrupted_at,
            "initial_status": initial_status, "retry_status": 0,
            "redial_ms": None if recovery is None else round(1000 * recovery),
            "hidden_files_before_retry": len(leftovers), "publications": publication.count,
            "verified": True, "seconds": round(time.monotonic() - started, 3),
        }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=lambda value: Path(value).resolve())
    parser.add_argument("--scratch", required=True, type=lambda value: Path(value).resolve())
    parser.add_argument("--repeats", type=int, default=20)
    parser.add_argument("--skip-runs", type=int, default=0, help="skip this many repetitions per case")
    parser.add_argument("--mib", type=int, default=2048)
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--seed", type=int)
    parser.add_argument("--case", action="append", choices=CASES)
    args = parser.parse_args()
    if args.repeats < 1 or args.jobs < 1 or args.mib < 8:
        parser.error("require positive repeats/jobs and at least 8 MiB per transfer")
    if not 0 <= args.skip_runs < args.repeats:
        parser.error("--skip-runs must be non-negative and less than --repeats")
    cases = tuple(dict.fromkeys(args.case or CASES))
    seed = secrets.randbits(64) if args.seed is None else args.seed
    rng = random.Random(seed)
    size = args.mib * MIB
    print(json.dumps({"seed": seed, "bytes": size, "cases": cases, "repeats": args.repeats,
                      "skipped_repeats": args.skip_runs}), flush=True)
    jobs = []
    for number in range(1, args.repeats + 1):
        for case in CASES:
            cutoff = rng.randrange(size // 4, size * 3 // 4)
            if number > args.skip_runs and case in cases:
                jobs.append((case, number, cutoff))

    with tempfile.TemporaryDirectory(prefix="xsh-retries-", dir=args.scratch) as temp:
        root = Path(temp)
        corpus = root / "corpus"
        with corpus.open("wb") as payload:
            for _ in range(args.mib):
                payload.write(os.urandom(MIB))
        with ThreadPoolExecutor(max_workers=args.jobs) as workers:
            runs = {workers.submit(trial, args.binaries, root, corpus, case, number, cutoff, size):
                    (case, number, cutoff) for case, number, cutoff in jobs}
            passed = 0
            for run in as_completed(runs):
                try:
                    print(json.dumps(run.result()), flush=True)
                    passed += 1
                except Exception as error:
                    case, number, cutoff = runs[run]
                    print(json.dumps({"case": case, "run": number, "cutoff": cutoff,
                                      "verified": False, "error": str(error)}), flush=True)
        print(json.dumps({"passed": passed, "failed": len(jobs) - passed}), flush=True)
        if passed != len(jobs):
            raise SystemExit(1)


if __name__ == "__main__":
    main()

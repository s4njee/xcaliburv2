#!/usr/bin/env python3
"""Exercise the local management channel and play a paired fake server's test game."""

import argparse
import json
import queue
import runpy
import subprocess
import tempfile
import threading
import time
from pathlib import Path


sources = runpy.run_path(str(Path(__file__).resolve().parents[2] / "spikes/session-process/verify.py"))
Fixture, Pipe, child = (sources[name] for name in ("Fixture", "Pipe", "child"))


class Events:
    def __init__(self, process):
        self.records = queue.Queue()

        def read():
            for line in process.stdout:
                self.records.put(json.loads(line))
            self.records.put(None)

        threading.Thread(target=read, daemon=True).start()

    def wait(self, test, timeout=15):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            state = self.records.get(timeout=max(0, deadline - time.monotonic()))
            assert state is not None, "server events closed"
            if test(state):
                return state
        raise AssertionError("expected server status did not arrive")


def start(fixture):
    fixture.command("server", "start", "--fake-capture", "--port", str(fixture.port))
    fixture.ready()


def play_and_observe(fixture, root):
    events_args = fixture.server + ["server", "events", "--json"]
    with child(events_args) as records:
        status = Events(records)
        initial = status.wait(lambda event: True)
        assert initial["port"] == fixture.port
        assert not initial["curtain_available"]
        with child(fixture.viewer + ["--session-pipe"]) as viewer:
            pipe = Pipe(viewer)
            _, pairing = pipe.wait("show_pin")
            pending = status.wait(lambda event: event["pending"] is not None)["pending"]
            # The PIN goes straight to the local server command's stdin.
            reply = subprocess.run(fixture.server + ["server", "pair", "--stdin", "--fingerprint",
                pending["fingerprint"]], input=pairing["pin"] + "\n",
                text=True, capture_output=True, check=True, timeout=5)
            assert "answered" in reply.stdout
            pipe.wait("first_frame")
            status.wait(lambda event: event["viewer"] is not None)
            fixture.command("server", "kick")
            pipe.wait("ended")
            status.wait(lambda event: event["viewer"] is None and event["pending"] is None)
        devices = [json.loads(line) for line in fixture.command("server", "devices", "--json").splitlines()]
        fixture.command("server", "allow", devices[0]["fingerprint"], "apps")
        # The event connection stays open during an idle interval, past the regular control timeout.
        time.sleep(5.2)
        prefix, host = fixture.viewer[:3], fixture.viewer[4]
        output = subprocess.check_output(prefix + ["apps", "--json", "--paired-only", "--artwork-dir",
            str(root), "--", host], text=True, timeout=15)
        game = next(app for app in map(json.loads, output.splitlines()) if app["id"] == "fixture-game")
        assert Path(game["artwork_file"]).read_bytes().startswith(b"\x89PNG\r\n\x1a\n")
        command = prefix + ["play", "--session-pipe", "--no-audio", "--no-clipboard",
            "--codec", "h264", "--software-decode", "--", host, game["id"]]
        with child(command) as viewer:
            pipe = Pipe(viewer)
            pipe.wait("first_frame")
            pipe.send("scaling", scaling="actual")
            pipe.wait("settings", lambda event: event["settings"]["mode"] == "play"
                      and event["settings"]["scaling"] == "actual")
            status.wait(lambda event: event["viewer"] is not None)
            fixture.command("server", "pause", "--for", "12s")
            until = status.wait(lambda event: event.get("paused_until")
                                and event["viewer"] is None)["paused_until"]
        log = Path(fixture.command("server", "log", "--path").strip())
        assert log.is_file()
        fixture.command("server", "stop")
        records.wait(timeout=5)
    return until


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("xv", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="xxv-g7-g8-", dir="/tmp") as directory:
        root = Path(directory)
        fixture = Fixture(str(args.xv.resolve()), root)
        try:
            start(fixture)
            until = play_and_observe(fixture, root)
            # Give the detached server time to relinquish its socket before starting it again.
            deadline = time.monotonic() + 5
            while time.monotonic() < deadline:
                probe = subprocess.run(fixture.server + ["server", "status", "--json"],
                                       capture_output=True, check=False, timeout=3)
                if probe.returncode != 0:
                    break
                time.sleep(0.05)
            start(fixture)
            with child(fixture.server + ["server", "events", "--json"]) as process:
                events = Events(process)
                assert events.wait(lambda event: True)["paused_until"] == until
                events.wait(lambda event: event.get("paused_until") is None, timeout=15)
        finally:
            subprocess.run(fixture.server + ["server", "stop"], capture_output=True, timeout=5)
    print("PASS detached sharing, persistent events, pause across restart, audit log, paired artwork, and play pipe", flush=True)


if __name__ == "__main__":
    main()

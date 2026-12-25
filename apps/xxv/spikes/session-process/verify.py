#!/usr/bin/env python3
"""Run the session-pipe smoke and paired timing comparison on the current desktop."""

import argparse
import contextlib
import json
import os
from pathlib import Path
import queue
import socket
import subprocess
import tempfile
import threading
import time


def port_pair():
    for _ in range(100):
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as first:
            first.bind(("127.0.0.1", 0))
            port = first.getsockname()[1]
            if port == 65535:
                continue
            with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as second:
                try:
                    second.bind(("127.0.0.1", port + 1))
                except OSError:
                    continue
                return port
    raise RuntimeError("could not find consecutive loopback ports")


@contextlib.contextmanager
def child(args, *, output=subprocess.PIPE, env=None):
    with subprocess.Popen(args, stdin=subprocess.PIPE, stdout=output,
                          stderr=subprocess.DEVNULL, text=True, env=env) as process:
        try:
            yield process
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()


class Pipe:
    def __init__(self, process):
        self.process = process
        self.events = queue.Queue()
        threading.Thread(target=self.read, daemon=True).start()
        self.wait("hello")

    def read(self):
        try:
            for line in self.process.stdout:
                event = json.loads(line)
                if event.get("version") != 1:
                    break
                self.events.put((time.monotonic(), event))
        except ValueError:
            pass
        finally:
            self.events.put(None)

    def wait(self, kind, predicate=lambda _: True, timeout=15):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            try:
                record = self.events.get(timeout=max(0, deadline - time.monotonic()))
            except queue.Empty:
                break
            if record is None:
                raise RuntimeError(f"the session pipe closed before {kind}")
            stamp, event = record
            if event.get("event") == kind and predicate(event):
                return stamp, event
        raise RuntimeError(f"timed out waiting for {kind}")

    def send(self, command, **payload):
        wire = json.dumps({"version": 1, "command": command, **payload})
        self.process.stdin.write(wire + "\n")
        self.process.stdin.flush()


class Fixture:
    def __init__(self, xv, root):
        self.port = port_pair()
        self.server = [xv, "--config-dir", str(root / "server")]
        self.viewer = [xv, "--config-dir", str(root / "viewer"), "connect", f"127.0.0.1:{self.port}",
                       "--quiet", "--codec", "h264", "--software-decode", "--no-clipboard"]

    def start(self):
        return child(self.server + ["server", "--fake-capture", "--no-advertise", "--no-audio",
                                    "--no-clipboard", "--name", "session fixture",
                                    "--port", str(self.port)], output=subprocess.DEVNULL)

    def command(self, *args):
        return subprocess.run(self.server + list(args), stdout=subprocess.PIPE,
                              stderr=subprocess.DEVNULL, text=True, timeout=5, check=True).stdout

    def ready(self, check=lambda _: True):
        deadline = time.monotonic() + 12
        while time.monotonic() < deadline:
            try:
                status = json.loads(self.command("server", "status", "--json"))
                if check(status):
                    return
            except (subprocess.CalledProcessError, ValueError):
                pass
            time.sleep(0.05)
        raise RuntimeError("the fake server did not reach the expected state")


def smoke(fixture):
    with fixture.start() as server:
        fixture.ready()
        _, invitation = fixture.command("server", "invite", "--for", "30s", "--view-only").split(" ", 1)
        with child(fixture.viewer + ["--session-pipe", "--invited"]) as viewer:
            pipe = Pipe(viewer)
            pipe.wait("need_pin")
            pipe.send("pin", pin=invitation.split(",", 1)[0])
            pipe.wait("first_frame")
            pipe.send("view_only", enabled=False)
            pipe.wait("rejected")
            pipe.send("disconnect")
            _, ended = pipe.wait("ended")
            assert ended["reason"] == "disconnected" and viewer.wait(timeout=10) == 0
        fixture.ready(lambda status: status["viewer"] is None)
        # Respect the server's same-address pairing limit.
        time.sleep(5.2)

        with child(fixture.viewer + ["--session-pipe"]) as viewer:
            pipe = Pipe(viewer)
            _, pairing = pipe.wait("show_pin")
            fixture.ready(lambda status: status["pending"] is not None)
            server.stdin.write(pairing["pin"] + "\n")
            server.stdin.flush()
            pipe.wait("first_frame")
            for key, value in (("scaling", "actual"), ("mode", "play"), ("view_only", True),
                               ("mute", True), ("connection_panel", True)):
                field = "muted" if key == "mute" else key
                arg = key if key in ("scaling", "mode") else "enabled"
                pipe.send(key, **{arg: value})
                pipe.wait("settings", lambda message: message["settings"][field] == value)
            pipe.send("raise")
            pipe.wait("stats", lambda message: message["stats"]["presented"] > 0)
            viewer.stdin.close()
            pipe.wait("stats", lambda message: message["stats"]["presented"] > 1)
            viewer.stdout.close()
            time.sleep(1.2)
            assert viewer.poll() is None
        fixture.ready(lambda status: status["viewer"] is None)
    with fixture.start() as server, child(fixture.viewer + ["--session-pipe"]) as viewer:
        pipe = Pipe(viewer)
        pipe.wait("first_frame")
        server.kill()
        server.wait(timeout=5)
        pipe.wait("reconnecting", timeout=25)
        with fixture.start():
            fixture.ready()
            pipe.wait("reconnected", timeout=25)
            pipe.send("disconnect")
            _, ended = pipe.wait("ended")
            assert ended["reason"] == "disconnected"
    print("PASS invitation, pairing, first frame, settings, stats, raise, disconnect, detach and reconnect",
          flush=True)


def launcher_smoke(fixture, root, launcher, xv):
    env = {
        **os.environ,
        "PATH": os.pathsep.join((str(xv.parent), os.environ["PATH"])),
        "XV_CONFIG_DIR": str(root / "viewer"),
        "XDG_CONFIG_HOME": str(root / "xxv"),
    }
    args = [str(launcher), f"127.0.0.1:{fixture.port}", "--codec", "h264"]
    with fixture.start():
        fixture.ready()
        with child(args, env=env, output=subprocess.DEVNULL) as app:
            fixture.ready(lambda status: status["stream"] is not None)
            assert app.poll() is None
        # After the launcher process exits, the server must still have a live stream.
        time.sleep(1.2)
        status = json.loads(fixture.command("server", "status", "--json"))
        assert status["stream"] is not None
        fixture.command("server", "kick")
        fixture.ready(lambda status: status["viewer"] is None)
    print("PASS xxv launched a viewer and the stream survived xxv exiting", flush=True)


def measure(fixture, root, repetitions):
    with fixture.start():
        fixture.ready()
        for trial in range(repetitions):
            for use_pipe in (False, True) if trial % 2 == 0 else (True, False):
                report = root / "stats.json"
                args = fixture.viewer + ["--frames", "120", "--stats-json", str(report)]
                if use_pipe:
                    args += ["--session-pipe"]
                started = time.monotonic()
                with child(args) as viewer:
                    first = None
                    if use_pipe:
                        pipe = Pipe(viewer)
                        stamp, _ = pipe.wait("first_frame")
                        first = round(1000 * (stamp - started), 1)
                        pipe.wait("ended")
                    assert viewer.wait(timeout=20) == 0
                data = json.loads(report.read_text())
                timing = data["viewer_frame_timing_ms"]["receive_to_present_submit"]
                print(json.dumps({
                    "trial": trial + 1, "mode": "pipe" if use_pipe else "plain",
                    "launch_to_first_event_ms": first, "samples": timing["samples"],
                    "connect_to_first_frame_ms": round(data["connect_to_first_frame_ms"], 1),
                    "mailbox_overwrites": data["mailbox_overwrites"],
                    "p50_ms": timing["p50"], "p95_ms": timing["p95"],
                    "received": data["frames"], "decoded": data["frames_decoded"],
                    "presented": data["frames_shown"], "lost": data["frames_lost"],
                    "recovered": data["frames_recovered"],
                }), flush=True)
                fixture.ready(lambda status: status["viewer"] is None)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("xv", type=Path, help="a built xv executable")
    parser.add_argument("--launcher", type=Path, help="also test a built xxv executable")
    parser.add_argument("--repetitions", type=int, default=3)
    args = parser.parse_args()
    xv = args.xv.resolve()
    with tempfile.TemporaryDirectory(prefix="xxv-g1-") as directory:
        root = Path(directory)
        fixture = Fixture(str(xv), root)
        smoke(fixture)
        if args.launcher is not None:
            launcher_smoke(fixture, root, args.launcher.resolve(), xv)
        measure(fixture, root, args.repetitions)


if __name__ == "__main__":
    main()

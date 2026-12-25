#!/usr/bin/env python3
"""Exercise session-bound file transfers and two independent xv windows on loopback."""

import argparse
import filecmp
import json
from pathlib import Path
import runpy
import signal
import subprocess
import tempfile
import time


helper = runpy.run_path(str(Path(__file__).resolve().parents[2] / "spikes/session-process/verify.py"))
Fixture, Pipe, child = (helper[name] for name in ("Fixture", "Pipe", "child"))


def pair(fixture, server):
    with child(fixture.viewer + ["--session-pipe"]) as process:
        pipe = Pipe(process)
        _, pairing = pipe.wait("show_pin")
        fixture.ready(lambda status: status["pending"] is not None)
        server.stdin.write(pairing["pin"] + "\n")
        server.stdin.flush()
        pipe.wait("first_frame")
        pipe.send("disconnect")
        pipe.wait("ended")
    fixture.ready(lambda status: status["viewer"] is None)
    devices = [json.loads(line) for line in fixture.command("server", "devices", "--json").splitlines()]
    assert len(devices) == 1
    fixture.command("server", "allow", devices[0]["fingerprint"], "files")


def local_files(fixture):
    return json.loads(fixture.command("server", "files", "status", "--json"))


def pending(fixture, name):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        for row in local_files(fixture):
            if row["name"] == name and row["incoming"] and row["phase"] == "waiting":
                return row["id"]
        time.sleep(0.05)
    raise AssertionError(f"no pending offer for {name}")


def status_row(pipe, name, phase):
    _, event = pipe.wait("file_progress", lambda event:
        event["transfer"]["name"] == name and event["transfer"]["phase"] == phase)
    return event["transfer"]


def send_cli(fixture, path):
    executable, config_flag, config_dir, _, host, *_ = fixture.viewer
    return [executable, config_flag, config_dir, "send", "--json", "--control-stdin", "--", host, path]


def active_transfer(fixture, root, pipe, peer):
    source = root / "sample.txt"
    source.write_bytes(b"session transfer\n" * 4096)
    output = root / "destination"
    output.mkdir()
    (output / source.name).write_text("existing")
    pipe.send("send_files", paths=[str(source)])
    wait = status_row(pipe, source.name, "waiting")
    assert wait["total"] == source.stat().st_size
    offer = pending(fixture, source.name)
    try:
        fixture.command("server", "files", "approve", offer, str(output))
    except subprocess.CalledProcessError:
        pass
    else:
        raise AssertionError("an existing file was accepted as the destination")
    assert (output / source.name).read_text() == "existing"
    fixture.command("server", "files", "approve", offer, str(output), "--rename", "sample-copy.txt")
    completed = status_row(pipe, source.name, "complete")
    assert completed["bytes"] == source.stat().st_size
    assert (output / "sample-copy.txt").read_bytes() == source.read_bytes()

    folder = root / "nested"
    (folder / "subdir").mkdir(parents=True)
    (folder / "subdir" / "contents").write_bytes(source.read_bytes())
    pipe.send("send_files", paths=[str(folder)])
    status_row(pipe, folder.name, "waiting")
    offer = pending(fixture, folder.name)
    fixture.command("server", "files", "approve", offer, str(output))
    status_row(pipe, folder.name, "complete")
    assert (output / "nested/subdir/contents").read_bytes() == source.read_bytes()

    cancelled = root / "cancel.txt"
    cancelled.write_text("cancel this offer")
    pipe.send("send_files", paths=[str(cancelled)])
    waiting = status_row(pipe, cancelled.name, "waiting")
    cancel_id = pending(fixture, cancelled.name)
    pipe.send("cancel_transfer", id=waiting["id"])
    status_row(pipe, cancelled.name, "cancelled")
    assert any(row["id"] == cancel_id and row["phase"] == "cancelled" for row in local_files(fixture))

    by_host = root / "refuse-at-host.txt"
    by_host.write_text("cancel from the host")
    pipe.send("send_files", paths=[str(by_host)])
    status_row(pipe, by_host.name, "waiting")
    cancel_id = pending(fixture, by_host.name)
    fixture.command("server", "files", "cancel", cancel_id)
    status_row(pipe, by_host.name, "failed")
    assert any(row["id"] == cancel_id and row["phase"] == "cancelled" for row in local_files(fixture))

    pipe.send("clipboard", enabled=True)
    pipe.wait("rejected", lambda event: "clipboard" in event["reason"])

    received = root / "receive.txt"
    received.write_bytes(b"host offer" * 1024)
    fixture.command("server", "files", "offer", str(received))
    _, offer_event = pipe.wait("file_offer_changed", lambda event: event.get("offer") is not None)
    offer = offer_event["offer"]
    assert offer["bytes"] == received.stat().st_size
    (output / received.name).write_text("existing")
    pipe.send("receive_file", offer=offer["id"], directory=str(output))
    assert "already exists" in status_row(pipe, received.name, "failed")["error"]
    assert (output / received.name).read_text() == "existing"
    pipe.wait("file_offer_changed", lambda event: event.get("offer") == offer)
    pipe.send("receive_file", offer=offer["id"], directory=str(output), rename="received-copy.txt")
    status_row(pipe, "received-copy.txt", "complete")
    assert (output / "received-copy.txt").read_bytes() == received.read_bytes()
    fixture.command("server", "files", "offer", str(received))
    _, offered = pipe.wait("file_offer_changed", lambda event: event.get("offer") is not None)
    pipe.send("refuse_file", offer=offered["offer"]["id"])
    pipe.wait("file_offer_changed", lambda event: event.get("offer") is None)
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        if any(not row["incoming"] and row["phase"] == "cancelled" for row in local_files(fixture)):
            break
        time.sleep(.05)
    else:
        raise AssertionError("refusal did not reach the host")

    busy = subprocess.run(send_cli(fixture, source), input="", text=True, capture_output=True, timeout=12)
    assert busy.returncode == 11, busy.stderr
    assert any(json.loads(line)["phase"] == "failed" for line in busy.stdout.splitlines())
    pipe.wait("stats", lambda event: event["stats"]["presented"] > 1)
    _, peer_stats = peer.wait("stats", lambda event: event["stats"]["presented"] > 1)
    pipe.send("disconnect")
    pipe.wait("ended")
    # The compositor can keep the other window occluded after the first session closes.
    peer.send("raise")
    peer.wait("stats", lambda event: event["stats"]["presented"] > peer_stats["stats"]["presented"])
    return source, output


def idle_transfer(fixture, source, output):
    fixture.ready(lambda status: status["viewer"] is None)
    with child(send_cli(fixture, source)) as command:
        offer = pending(fixture, source.name)
        fixture.command("server", "files", "approve", offer, str(output), "--rename", "idle-copy.txt")
        stdout, _ = command.communicate(timeout=12)
        assert command.returncode == 0
        phases = [json.loads(line)["phase"] for line in stdout.splitlines()]
        assert phases[0] == "queued" and "waiting" in phases and phases[-1] == "complete", phases
        assert (output / "idle-copy.txt").read_bytes() == source.read_bytes()
    fixture.ready(lambda status: status["viewer"] is None)
    with child(send_cli(fixture, source)) as command:
        pending(fixture, source.name)
        stdout, _ = command.communicate("cancel\n", timeout=12)
        assert json.loads(stdout.splitlines()[-1])["phase"] == "cancelled"



def resume_folder(fixture, server, root):
    output = root / "resume-output"
    output.mkdir()
    folder = root / "resume-folder"
    folder.mkdir()
    source = folder / "part.bin"
    with source.open("wb") as file:
        file.truncate(96 * 1024 * 1024)
    with child(fixture.viewer + ["--session-pipe"]) as viewer:
        pipe = Pipe(viewer)
        pipe.wait("first_frame")
        pipe.send("send_files", paths=[str(folder)])
        status_row(pipe, folder.name, "waiting")
        offer = pending(fixture, folder.name)
        fixture.command("server", "files", "approve", offer, str(output))
        _, moving = pipe.wait("file_progress", lambda event:
            event["transfer"]["phase"] == "moving" and event["transfer"]["bytes"] > 0)
        assert not (output / folder.name).exists()
        server.send_signal(signal.SIGSTOP)
        try:
            _, interrupted = pipe.wait("file_progress", lambda event:
                event["transfer"]["phase"] == "reconnecting", timeout=25)
            assert interrupted["transfer"]["bytes"] > 0
        finally:
            server.send_signal(signal.SIGCONT)
        _, event = pipe.wait("file_progress", lambda event:
            event["transfer"]["phase"] in ("complete", "cancelled", "failed"), timeout=55)
        result = event["transfer"]
        assert result["id"] == moving["transfer"]["id"]
        assert result["phase"] == "complete", (result["phase"], result.get("error"))
        assert filecmp.cmp(source, output / folder.name / source.name, shallow=False)
        pipe.send("disconnect")
        pipe.wait("ended")
    print("PASS folder resumed after a dropped connection without reapproval", flush=True)

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("xv", type=Path)
    parser.add_argument("--resume", action="store_true",
                        help="also suspend a fake server mid-transfer (macOS and Linux)")
    args = parser.parse_args()
    executable = str(args.xv.resolve())
    with tempfile.TemporaryDirectory(prefix="xxv-files-", dir="/tmp") as path:
        root = Path(path)
        a = Fixture(executable, root / "a")
        b = Fixture(executable, root / "b")
        with a.start() as server_a, b.start() as server_b:
            a.ready()
            b.ready()
            assert local_files(a) == []
            unpaired = subprocess.run(send_cli(a, root / "before-pairing.txt"), input="",
                                      text=True, capture_output=True, timeout=10)
            assert unpaired.returncode != 0 and "Open a session to pair" in unpaired.stderr
            assert json.loads(unpaired.stdout.splitlines()[-1])["phase"] == "failed"
            pair(a, server_a)
            pair(b, server_b)
            with child(a.viewer + ["--session-pipe"]) as viewer_a, child(b.viewer + ["--session-pipe"]) as viewer_b:
                pipe, peer = Pipe(viewer_a), Pipe(viewer_b)
                pipe.wait("first_frame")
                peer.wait("first_frame")
                source, output = active_transfer(a, root, pipe, peer)
                assert viewer_a.wait(timeout=10) == 0 and viewer_b.poll() is None
                peer.send("disconnect")
                peer.wait("ended")
            idle_transfer(a, source, output)
            print("PASS live upload, folder, download, no-overwrite rename, refusal, cancellation, "
                  "busy protection, idle JSON send, and independent windows", flush=True)
            if args.resume:
                a.ready(lambda status: status["viewer"] is None)
                resume_folder(a, server_a, root)


if __name__ == "__main__":
    main()

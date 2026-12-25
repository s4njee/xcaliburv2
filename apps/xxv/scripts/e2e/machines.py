#!/usr/bin/env python3
"""Check G2/G3 machine and trust flows against local fake xv servers."""

import argparse
import json
from pathlib import Path
import runpy
import shlex
import stat
import struct
import subprocess
import tempfile
import time

APP = Path(__file__).resolve().parents[2]
G1 = runpy.run_path(str(APP / "spikes/session-process/verify.py"))
Fixture, Pipe, child, port_pair = (G1[name] for name in ("Fixture", "Pipe", "child", "port_pair"))


def hosts(fixture, *args):
    command = fixture.viewer[:3] + ["hosts", "--json", *args]
    output = subprocess.run(command, text=True, capture_output=True, check=True, timeout=8)
    return [json.loads(line) for line in output.stdout.splitlines()]


def disconnect(pipe, viewer):
    pipe.send("disconnect")
    _, ended = pipe.wait("ended")
    assert ended["reason"] == "disconnected"
    assert viewer.wait(timeout=10) == 0


def check_pictures_and_identity(xv, root):
    fixture = Fixture(xv, root / "original")
    with fixture.start() as server:
        fixture.ready()
        with child(fixture.viewer + ["--session-pipe", "--save-last-frame"]) as viewer:
            pipe = Pipe(viewer)
            _, pairing = pipe.wait("show_pin")
            fixture.ready(lambda status: status["pending"] is not None)
            server.stdin.write(pairing["pin"] + "\n")
            server.stdin.flush()
            pipe.wait("first_frame")
            disconnect(pipe, viewer)

        [stored] = hosts(fixture)
        picture = Path(stored["picture"])
        assert picture.stat().st_mode & 0o777 == stat.S_IRUSR | stat.S_IWUSR
        assert picture.parent.stat().st_mode & 0o777 == 0o700
        with picture.open("rb") as image:
            header = image.read(24)
        assert header[:8] == b"\x89PNG\r\n\x1a\n"
        width, height = struct.unpack(">II", header[16:24])
        assert 0 < width <= 640 and 0 < height <= 360

        hosts(fixture, "rename", "--", stored["name"], "studio")
        [renamed] = hosts(fixture)
        assert renamed["name"] == "studio" and renamed["picture"] == stored["picture"]
        with child(fixture.viewer + ["--session-pipe"]) as viewer:
            pipe = Pipe(viewer)
            pipe.wait("first_frame")
            disconnect(pipe, viewer)
        [unchanged] = hosts(fixture)
        assert unchanged["picture_saved_ms"] == stored["picture_saved_ms"]

    impostor = Fixture(xv, root / "replacement")
    impostor.port = fixture.port
    with impostor.start():
        impostor.ready()
        with child(fixture.viewer + ["--session-pipe"]) as viewer:
            pipe = Pipe(viewer)
            _, changed = pipe.wait("identity_changed")
            assert changed["expected"] == stored["fingerprint"]
            assert changed["presented"] != changed["expected"]
            _, ended = pipe.wait("ended")
            assert ended["code"] == viewer.wait(timeout=8) == 4

    with fixture.start():
        fixture.ready()
        with child(fixture.viewer + ["--session-pipe", "--save-last-frame"]) as viewer:
            pipe = Pipe(viewer)
            pipe.wait("first_frame")
            hosts(fixture, "forget", "--", "studio")
            assert not picture.exists()
            disconnect(pipe, viewer)
        assert hosts(fixture) == [] and not picture.exists()
    print("PASS private last frame, rename, capture opt-out, identity change, and forget during streaming", flush=True)


def check_ssh(xv, root):
    remote = root / "ssh-server"
    viewer_dir = root / "ssh-viewer"
    ssh = root / "fake-ssh"
    ssh.write_text(
        "#!/bin/sh\n"
        "if [ \"$1\" = -G ]; then echo 'hostname 127.0.0.1'; exit 0; fi\n"
        f"export XV_CONFIG_DIR={shlex.quote(str(remote))}\n"
        "exec sh -c \"$2\"\n"
    )
    ssh.chmod(0o700)
    args = [
        xv, "--config-dir", str(viewer_dir), "ssh", "--session-pipe", "-e", str(ssh),
        "--xv", xv, "me@fixture", "--codec", "h264", "--software-decode", "--",
        "--fake-capture", "--no-advertise", "--no-audio", "--no-clipboard",
        "--name", "ssh-fixture", "--port", str(port_pair()),
    ]
    with child(args) as viewer:
        pipe = Pipe(viewer)
        pipe.wait("connecting", lambda event: event["stage"] == "ssh")
        pipe.wait("first_frame")
        disconnect(pipe, viewer)
    result = subprocess.run([xv, "--config-dir", str(remote), "server", "status", "--json"],
                            capture_output=True, timeout=5)
    assert result.returncode != 0
    print("PASS SSH startup over the pipe and remote cleanup on disconnect", flush=True)


def check_local_sharing(xv, root):
    fixture = Fixture(xv, root)
    with fixture.start():
        fixture.ready()
        with child(fixture.viewer + ["--session-pipe"]) as viewer:
            pipe = Pipe(viewer)
            _, pairing = pipe.wait("show_pin")
            fixture.ready(lambda status: status["pending"] is not None)
            pending = json.loads(fixture.command("server", "status", "--json"))["pending"]
            args = fixture.server + ["server", "pair", "--stdin", "--fingerprint"]
            mismatched = subprocess.run(
                args + ["0" * 64], input=pairing["pin"] + "\n",
                capture_output=True, text=True, timeout=5,
            )
            assert mismatched.returncode != 0 and "different device" in mismatched.stderr
            requested = subprocess.run(
                args + [pending["fingerprint"]], input=pairing["pin"] + "\n",
                capture_output=True, text=True, check=True, timeout=5,
            )
            assert pairing["pin"] not in requested.stdout + requested.stderr
            pipe.wait("first_frame")
            disconnect(pipe, viewer)

        [device] = (json.loads(line) for line in fixture.command("server", "devices", "--json").splitlines())
        fingerprint = device["fingerprint"]
        fixture.command("server", "deny", fingerprint, "control")
        [device] = (json.loads(line) for line in fixture.command("server", "devices", "--json").splitlines())
        assert "control" not in device["permissions"]
        fixture.command("server", "allow", fingerprint, "control")
        [device] = (json.loads(line) for line in fixture.command("server", "devices", "--json").splitlines())
        assert "control" in device["permissions"]

        with child(fixture.viewer + ["--session-pipe"]) as viewer:
            pipe = Pipe(viewer)
            pipe.wait("first_frame")
            fixture.command("server", "revoke", fingerprint)
            fixture.ready(lambda status: status["viewer"] is None)
            assert not fixture.command("server", "devices", "--json").strip()
            if viewer.poll() is None:
                pipe.send("disconnect")
            pipe.wait("ended")
            viewer.wait(timeout=10)
    print("PASS fingerprint-checked local PIN approval, grant changes and revocation", flush=True)


def check_guest(xv, root):
    fixture = Fixture(xv, root)
    with fixture.start():
        fixture.ready()
        invite = fixture.command("server", "invite", "--for", "15m", "--view-only")
        pin, _ = invite.removeprefix("PIN ").split(",", 1)
        with child(fixture.viewer + ["--session-pipe", "--invited"]) as viewer:
            pipe = Pipe(viewer)
            pipe.wait("need_pin")
            pipe.send("pin", pin=pin)
            pipe.wait("first_frame")
            pipe.send("view_only", enabled=False)
            pipe.wait("rejected")
            fixture.command("server", "invite", "--cancel")
            fixture.ready(lambda status: status["viewer"] is None)
            pipe.wait("ended", timeout=20)
        assert hosts(fixture) == []
    print("PASS guest invitation, view-only enforcement and withdrawal", flush=True)


def test_pairing_outcomes(xv, root):
    fixture = Fixture(xv, root)
    with fixture.start():
        fixture.ready()
        cases = [
            ("refused", "refused to pair"),
            ("wrong", "different PIN"),
            ("timeout", "no answer"),
            ("cancel", ""),
        ]
        for action, message in cases:
            args = fixture.viewer + ["--session-pipe", "--pair-timeout", "6"]
            args[2] = str(root / action)
            with child(args) as viewer:
                pipe = Pipe(viewer)
                _, pairing = pipe.wait("show_pin")
                fixture.ready(lambda status: status["pending"] is not None)
                if action == "refused":
                    fixture.command("server", "refuse")
                elif action == "wrong":
                    wrong = f"{(int(pairing['pin']) + 1) % 10000:04}"
                    pending = json.loads(fixture.command("server", "status", "--json"))["pending"]
                    subprocess.run(fixture.server + ["server", "pair", "--stdin", "--fingerprint",
                                   pending["fingerprint"]], text=True, input=wrong + "\n",
                                   capture_output=True, check=True, timeout=5)
                elif action == "cancel":
                    disconnect(pipe, viewer)
                if action != "cancel":
                    _, ended = pipe.wait("ended")
                    assert ended["code"] == viewer.wait(timeout=8) == 3, ended
                    assert message.lower() in ended["message"].lower(), (action, ended)
                    assert pairing["pin"] not in ended["message"], "A PIN reached the error message"
                fixture.ready(lambda status: status["pending"] is None)
            if action != "cancel":
                # The server limits pairing starts per source IP.
                time.sleep(5.2)
    print("PASS distinct pairing refusal, wrong PIN, timeout, and cancellation", flush=True)


def check_read_only_inspection(xv, root):
    fixture = Fixture(xv, root)
    alternate = fixture.viewer.copy()
    alternate[2] = str(root / "second-viewer")
    with fixture.start() as server:
        fixture.ready()
        for command in [fixture.viewer, alternate]:
            with child(command + ["--session-pipe"]) as viewer:
                pipe = Pipe(viewer)
                _, pairing = pipe.wait("show_pin")
                fixture.ready(lambda status: status["pending"] is not None)
                server.stdin.write(pairing["pin"] + "\n")
                server.stdin.flush()
                pipe.wait("first_frame")
                disconnect(pipe, viewer)
            if command == fixture.viewer:
                time.sleep(5.2)
        [saved] = hosts(fixture)
        [idle] = hosts(fixture, "inspect", "--", saved["name"])
        assert idle["busy"] is False, idle
        if idle["displays"] is not None:
            assert all(d["pixel_width"] > 0 and d["pixel_height"] > 0
                       for d in idle["displays"]["displays"]), idle
        with child(alternate + ["--session-pipe"]) as other_viewer:
            other = Pipe(other_viewer)
            other.wait("first_frame")
            [busy] = hosts(fixture, "inspect", "--", saved["name"])
            assert busy["busy"] is True, busy
            assert busy["displays"] == idle["displays"], busy
            assert "viewer" not in busy, busy
            with child(fixture.viewer + ["--session-pipe"]) as viewer:
                pipe = Pipe(viewer)
                _, ended = pipe.wait("ended")
                assert ended["code"] == viewer.wait(timeout=8) == 11, ended
            assert other_viewer.poll() is None
            [still_busy] = hosts(fixture, "inspect", "--", saved["name"])
            assert still_busy["busy"] is True, still_busy
            disconnect(other, other_viewer)
        [idle_again] = hosts(fixture, "inspect", "--", saved["name"])
        assert idle_again["busy"] is False, idle_again
        last = subprocess.run(fixture.viewer[:3] + ["last", "--json"], check=True, capture_output=True)
        assert json.loads(last.stdout)["permissions"]["view"]
    print("PASS paired display inspection, busy while another viewer streams, and cached grants", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("xv", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="xxv-machine-e2e-") as directory:
        xv, root = str(args.xv.resolve()), Path(directory)
        check_pictures_and_identity(xv, root)
        check_ssh(xv, root)
        check_local_sharing(xv, root / "sharing")
        check_guest(xv, root / "guest")
        test_pairing_outcomes(xv, root / "pairing-outcomes")
        check_read_only_inspection(xv, root / "inspect")


if __name__ == "__main__":
    main()

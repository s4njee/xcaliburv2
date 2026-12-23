#!/usr/bin/env python3
"""Run a fleet encode and coordinator restart through real xsh services."""

import argparse
from contextlib import ExitStack, closing
import json
from pathlib import Path
import shutil
import socket
import sqlite3
import subprocess
import tempfile
import time

from phase1 import config, daemon, environment, listeners, run


def wait_for(predicate, detail, timeout=30):
    deadline = time.monotonic() + timeout
    while not predicate():
        assert time.monotonic() < deadline, detail()
        time.sleep(.05)


def stop(child):
    if child.poll() is None:
        child.kill()
        child.wait()


def exercise(binaries, root):
    xsh, xshd, xdis = (binaries / name for name in ("xsh", "xshd", "xdis2"))
    coordinator, worker = root / "coordinator", root / "worker"
    media = root / "media"
    media.mkdir()
    source = media / "The.Test.Show.S01E02.Pilot.1080i.BluRay.mkv"
    source.write_text(json.dumps({"streams": [
        {"codec_type": "video", "codec_name": "h264", "avg_frame_rate": "30000/1001",
         "field_order": "tt", "pix_fmt": "yuv420p", "width": 1920, "height": 1080,
         "start_time": "0.000000", "packets": 375, "color_range": "tv",
         "color_primaries": "bt709"},
        {"codec_type": "audio", "codec_name": "dts", "channels": 6,
         "channel_layout": "5.1(side)", "tags": {"language": "eng"}},
    ], "chapters": []}))
    fake = (Path(__file__).resolve().parents[3]
            / "tools/xdis2/crates/xdis-cli/tests/fakes/fake.py")
    tools = root / "tools"
    tools.mkdir()
    fake = Path(shutil.copyfile(fake, tools / "fake.py"))
    fake.chmod(0o755)
    for name in ("ffmpeg", "ffprobe", "vspipe", "ocr-python"):
        (tools / name).symlink_to(fake)
    cfg = root / "xdis2.toml"
    cfg.write_text(f"""[tools]
ffmpeg = {json.dumps(str(tools / 'ffmpeg'))}
ffprobe = {json.dumps(str(tools / 'ffprobe'))}
vspipe = {json.dumps(str(tools / 'vspipe'))}
ocr_python = {json.dumps(str(tools / 'ocr-python'))}

[profile.test]
video = {{ chunk_seconds = 5 }}
[queue.tv]
hosts = ["apollo"]
""")
    hosts = root / "hosts.toml"
    scratch = worker / "scratch"
    hosts.write_text(f"""[[host]]
name = "here"
roles = ["xdis"]
[host.xdis]
slots = 1

[[host]]
name = "apollo"
ssh = "apollo"
transport = "xsh"
roles = ["xdis"]
[host.xdis]
scratch = {json.dumps(str(scratch))}
slots = 1
""")
    invoked_ssh = root / "ssh-invoked"
    false_ssh = root / "false-ssh"
    false_ssh.write_text('#!/bin/sh\ntouch "$XDIS_TEST_SSH_MARKER"\nexit 55\n')
    false_ssh.chmod(0o755)
    log_path = root / "fleet.log"
    fake_log = root / "fake.log"
    address = root / "fleet.sock"
    out = root / "out"
    published = out / source.name.replace(".mkv", ".av1.mkv")

    with ExitStack() as cleanup:
        port, sockets = cleanup.enter_context(listeners(True))
        config(coordinator, 0)
        config(worker, port)
        owner_key = json.loads(run(xshd, coordinator, "identity", "--json").stdout)["key"]
        worker_key = json.loads(run(xshd, worker, "identity", "--json").stdout)["key"]
        run(xshd, coordinator, "peers", "add", "apollo", worker_key,
            "--address", f"127.0.0.1:{port}")
        run(xshd, worker, "peers", "add", "coordinator", owner_key)
        command = ["/usr/bin/env", f"XDIS2_FAKE_LOG={fake_log}",
                   "XDIS2_FAKE_DELAY=1.5", "XDIS2_FAKE_HOST=apollo",
                   str(xdis), "--config", str(cfg), "agent", "--stdio"]
        args = ["--host", "apollo", "--scratch", str(scratch)]
        with (worker / ".config/xcalibur/xsh.toml").open("a") as output:
            output.write(f"\n[services.xdis-agent]\nexec = {json.dumps(command)}\n"
                         f"args = [{json.dumps(args)}]\n")
        cleanup.enter_context(daemon(xshd, worker, sockets))
        log = cleanup.enter_context(log_path.open("ab"))
        env = environment(xsh, coordinator)
        env.update(XCAL_HOSTS=str(hosts), XCAL_SSH=str(false_ssh),
                   XDIS_TEST_SSH_MARKER=str(invoked_ssh), XDIS2_FAKE_LOG=str(fake_log),
                   XDG_RUNTIME_DIR=str(root / "run"))
        base = [xdis, "--config", cfg, "--db", root / "fleet.db", "--socket", address]

        def cli(*argv, **kwargs):
            return subprocess.run([*base, *argv], env=env, cwd=coordinator,
                                  capture_output=True, timeout=15, **kwargs)

        def reachable():
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as probe:
                try:
                    probe.connect(str(address))
                    return True
                except (FileNotFoundError, ConnectionRefusedError):
                    return False

        def boot():
            child = subprocess.Popen([*base, "daemon", "--min-free-mib", "0", "--scratch",
                                      root / "coordinator-scratch"], env=env, cwd=coordinator,
                                     stdin=subprocess.DEVNULL, stdout=log, stderr=log)
            cleanup.callback(stop, child)
            wait_for(reachable, log_path.read_text, timeout=8)
            return child

        def start_job():
            child = subprocess.Popen([*base, "job", "run", "1"], cwd=coordinator, env=env,
                                     stdin=subprocess.DEVNULL, stdout=log, stderr=log)
            cleanup.callback(stop, child)
            return child

        def encodes():
            return [line for line in fake_log.read_text().splitlines()
                    if line.startswith("apollo: encode")] if fake_log.exists() else []

        def status():
            return json.loads(run(xsh, worker, "status", "--json").stdout)

        def agent_reports_stats():
            result = cli("fleet", "--json", check=True)
            return any(host["name"] == "apollo" and host["online"]
                       and host["stats"].get("host", {}).get("cpus")
                       for host in json.loads(result.stdout)["hosts"])

        added = cli("job", "add", media, "-o", out, "-p", "test", "-q", "tv")
        assert added.returncode == 0, added
        first = boot()
        client = start_job()
        wait_for(agent_reports_stats, log_path.read_text)
        wait_for(encodes, log_path.read_text)
        first_state = status()
        assert first_state["services"].get("xdis-agent") == 1, first_state
        assert first_state["bytes_in"] > source.stat().st_size, first_state
        stop(first)
        assert client.wait(timeout=8) == 75, log_path.read_text()

        second = boot()
        client = start_job()
        assert client.wait(timeout=45) == 0, log_path.read_text()
        assert published.is_file() and len(encodes()) == 3, log_path.read_text()
        with closing(sqlite3.connect(f"file:{root / 'fleet.db'}?mode=ro", uri=True)) as db:
            transfers = [json.loads(row[0]) for row in db.execute(
                "SELECT body FROM events WHERE kind = 'transfer' AND job = 1")]
            encodes_by_lease = db.execute(
                "SELECT host, epoch, state FROM tasks WHERE kind = 'encode' ORDER BY id"
            ).fetchall()
        assert {"push", "pull"} <= {event["direction"] for event in transfers
                                     if event["host"] == "apollo"}, transfers
        assert encodes_by_lease == [("apollo", 1, "verified")] * 3, encodes_by_lease
        final_state = status()
        assert final_state["services"].get("xdis-agent") == 1, final_state
        assert final_state["bytes_out"] > first_state["bytes_out"], final_state
        assert not invoked_ssh.exists() and second.poll() is None, log_path.read_text()

    print("Verified xdis2 xsh agent, file staging and chunk return, and reattachment without re-encoding after coordinator crash")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="xdis2-xsh-") as directory:
        exercise(args.binaries, Path(directory))

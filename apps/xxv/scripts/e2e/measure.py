#!/usr/bin/env python3
"""Compare a real xxv launcher session with xv on the same desktop and host."""

import argparse
import json
import os
import platform
from pathlib import Path
import queue
import runpy
import statistics
import subprocess
import sys
import tempfile
import threading
import time

APP = Path(__file__).resolve().parents[2]
G1 = runpy.run_path(str(APP / "spikes/session-process/verify.py"))
Fixture, Pipe, child = (G1[name] for name in ("Fixture", "Pipe", "child"))
PROFILES = {"4k60": (3840, 2160, 60), "1440p120": (2560, 1440, 120)}


class LauncherEvents:
    def __init__(self, process):
        self.events = queue.Queue()

        def read():
            try:
                for line in process.stdout:
                    self.events.put(json.loads(line))
            finally:
                self.events.put(None)

        threading.Thread(target=read, daemon=True).start()

    def wait(self, event, timeout=35):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            try:
                record = self.events.get(timeout=max(0, deadline - time.monotonic()))
            except queue.Empty:
                break
            if record is None:
                break
            if record["event"] == event:
                return record
        raise RuntimeError(f"xxv did not report {event}")


def snapshot(pid):
    if sys.platform.startswith("linux"):
        stat = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
        ticks = os.sysconf("SC_CLK_TCK")
        status = Path(f"/proc/{pid}/status").read_text().splitlines()
        rss = next(int(line.split()[1]) for line in status if line.startswith("VmRSS:"))
        return (int(stat[11]) + int(stat[12])) / ticks, rss
    if sys.platform == "darwin":
        cpu, rss = subprocess.check_output(
            ["ps", "-p", str(pid), "-o", "time=,rss="], text=True
        ).split()
        seconds = 0
        for part in cpu.split(":"):
            seconds = 60 * seconds + float(part)
        return seconds, int(rss)
    if sys.platform == "win32":
        output = subprocess.check_output([
            "powershell", "-NoProfile", "-NonInteractive", "-Command",
            f"$p = Get-Process -Id {pid}; @{{cpu=$p.TotalProcessorTime.TotalSeconds; "
            "rss=$p.WorkingSet64} | ConvertTo-Json -Compress",
        ], text=True, timeout=8)
        reading = json.loads(output)
        return reading["cpu"], reading["rss"] / 1024
    return None


def cold_inventory(args, root, env):
    config = root / "cold-xv" / "viewer"
    config.mkdir(parents=True)
    (config / "hosts.json").write_text(json.dumps({"hosts": [
        {"fingerprint": f"{number:064x}", "name": f"Fixture {number:02d}",
         "last_addr": "127.0.0.1:1"}
        for number in range(1, 51)
    ]}))
    env = {**env, "XV_CONFIG_DIR": str(config.parent)}
    with child([str(args.xxv), "--measure-dir", str(root / "cold")], env=env) as process:
        started = LauncherEvents(process).wait("machine_list")
        if started["saved_machines"] != 50:
            raise RuntimeError("the launcher did not load the 50-machine fixture")
        time.sleep(1)
        before = snapshot(process.pid)
        if args.background_idle:
            print("Switch to another app to background the measurement window.", file=sys.stderr)
            time.sleep(4)
            before = snapshot(process.pid)
        start = time.monotonic()
        time.sleep(args.idle_seconds)
        after = snapshot(process.pid)
        elapsed = time.monotonic() - start
    return {
        "startup_to_50_machine_list_ms": started["startup_ms"],
        "idle_launcher_rss_mb": None if after is None else after[1] * 1024 / 1_000_000,
        "idle_launcher_cpu_percent": None if after is None else 100 * (after[0] - before[0]) / elapsed,
        "idle_window": "background (operator)" if args.background_idle else "foreground",
        "idle_sample_seconds": elapsed,
    }


def pair(fixture):
    with child(fixture.viewer + ["--session-pipe"]) as process:
        pipe = Pipe(process)
        _, pairing = pipe.wait("show_pin")
        pending = json.loads(fixture.command("server", "status", "--json"))["pending"]
        subprocess.run(
            fixture.server + ["server", "pair", "--stdin", "--fingerprint", pending["fingerprint"]],
            input=pairing["pin"] + "\n", text=True, check=True, timeout=8,
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        pipe.wait("first_frame")
        pipe.send("disconnect")
        pipe.wait("ended")
        if process.wait(timeout=10) != 0:
            raise RuntimeError("pairing fixture did not disconnect")
    fixture.ready(lambda status: status["viewer"] is None)


def wait_for_stats(path, frames, timeout=40):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if path.exists():
            data = json.loads(path.read_text())
            if data.get("frames_shown", 0) >= frames:
                return data
        time.sleep(0.05)
    raise RuntimeError("the viewer did not finish the measured frames")


def trial(args, root, env, host, codec, use_launcher):
    if use_launcher:
        result = root / "xxv"
        command = [str(args.xxv), "--measure-dir", str(result), "--measure-frames", str(args.frames)]
        if codec:
            command += ["--codec", codec]
        with child(command + ["--", host], env=env) as launcher:
            first = LauncherEvents(launcher).wait("first_frame")
            data = wait_for_stats(result / "viewer.json", args.frames)
        connect_ms = first["connect_ms"]
    else:
        path = root / "xv.json"
        command = [str(args.xv), "connect", "--frames", str(args.frames), "--stats-json", str(path)]
        if codec:
            command += ["--codec", codec]
        with child(command + ["--", host], env=env, output=subprocess.DEVNULL) as viewer:
            if viewer.wait(timeout=75) != 0:
                raise RuntimeError("plain xv exited during measurement")
        data = wait_for_stats(path, args.frames, timeout=2)
        connect_ms = data["connect_to_first_frame_ms"]
    timing = data["viewer_frame_timing_ms"]["receive_to_present_submit"]
    return {
        "stream": [data["width"], data["height"], data["stream_fps"]],
        "connect_to_first_frame_ms": connect_ms,
        "receive_to_present_submit_p50_ms": timing["p50"],
        "receive_to_present_submit_p95_ms": timing["p95"],
        "mailbox_overwrites": data["mailbox_overwrites"],
        "frames_presented": data["frames_shown"],
        "transport_frames_lost": data["frames_lost"],
    }


def compare(args, root, env, host, codec, settle):
    pairs = []
    for number in range(args.repetitions):
        sample = root / f"trial-{number}"
        sample.mkdir()
        pair_result = {}
        for launcher in (False, True) if number % 2 == 0 else (True, False):
            name = "xxv" if launcher else "xv"
            try:
                pair_result[name] = trial(args, sample, env, host, codec, launcher)
            except (RuntimeError, subprocess.TimeoutExpired) as error:
                raise RuntimeError(f"trial {number + 1}, {name}: did not finish measuring {args.frames} frames") from error
            settle()
        pairs.append(pair_result)
    metric = pairs[0]["xv"]
    return {
        "pairs": pairs,
        "median_xxv_minus_xv": {
            key: statistics.median(pair["xxv"][key] - pair["xv"][key] for pair in pairs)
            for key in metric if key != "stream"
        },
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("xxv", type=Path, help="xxv executable")
    parser.add_argument("xv", type=Path, help="xv executable in a directory on the launcher's PATH")
    parser.add_argument("--host", help="measure a saved, idle host on this workstation")
    parser.add_argument("--profile", choices=PROFILES, help="verify the expected stream size and rate")
    parser.add_argument("--codec", choices=("auto", "h264", "hevc", "av1"))
    parser.add_argument("--frames", type=int, default=120)
    parser.add_argument("--repetitions", type=int, default=3)
    parser.add_argument("--idle-seconds", type=float, default=5)
    parser.add_argument("--background-idle", action="store_true", help="allow time to background the idle window")
    parser.add_argument("--output", type=Path, help="write JSON to a new file as well as stdout")
    parser.add_argument("--observations", type=Path, help="attach reference-desktop measurements from JSON")
    args = parser.parse_args()
    if args.frames < 1 or args.repetitions < 1 or args.idle_seconds <= 0:
        parser.error("frame count, repetition count and sample duration must be positive")
    if args.profile and not args.host:
        parser.error("--profile needs a real --host")
    args.xv, args.xxv = args.xv.resolve(), args.xxv.resolve()
    executable = "xv.exe" if sys.platform == "win32" else "xv"
    if args.xv.name.lower() != executable:
        parser.error(f"the launcher must be able to find the viewer as {executable}")
    bundled = args.xxv.with_name(executable)
    if sys.platform == "win32" and bundled.is_file() and bundled.resolve() != args.xv:
        parser.error("on Windows pass the viewer installed alongside the launcher")
    with tempfile.TemporaryDirectory(prefix="xxv-measure-") as directory:
        root = Path(directory)
        env = {
            **os.environ,
            "PATH": os.pathsep.join((str(args.xv.parent), os.environ["PATH"])),
            "XDG_CONFIG_HOME": str(root / "app"),
        }
        idle = cold_inventory(args, root, env)
        try:
            if args.host:
                original = subprocess.check_output([str(args.xv), "config", "path"], text=True, timeout=8)
                env["XV_CONFIG_DIR"] = str(Path(json.loads(original)).parent)
                report = compare(
                    args, root, env, args.host, args.codec, lambda: time.sleep(1),
                )
            else:
                fixture = Fixture(str(args.xv), root / "fake")
                with fixture.start():
                    fixture.ready()
                    pair(fixture)
                    env["XV_CONFIG_DIR"] = fixture.viewer[2]
                    report = compare(
                        args, root, env, f"127.0.0.1:{fixture.port}", args.codec or "h264",
                        lambda: fixture.ready(lambda status: status["viewer"] is None),
                    )
        except RuntimeError as error:
            print(f"50-machine startup took {idle['startup_to_50_machine_list_ms']:.1f} ms.", file=sys.stderr)
            print(f"{error}. Keep the measured viewer visible and retry.", file=sys.stderr)
            return 1
        report.update({
            "platform": f"{sys.platform}/{platform.machine().lower()}",
            "desktop": "kde-wayland" if (
                os.environ.get("WAYLAND_DISPLAY")
                and "kde" in os.environ.get("XDG_CURRENT_DESKTOP", "").lower()
            ) else sys.platform,
            "versions": {
                name: " ".join(subprocess.check_output([str(binary), "--version"], text=True, timeout=8).split()[:2])
                for name, binary in (("xxv", args.xxv), ("xv", args.xv))
            },
            "fixture": "real paired host" if args.host else "synthetic loopback",
            "profile": args.profile,
            "launcher": idle,
            "manual_checks": json.loads(args.observations.read_text()) if args.observations else {
                "display_hz": None,
                "scroll_p95_ms": None,
                "resize_p95_ms": None,
                "idle_between_status_updates_cpu_percent": None,
                "keyboard_and_screen_reader": None,
                "wcag_aa": None,
                "scaling_sharp": None,
            },
        })
        if args.profile:
            expected = list(PROFILES[args.profile])
            report["reported_stream_matches_profile"] = all(
                trial["stream"] == expected for pair in report["pairs"] for trial in pair.values()
            )
        output = json.dumps(report, indent=2)
        if args.output:
            with args.output.open("x") as file:
                print(output, file=file)
        print(output)
        if args.profile and not report["reported_stream_matches_profile"]:
            return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

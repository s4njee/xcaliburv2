#!/bin/sh
# Rehearse two queues on the real three-host fleet with isolated xq and xdis2 state.
set -eu
exec python3 - "$@" <<'PY'
import argparse
import datetime
import hashlib
import json
import os
from pathlib import Path
import platform
import shlex
import shutil
import sqlite3
import subprocess
import tempfile
import time
import tomllib


def executable(name):
    path = shutil.which(name)
    if path is None:
        raise SystemExit(f"missing executable {name}")
    return str(Path(path).absolute())


def toml(value):
    if isinstance(value, dict):
        return "{" + ", ".join(
            f"{json.dumps(key)} = {toml(item)}" for key, item in value.items()
        ) + "}"
    if isinstance(value, list):
        return "[" + ", ".join(map(toml, value)) + "]"
    if isinstance(value, (datetime.date, datetime.time)):
        return value.isoformat()
    return json.dumps(value, ensure_ascii=False)


config_dir = Path(os.environ.get("XDG_CONFIG_HOME", Path.home() / ".config")) / "xcalibur"
parser = argparse.ArgumentParser(description="Encode and check a 60-second interlaced sample through two isolated xdis2 queues.")
parser.add_argument("--hosts", type=Path, default=os.environ.get("XCAL_HOSTS", config_dir / "hosts.toml"))
parser.add_argument("--config", type=Path, default=os.environ.get("XCAL_XDIS2_CONFIG", config_dir / "xdis2.toml"))
parser.add_argument("--xdis2", default="xdis2")
parser.add_argument("--xq", default="xq")
parser.add_argument("--ffmpeg", default="ffmpeg")
parser.add_argument("--ffprobe", default="ffprobe")
parser.add_argument("--mux-host", help="exercise collection and muxing on this fleet host")
parser.add_argument("--bootstrap-agents", action="store_true",
                    help="install this xdis2 build as the agent and xs helper in each remote scratch directory")
parser.add_argument("--timeout", type=int, default=1200, help="seconds to wait for both queues")
args = parser.parse_args()

host_config = tomllib.loads(args.hosts.read_text())
hosts = [host for host in host_config.get("host", []) if "xdis" in host.get("roles", [])]
if len(hosts) != 3 or sum(not host.get("ssh") for host in hosts) != 1:
    raise SystemExit("the smoke test needs three xdis hosts in hosts.toml, including one local host")
coordinator_host = next(host["name"] for host in hosts if not host.get("ssh"))
if args.mux_host is not None and args.mux_host not in {host["name"] for host in hosts}:
    raise SystemExit(f"{args.mux_host} is not a smoke-test host")
if args.timeout <= 0:
    raise SystemExit("--timeout must be positive")

xdis2, xq, ffmpeg, ffprobe = map(executable, (args.xdis2, args.xq, args.ffmpeg, args.ffprobe))
root = Path(tempfile.mkdtemp(prefix="xdis2-smoke-", dir="/tmp"))
print(f"Smoke test files in {root}", flush=True)


def bootstrap(host, scratch):
    ssh = [executable(os.environ.get("XCAL_SSH", "ssh")), "-T",
           "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes", "-o", "ConnectTimeout=10"]
    for key, value in host.get("ssh_options", {}).items():
        ssh.extend(["-o", f"{key}={value}"])
    ssh.extend(["--", host["ssh"]])
    remote_platform = subprocess.check_output([*ssh, "uname -sm"], text=True, timeout=20).strip()
    local_platform = f"{platform.system()} {platform.machine()}"
    if remote_platform != local_platform:
        raise RuntimeError(f"{host['name']} needs a native agent build ({remote_platform})")
    path = scratch + "/smoke-agent"
    with open(xdis2, "rb") as binary:
        digest = hashlib.file_digest(binary, "sha256").hexdigest()
        binary.seek(0)
        quoted = shlex.quote(path)
        command = (
            f"set -eu; umask 077; mkdir -p -- {shlex.quote(scratch)}; "
            f"cat > {quoted}.part; "
            f"printf '%s  %s\\n' {digest} {quoted}.part | sha256sum -c - >/dev/null; "
            f"chmod 700 {quoted}.part; mv -- {quoted}.part {quoted}"
        )
        subprocess.run([*ssh, command], stdin=binary, check=True, timeout=90)
    return path


for host in hosts:
    options = host.setdefault("xdis", {})
    # Preserve SSH, runtime, CPU affinity and memory floors. Each worker gets a
    # fresh directory unrelated to any running coordinator's job IDs.
    options["scratch"] = str(root / "scratch") if not host.get("ssh") else f"/tmp/{root.name}/{host['name']}"
    options["slots"] = 1
    if args.bootstrap_agents and host.get("ssh"):
        program = bootstrap(host, options["scratch"])
        options.pop("xs_rs_path", None)  # the older name of `xs`
        options.update(agent=program, xs=program)
(root / "hosts.toml").write_text("host = " + toml(hosts) + "\n")

config = tomllib.loads(args.config.read_text()) if args.config.is_file() else {}
fleet = config.setdefault("fleet", {})
fleet["coordinator_scratch"] = str(root / "scratch")
if args.mux_host is not None:
    fleet["mux_host"] = args.mux_host
collector_host = fleet.get("mux_host", coordinator_host)
config.setdefault("profile", {})["smoke"] = {
    "video": {"chunk_seconds": 5, "crf": 34, "preset": 8, "lp": 2},
    "audio": {"mode": "opus", "tracks": [0]},
}
config.pop("sensor", None)
(root / "xdis2.toml").write_text("\n".join(f"{key} = {toml(value)}" for key, value in config.items()) + "\n")

env = {key: value for key, value in os.environ.items() if not key.startswith("XCAL_XQ_") and key != "XCALIBUR_TOOL"}
env.update(
    XCAL_HOSTS=str(root / "hosts.toml"),
    XCAL_XDIS2_CONFIG=str(root / "xdis2.toml"),
    XCAL_XDIS2_DB=str(root / "fleet.db"),
    XCAL_XDIS2_SOCKET=str(root / "fleet.sock"),
    XCAL_XDIS2_XQ=xq,
    XCAL_XQ_DIR=str(root / "xq"),
    XDG_CONFIG_HOME=str(root / "config"),
    XDG_RUNTIME_DIR=str(root / "run"),
)
(root / "run").mkdir()


def run(program, *words, capture=False, timeout=60):
    return subprocess.run(
        [program, *map(str, words)], env=env, stdin=subprocess.DEVNULL,
        check=True, text=True, stdout=subprocess.PIPE if capture else None, timeout=timeout
    ).stdout


source = root / "Smoke.Test.S01E01.480i.mkv"
run(ffmpeg, "-nostdin", "-hide_banner", "-loglevel", "error", "-f", "lavfi",
    "-i", "testsrc2=size=640x480:rate=50",
    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=60",
    "-vf", "tinterlace=mode=interleave_top",
    "-frames:v", "1500", "-c:a", "pcm_s16le", "-c:v", "libx264", "-threads", "2", "-pix_fmt", "yuv420p",
    "-flags", "+ilme+ildct", "-field_order", "tt", "-x264-params", "tff=1", source)

coordinator = None
try:
    with (root / "coordinator.log").open("wb") as log:
        coordinator = subprocess.Popen([xdis2, "daemon"], env=env, stdin=subprocess.DEVNULL,
                                       stdout=log, stderr=log)
    deadline = time.monotonic() + 20
    while not (root / "fleet.sock").is_socket():
        if coordinator.poll() is not None or time.monotonic() >= deadline:
            raise RuntimeError(f"coordinator did not start; see {root / 'coordinator.log'}")
        time.sleep(0.1)
    submitted = {}
    for queue, weight in (("docs", "3"), ("tv", "1")):
        run(xdis2, "queue", "new", queue, "--open", "1", "--weight", weight)
        result = run(xdis2, "add", "-q", queue, "--name", f"{queue} smoke test", "--profile", "smoke",
                     "--output", root / queue, source, "--json", capture=True)
        submitted[queue] = json.loads(result)
    run(xq, "wait", *(item["xq_id"] for item in submitted.values()), timeout=args.timeout)

    report = {"run": str(root), "queues": {}, "host_chunks": {}}
    with sqlite3.connect(root / "fleet.db") as ledger:
        for queue, item in submitted.items():
            job, output = item["id"], item["output"]
            state, size, checksum = ledger.execute(
                "SELECT state, published_size, published_xxh3 FROM jobs WHERE id = ?", [job]
            ).fetchone()
            if state != "published" or not checksum or Path(output).stat().st_size != size:
                raise RuntimeError(f"{queue} lacks a valid publication receipt")
            raw = run(ffprobe, "-v", "error", "-count_frames", "-select_streams", "v:0",
                      "-show_entries", "stream=codec_name,pix_fmt,avg_frame_rate,nb_read_frames",
                      "-of", "json", output, capture=True)
            video = json.loads(raw)["streams"][0]
            if (video["codec_name"], video["avg_frame_rate"], video["nb_read_frames"], video["pix_fmt"]) != (
                "av1", "50/1", "3000", "yuv420p10le"
            ):
                raise RuntimeError(f"{queue} produced unexpected video {video}")
            raw_audio = run(ffprobe, "-v", "error", "-select_streams", "a", "-show_entries",
                            "stream=codec_name", "-of", "json", output, capture=True)
            if json.loads(raw_audio)["streams"] != [{"codec_name": "opus"}]:
                raise RuntimeError(f"{queue} did not produce the expected Opus track")
            run(ffmpeg, "-nostdin", "-v", "error", "-xerror", "-i", output,
                "-map", "0:v:0", "-map", "0:a:0", "-f", "null", "-")
            for worker, collector, count in ledger.execute(
                """SELECT t.host, a.host, count(*) FROM tasks AS t
                   LEFT JOIN artifacts AS a ON a.task = t.id
                   WHERE t.job = ? AND t.kind = 'encode' AND t.state = 'verified'
                   GROUP BY t.host, a.host""", [job]
            ):
                if collector != collector_host:
                    raise RuntimeError(f"{queue} has verified inputs outside {collector_host}")
                report["host_chunks"][worker] = report["host_chunks"].get(worker, 0) + count
            mux = ledger.execute(
                """SELECT t.host, a.host FROM tasks AS t JOIN artifacts AS a ON a.task = t.id
                   WHERE t.job = ? AND t.kind = 'mux' AND t.state = 'verified'""", [job]
            ).fetchone()
            if mux != (collector_host, coordinator_host):
                raise RuntimeError(f"{queue} expected mux on {collector_host} and result on {coordinator_host}")
            audio = ledger.execute(
                """SELECT t.host, a.host FROM tasks AS t JOIN artifacts AS a ON a.task = t.id
                   WHERE t.job = ? AND t.kind = 'audio' AND t.state = 'verified'""", [job]
            ).fetchone()
            if audio != (collector_host, collector_host):
                raise RuntimeError(f"{queue} expected Opus preparation on {collector_host}")
            report["queues"][queue] = dict(video, output=output, job=job, xq_id=item["xq_id"],
                                           audio_codec="opus", mux_host=collector_host,
                                           published_host=coordinator_host)
    if set(report["host_chunks"]) != {host["name"] for host in hosts}:
        raise RuntimeError(f"not all three fleet hosts encoded a chunk: {report['host_chunks']}")
    (root / "smoke.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))
finally:
    try:
        if (root / "xq/xq.sock").is_socket():
            subprocess.run([xq, "shutdown", "--force"], env=env, stdout=subprocess.DEVNULL,
                           stderr=subprocess.DEVNULL, timeout=15, check=False)
    finally:
        if coordinator is not None and coordinator.poll() is None:
            coordinator.terminate()
            try:
                coordinator.wait(timeout=8)
            except subprocess.TimeoutExpired:
                coordinator.kill()
                coordinator.wait()
PY

#!/usr/bin/env python3
"""Compare xsh with ssh between two real machines: latency, bulk speed, and what both cost.

The contestants take turns, so that a changing load meets them all alike. Processor time,
waiting (ready to run, with no core free), time slices and peak memory come from /proc on both
ends, and cover only the processes that carried the measured command.

Run it at normal priority, as a person's terminal is:

    systemd-run --user --pipe --wait --same-dir python3 tools/xsh/bench/ssh.py apollo

Compare builds or settings with --add, where each gets a name and a command prefix:

    --add 'new=target/release/xsh' --add 'old=env XCAL_XSH_CONFIG=/x/xsh.toml /x/xsh'
"""

import argparse
import base64
from collections import defaultdict
import contextlib
import fcntl
import json
import os
from pathlib import Path
import secrets
import shlex
import socket
import statistics
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "tests"))
from shell import Terminal  # noqa: E402

KEYS = 60

# Runs on both ends until its input closes. It follows the processes above the one that has the
# marker in its command line, and those named `xshd serve`.
SAMPLER = r'''
import json, os, sys, threading, time
marker, stop = sys.argv[1], threading.Event()
def wait():
    sys.stdin.read()
    stop.set()
threading.Thread(target=wait, daemon=True).start()
def words(pid):
    with open(f"/proc/{pid}/cmdline", "rb") as file:
        return file.read().decode(errors="replace").split("\0")
def parent(pid):
    with open(f"/proc/{pid}/stat") as file:
        return int(file.read().rpartition(")")[2].split()[1])
def label(line):
    name = os.path.basename(line[0]).split(":")[0].split(" ")[0]
    return f"{name} {line[1]}" if name == "xshd" and len(line) > 1 else name
def cost(pid):
    total = [0, 0, 0]
    for task in os.listdir(f"/proc/{pid}/task"):
        with open(f"/proc/{pid}/task/{task}/schedstat") as file:
            for i, value in enumerate(file.read().split()):
                total[i] += int(value)
    with open(f"/proc/{pid}/status") as file:
        peak = next(int(line.split()[1]) for line in file if line.startswith("VmHWM"))
    return total + [peak]
names, first, last, seen = {}, {}, {}, set()
started, scanned, found = True, 0, False
while not stop.is_set():
    # A scan takes long on a busy machine, and a process can end unmeasured during one.
    if not found and time.monotonic() - scanned > .05:
        scanned = time.monotonic()
        for pid in map(int, filter(str.isdigit, os.listdir("/proc"))):
            if pid in seen or pid == os.getpid():
                continue
            try:
                line = words(pid)
                if label(line) == "xshd serve":
                    names[pid] = "xshd serve"
                    first[pid] = cost(pid)
                elif any(marker in word for word in line) and not any("b64decode" in word for word in line):
                    found = True
                    while pid > 1:
                        name = label(words(pid))
                        if name in ("xsh", "ssh", "sshd-session", "xshd __hold"):
                            names.setdefault(pid, name)
                            first.setdefault(pid, [0, 0, 0, 0])
                        pid = parent(pid)
                    continue
                seen.add(pid)
            except (OSError, ValueError, IndexError, StopIteration):
                continue
    for pid in list(names):
        try:
            last[pid] = cost(pid)
        except (OSError, ValueError, StopIteration):
            pass
    stop.wait(.02)
result = {}
spent = {pid: [a - b for a, b in zip(now[:3], first[pid])] for pid, now in last.items()}
for pid, used in sorted(spent.items(), key=lambda item: -item[1][0]):
    now = last[pid]
    # Of several daemons, only the busiest one carried the data.
    if used[0] > 2e7 and not (names[pid] == "xshd serve" and names[pid] in result):
        row = result.setdefault(names[pid], [0, 0, 0, 0])
        for i in range(3):
            row[i] += used[i]
        row[3] = max(row[3], now[3])
print(json.dumps(result))
'''


# Single-threaded encodes for a while, by default one for each core, then says how many cores they
# got on average, and in which control group they ran. One encode with many threads is no measure:
# on a busy machine its threads wait for each other, in an ssh login as well.
CORES = r'''
import os, resource, signal, subprocess, sys, time
seconds, count = float(sys.argv[1]), int(sys.argv[2])
jobs = [subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=30",
                          "-c:v", "libx264", "-preset", "medium", "-threads", "1", "-f", "null", "-"])
        for _ in range(count or os.cpu_count())]
time.sleep(seconds)
for job in jobs:
    job.send_signal(signal.SIGINT)
for job in jobs:
    job.wait()
used = resource.getrusage(resource.RUSAGE_CHILDREN)
group = open("/proc/self/cgroup").read().strip().rpartition("/")[2]
print(f"cores={(used.ru_utime + used.ru_stime) / seconds:.2f} group={group}", flush=True)
'''


# Takes one connection, and reads it to its end or fills it with zeros.
ENDPOINT = r'''
import socket, sys
size = int(sys.argv[1])
with socket.create_server(("127.0.0.1", 0)) as server:
    print(server.getsockname()[1], flush=True)
    with server.accept()[0] as client:
        block = bytearray(1 << 20)
        if size:
            client.recv(1)
        for _ in range(size >> 20):
            client.sendall(block)
        if not size:
            while client.recv_into(block):
                pass
            client.sendall(b"!")
'''


class Bench:
    def __init__(self, args):
        self.args = args
        self.environment = dict(os.environ, TERM="xterm-256color")
        self.rows = defaultdict(list)
        self.groups = {}
        self.contestants = {"ssh": ["ssh", "-o", "ControlMaster=no", "-o", "ControlPath=none"]}
        if args.cipher:
            self.contestants[f"ssh {args.cipher}"] = [*self.contestants["ssh"], "-c", args.cipher]
        for text in args.add or ["xsh=xsh"]:
            name, _, command = text.partition("=")
            self.contestants[name] = shlex.split(command)

    def target(self, prefix):
        return self.args.ssh if prefix[0] == "ssh" else self.args.host

    def far(self, command, **options):
        return subprocess.run(["ssh", "-o", "BatchMode=yes", self.args.ssh, command], check=True, **options)

    def python(self, code, *args):
        packed = base64.b64encode(code.encode()).decode()
        return f"python3 -c 'import base64;exec(base64.b64decode(\"{packed}\"))' {shlex.join(args)}"

    @contextlib.contextmanager
    def turn(self):
        """One timed sample at a time, also among other benchmarks that use the lock."""
        if not self.args.lock:
            yield
            return
        with open(self.args.lock, "w") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            yield

    def command(self, name, prefix):
        started = time.monotonic()
        subprocess.run([*prefix, self.target(prefix), "true"], env=self.environment, check=True,
                       stdin=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.rows["command", "ms", name].append((time.monotonic() - started) * 1e3)

    def prompt(self, name, prefix):
        started = time.monotonic()
        term = Terminal([*prefix, "-t", self.target(prefix)], self.environment)
        term.type("echo up-$((1+1))\r")
        term.expect(rb"up-2", 20)
        self.rows["shell answers", "ms", name].append((time.monotonic() - started) * 1e3)
        term.type("exit\r")
        term.finish(20)

    def keys(self, name, prefix):
        """Keystrokes alone, then with a bulk transfer from a second client beside them."""
        for row in ("keystroke", "keystroke in a transfer"):
            bulk = None
            term = Terminal([*prefix, "-t", self.target(prefix),
                             # It ends by itself. A killed client would leave its session running.
                             f"stty raw -echo; echo go; exec dd bs=1 count={KEYS} status=none"], self.environment)
            term.expect(rb"go", 20)
            if row != "keystroke":
                bulk = subprocess.Popen([*prefix, self.target(prefix), f"timeout 4 head -c 64G /dev/zero"],
                                        env=self.environment, stdin=subprocess.DEVNULL,
                                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                time.sleep(1)
            for _ in range(KEYS):
                started = time.monotonic()
                term.type("k")
                term.expect(b"k")
                self.rows[row, "ms", name].append((time.monotonic() - started) * 1e3)
                time.sleep(.03)
            assert term.finish(20) == 0
            if bulk:
                bulk.wait()

    def pipe(self, name, prefix, direction):
        size = self.args.mib << 20
        marker = f"bench-{secrets.token_hex(6)}"
        near = subprocess.Popen([sys.executable, "-c", SAMPLER, marker], stdin=subprocess.PIPE,
                                stdout=subprocess.PIPE, text=True)
        far = subprocess.Popen(["ssh", "-o", "BatchMode=yes", self.args.ssh, self.python(SAMPLER, marker)],
                               stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        time.sleep(1)
        source = f"head -c {size} /dev/zero"
        command = f": {marker}; {source}; :" if direction == "down" else f": {marker}; cat >/dev/null; :"
        feed = subprocess.Popen(shlex.split(source), stdout=subprocess.PIPE) if direction == "up" else None
        started = time.monotonic()
        subprocess.run([*prefix, self.target(prefix), command], env=self.environment, check=True,
                       stdin=feed.stdout if feed else subprocess.DEVNULL, stdout=subprocess.DEVNULL)
        seconds = time.monotonic() - started
        if feed:
            feed.stdout.close()
            feed.wait()
        gib = size / (1 << 30)
        self.rows[f"pipe {direction}", "MiB/s", name].append(size / (1 << 20) / seconds)
        totals = [0, 0, 0]
        for end, sampler in (("near", near), ("far", far)):
            for process, values in json.loads(sampler.communicate("")[0]).items():
                for i, (what, scale) in enumerate((("s CPU/GiB", 1e9), ("s waiting/GiB", 1e9), ("slices/GiB", 1))):
                    self.rows[f"pipe {direction}: {end} {process}", what, name].append(values[i] / scale / gib)
                    totals[i] += values[i] / scale / gib
                self.rows[f"pipe {direction}: {end} {process}", "MiB peak", name].append(values[3] / 1024)
        self.rows[f"pipe {direction}: both ends", "s CPU/GiB", name].append(totals[0])

    def forward(self, name, prefix, direction):
        """One connection through `-L`. Only its speed: what it costs is spread over more processes."""
        down = direction == "down"
        size = self.args.mib << 20
        far = subprocess.Popen(["ssh", "-o", "BatchMode=yes", self.args.ssh, self.python(ENDPOINT, str(size if down else 0))],
                               stdout=subprocess.PIPE, text=True)
        target = int(far.stdout.readline())
        with socket.create_server(("127.0.0.1", 0)) as probe:
            port = probe.getsockname()[1]
        client = subprocess.Popen([*prefix, "-N", "-L", f"{port}:127.0.0.1:{target}", self.target(prefix)],
                                  env=self.environment, stdin=subprocess.DEVNULL)
        deadline = time.monotonic() + 20
        while True:
            try:
                # The first connection is the only one that the far end takes.
                near = socket.create_connection(("127.0.0.1", port))
                break
            except ConnectionRefusedError:
                assert time.monotonic() < deadline and client.poll() is None, "the forward never listened"
                time.sleep(.05)
        with near:
            # ssh listens once it is connected, xsh before that. Neither wait is the forward's.
            time.sleep(1)
            block = bytearray(1 << 20)
            started = time.monotonic()
            left = size
            if down:
                near.sendall(b"!")
                while left:
                    count = near.recv_into(block)
                    assert count, "the forward ended early"
                    left -= count
            else:
                for _ in range(size >> 20):
                    near.sendall(block)
                near.shutdown(socket.SHUT_WR)
                assert near.recv(1) == b"!"
            seconds = time.monotonic() - started
        self.rows[f"-L {direction}", "MiB/s", name].append(size / (1 << 20) / seconds)
        client.terminate()
        client.wait()
        far.wait()

    def share(self, name, prefix, beside=False):
        """An encode that the session itself runs: the cores it gets, and keystrokes beside it.

        Beside: one small encode, while another session of the same kind runs a large one."""
        seconds = 12
        where = "beside another session's encode" if beside else "beside the session's encode"
        other = None
        if beside:
            other = subprocess.Popen([*prefix, self.target(prefix), self.python(CORES, str(seconds + 4), "0")],
                                     env=self.environment, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE)
            time.sleep(1)
        term = Terminal([*prefix, "-t", self.target(prefix),
                         f"stty raw -echo; {self.python(CORES, str(seconds), '8' if beside else '0')} & sleep 2; "
                         f"echo go; dd bs=1 count={KEYS} status=none; wait"], self.environment)
        term.expect(rb"go", 20)
        for _ in range(KEYS):
            started = time.monotonic()
            term.type("k")
            term.expect(b"k")
            self.rows[f"keystroke {where}", "ms", name].append((time.monotonic() - started) * 1e3)
            time.sleep(.03)
        found = term.expect(rb"cores=([0-9.]+) group=(\S+)", seconds + 20)
        job = "a small encode, beside another session's large one" if beside else "the session's encode"
        self.rows[f"cores for {job}", "cores", name].append(float(found[1]))
        self.groups.setdefault(name, found[2].decode())
        assert term.finish(20) == 0
        if other:
            self.rows["cores for the other session's large encode", "cores", name].append(
                float(other.communicate()[0].decode().partition("cores=")[2].split()[0]))
            assert other.returncode == 0

    def encode(self, name, prefix, direction):
        """What moving a fixed amount of data costs a fixed encode on the far machine."""
        frames = self.args.encode
        job = (f"ffmpeg -nostdin -v error -f lavfi -i testsrc2=s=1280x720:r=30 -frames:v {frames} "
               "-c:v libx264 -preset medium -f null - && echo")
        clip = subprocess.Popen(["ssh", "-o", "BatchMode=yes", self.args.ssh, job], stdout=subprocess.PIPE)
        started = time.monotonic()
        if prefix:
            time.sleep(.5)
            source = f"head -c {self.args.mib << 20} /dev/zero"
            up = direction == "up"
            feed = subprocess.Popen(shlex.split(source), stdout=subprocess.PIPE) if up else None
            subprocess.run([*prefix, self.target(prefix), "cat >/dev/null" if up else source], env=self.environment,
                           check=True, stdin=feed.stdout if up else subprocess.DEVNULL, stdout=subprocess.DEVNULL)
            if up:
                feed.stdout.close()
                feed.wait()
            assert clip.poll() is None, "the encode ended before the transfer; ask for more frames"
        assert clip.wait() == 0
        self.rows[f"encode of {frames} frames, data {direction}", "s", name].append(time.monotonic() - started)

    def run(self):
        chosen = set(self.args.only or ("latency", "keys", "pipe", "forward"))
        with tempfile.TemporaryDirectory(prefix="b.", dir=os.environ.get("XDG_RUNTIME_DIR")) as folder:
            self.master = f"{folder}/s"
            subprocess.run(["ssh", "-fNM", "-S", self.master, "-o", "BatchMode=yes", self.args.ssh], check=True,
                           stderr=subprocess.DEVNULL)
            try:
                for number in range(self.args.runs):
                    if "latency" in chosen:
                        contestants = {**self.contestants, "ssh warm": ["ssh", "-S", self.master]}
                        for _ in range(5):
                            for name, prefix in contestants.items():
                                with self.turn():
                                    self.command(name, prefix)
                                    self.prompt(name, prefix)
                    for kind, sample in (("keys", self.keys), ("pipe", self.pipe), ("forward", self.forward)):
                        if kind not in chosen:
                            continue
                        for direction in (("down",), ("up",)) if kind != "keys" else ((),):
                            for name, prefix in self.contestants.items():
                                with self.turn():
                                    sample(name, prefix, *direction)
                    if "share" in chosen:
                        for beside in (False, True):
                            for name, prefix in self.contestants.items():
                                with self.turn():
                                    self.share(name, prefix, beside)
                    if "encode" in chosen:
                        for direction in ("down", "up"):
                            for name, prefix in {"no transfer": None, **self.contestants}.items():
                                with self.turn():
                                    self.encode(name, prefix, direction)
                    print(f"round {number + 1} of {self.args.runs}", file=sys.stderr, flush=True)
            finally:
                subprocess.run(["ssh", "-S", self.master, "-O", "exit", self.args.ssh], stderr=subprocess.DEVNULL)

    def report(self):
        names = list(dict.fromkeys(name for _, _, name in self.rows))
        print("| median (range) | " + " | ".join(names) + " |\n|---|" + "---|" * len(names))
        for row, unit in dict.fromkeys((row, unit) for row, unit, _ in self.rows):
            cells = []
            for name in names:
                values = self.rows.get((row, unit, name))
                digits = 0 if unit in ("MiB/s", "slices/GiB", "MiB peak") else 2 if "GiB" in unit else 1
                cells.append("" if not values else f"{statistics.median(values):,.{digits}f} "
                             f"({min(values):,.{digits}f}–{max(values):,.{digits}f})")
            print(f"| {row}, {unit} | " + " | ".join(cells) + " |")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("host", help="the paired name of the far machine")
    parser.add_argument("--ssh", help="its name for ssh, when that differs")
    parser.add_argument("--add", action="append", metavar="NAME=COMMAND", help="an xsh to compare (default: xsh=xsh)")
    parser.add_argument("--cipher", help="also measure ssh with this cipher, such as aes256-gcm@openssh.com")
    parser.add_argument("--only", action="append", choices=("latency", "keys", "pipe", "forward", "encode", "share"))
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--mib", type=int, default=1024, help="the size of one pipe (default: %(default)s)")
    parser.add_argument("--encode", type=int, default=600, metavar="FRAMES")
    parser.add_argument("--lock", type=Path, help="a file to lock during each sample")
    parser.add_argument("--json", type=Path, help="also save every sample here")
    args = parser.parse_args()
    args.ssh = args.ssh or args.host
    if os.nice(0) or os.sched_getscheduler(0) != os.SCHED_OTHER:
        parser.error("this runs at another priority than a person's terminal, which would be measured too")
    bench = Bench(args)
    describe = "import os;print(os.uname().nodename, 'load', *os.getloadavg(), 'of', os.cpu_count(), 'cores')"
    ends = lambda: "; ".join((subprocess.run([sys.executable, "-c", describe], capture_output=True, text=True).stdout.strip(),
                              bench.far(f'python3 -c "{describe}"', capture_output=True, text=True).stdout.strip()))
    before = ends()
    try:
        bench.run()
    finally:
        print(f"\nBefore: {before}\nAfter: {ends()}\n")
        bench.report()
        for name, group in bench.groups.items():
            print(f"{name}'s encode ran in {group}")
        if args.json:
            args.json.write_text(json.dumps([{"row": row, "unit": unit, "name": name, "samples": samples}
                                             for (row, unit, name), samples in bench.rows.items()]))


if __name__ == "__main__":
    main()

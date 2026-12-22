#!/usr/bin/env python3
"""killtest.py - stop a copy at a random moment, run it again, and compare with rsync (Q-07).

Each case builds a source and a half-stale destination, starts the copy (locally, pushing or
pulling through fakessh.sh), and signals the client or the "remote" server at a random point of
the time a whole run takes. It then checks, in this order:

  hang      every process of the copy is gone within a few seconds
  exit      SIGINT, SIGTERM and SIGHUP end the client with rsync's code 20
  temps     after those signals nothing is left under a name neither tree had
  trust     no destination file has the source's size and time but other contents: the quick
            check of the next run would take it for finished
  whole     a file the destination had holds its old contents or the new ones, nothing between
            (not with --inplace, --partial or --append, which are asked to leave a part)
  rerun     the same command, run again, ends with 0
  converge  and leaves what one uninterrupted rsync run leaves

    killtest.py --xsync path/to/xs-rs [-n 200] [--seed 1] [--control] [-v]

--control puts rsync through the same cases, to tell this harness's own mistakes and rsync's own
habits from findings. A case whose copy finished before the signal counts as "finished".
"""

import argparse
import concurrent.futures
import os
import random
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time

from difftest import FAKESSH, compare, rnd, snapshot, tool_env, wipe

OLD, NEW = 1_500_000_000, 1_600_000_000
SIGNALS = [signal.SIGTERM, signal.SIGINT, signal.SIGHUP, signal.SIGKILL]
# Option sets, and whether each asks for partly written files to be kept.
OPTIONS = [
    (["-a"], False), (["-a"], False), (["-a", "--delete"], False), (["-aH", "--delete-after"], False),
    (["-az"], False), (["-a", "-W"], False), (["-aS"], False), (["-a", "--delay-updates"], False),
    (["-a", "--inplace"], True), (["-a", "--partial"], True), (["-a", "--partial-dir=.part"], False),
    (["-a", "--delete", "--bwlimit=20m"], False), (["-a", "--bwlimit=8m"], False),
]


def put(path, data, when, mode=0o644):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f:
        f.write(data)
    os.chmod(path, mode)
    os.utime(path, (when, when))


def build(root, seed):
    """A source of small, medium and large files, and a destination that has part of it."""
    rng = random.Random(seed)
    files = {}
    for d in range(12):
        for i in range(rng.randint(8, 30)):
            files["d%02d/f%03d" % (d, i)] = rnd(seed * 1000 + d * 50 + i, rng.choice([0, 1, 700, 4096, 16000, 70000]))
    for i in range(5):
        files["mid/m%d.bin" % i] = rnd(seed * 7 + i, rng.randint(600_000, 2_500_000))
    for i in range(2):
        files["big/b%d.bin" % i] = rnd(seed * 13 + i, rng.randint(5_000_000, 9_000_000))
    for rel, data in files.items():
        put(os.path.join(root, "src", rel), data, NEW + rng.randint(0, 9), rng.choice([0o644, 0o644, 0o600, 0o755]))
    os.link(os.path.join(root, "src/mid/m0.bin"), os.path.join(root, "src/mid/m0.link"))
    os.symlink("m1.bin", os.path.join(root, "src/mid/sym"))
    for rel, data in files.items():
        roll, dst = rng.random(), os.path.join(root, "dst", rel)
        if roll < 0.35:
            os.makedirs(os.path.dirname(dst), exist_ok=True)
            shutil.copy2(os.path.join(root, "src", rel), dst)
        elif roll < 0.6 and data:
            # An older version: a changed middle for the large ones, so delta has something to match.
            old = bytearray(data)
            at = len(old) // 2
            old[at:at + 4096] = rnd(seed + len(old), min(4096, len(old) - at))
            put(dst, bytes(old[:rng.choice([len(old), max(1, len(old) - 100)])]), OLD)
    for i in range(6):
        put(os.path.join(root, "dst", "extra%d/gone%d" % (i % 2, i)), rnd(i, 3000), OLD)
    os.makedirs(os.path.join(root, "dst"), exist_ok=True)
    for top in ("src", "dst"):
        for path, _, _ in os.walk(os.path.join(root, top), topdown=False):
            os.utime(path, (OLD, OLD))


def argv(binary, options, mode, root):
    args = [binary] + options
    src, dst = "src/", "dst"
    if mode != "local":
        args += ["-e", FAKESSH, "--rsync-path=" + binary]
    if mode == "push":
        dst = "fake:" + os.path.join(root, "dst")
    elif mode == "pull":
        src = "fake:" + os.path.join(root, "src") + "/"
    return args + [src, dst]


def family(pgid):
    """The processes of a copy: pid -> command line."""
    found = {}
    for name in os.listdir("/proc"):
        if not name.isdigit():
            continue
        try:
            with open("/proc/%s/stat" % name) as f:
                fields = f.read().rsplit(")", 1)[1].split()
            if int(fields[2]) == pgid and fields[0] != "Z":
                with open("/proc/%s/cmdline" % name, "rb") as f:
                    found[int(name)] = f.read().replace(b"\0", b" ").decode("utf-8", "replace")
        except (OSError, IndexError, ValueError):
            pass
    return found


def start(args, root, env):
    return subprocess.Popen(args, cwd=root, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                            stderr=subprocess.PIPE, start_new_session=True)


def finish(proc, timeout):
    """Wait for the client and its whole family: (exit code or None, stderr, whether any hung)."""
    hung = False
    try:
        _, err = proc.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        hung = True
        err = b""
    deadline = time.time() + timeout
    while family(proc.pid) and time.time() < deadline:
        time.sleep(0.02)
    if family(proc.pid):
        hung = True
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except OSError:
            pass
        if proc.poll() is None:
            _, err = proc.communicate()
    return proc.returncode, err.decode("utf-8", "replace"), hung


class Scenario:
    """One tree, option set and direction: its template, the time a run takes, rsync's result."""

    def __init__(self, cfg, seed, options, keeps_parts, mode):
        self.seed, self.options, self.keeps_parts, self.mode = seed, options, keeps_parts, mode
        self.template = os.path.join(cfg.tmp, "template-%d" % seed)
        with cfg.lock:
            if not os.path.isdir(self.template):
                build(self.template + ".new", seed)
                os.rename(self.template + ".new", self.template)
        self.source = snapshot(os.path.join(self.template, "src"))
        self.before = snapshot(os.path.join(self.template, "dst"))
        # rsync's uninterrupted result, and how long the tool under test takes.
        root = self.fresh(cfg)
        started = time.time_ns()
        rc, err, _ = finish(start(argv(cfg.rsync, options, mode, root), root, cfg.env), 120)
        assert rc == 0, "rsync failed on a clean run: %s" % err
        self.reference = snapshot(os.path.join(root, "dst"))
        self.window = (started - 2 * 10**9, None)
        wipe(os.path.dirname(root))
        root = self.fresh(cfg)
        began = time.time()
        proc = start(argv(cfg.tool, options, mode, root), root, cfg.env)
        # The client's own life, not the wait for its family below.
        try:
            proc.wait(timeout=120)
        except subprocess.TimeoutExpired:
            pass
        self.duration = time.time() - began
        rc, err, _ = finish(proc, 120)
        self.clean = "exit %s: %s" % (rc, err.strip()[:300]) if rc != 0 else None
        wipe(os.path.dirname(root))

    def fresh(self, cfg):
        top = tempfile.mkdtemp(prefix="kill-", dir=cfg.tmp)
        root = os.path.join(top, "root")
        subprocess.run(["cp", "-a", "--reflink=auto", self.template, root], check=True)
        return root


def one(cfg, index):
    rng = random.Random(cfg.seed * 100_003 + index)
    options, keeps_parts = rng.choice(OPTIONS)
    mode = rng.choice(["local", "push", "pull"])
    key = (rng.randint(1, cfg.trees), tuple(options), mode)
    with cfg.lock:
        scenario = cfg.scenarios.get(key)
    if scenario is None:
        scenario = Scenario(cfg, key[0], options, keeps_parts, mode)
        with cfg.lock:
            cfg.scenarios[key] = scenario
    sig = rng.choice(SIGNALS)
    victim = rng.choice(["client", "server"]) if mode != "local" else "client"
    delay = rng.uniform(0, scenario.duration * 0.85)
    label = "case %d: %s %s, %s to the %s after %.0f ms of %.0f" % (
        index, mode, " ".join(options), sig.name, victim, delay * 1000, scenario.duration * 1000)
    if scenario.clean:
        return label, ["clean run failed: " + scenario.clean], False
    root = scenario.fresh(cfg)
    args = argv(cfg.tool, options, mode, root)
    proc = start(args, root, cfg.env)
    time.sleep(delay)
    target = proc.pid
    if victim == "server":
        servers = [pid for pid, line in family(proc.pid).items() if "--server" in line and pid != proc.pid]
        target = servers[-1] if servers else None
    finished = proc.poll() is not None or target is None
    if not finished:
        try:
            os.kill(target, sig)
        except OSError:
            finished = True
    rc, err, hung = finish(proc, 8)
    found = []
    if hung:
        found.append("hang: processes were still running 8 s after the signal")
    after = snapshot(os.path.join(root, "dst"))
    # A signal in the first instants, before the program has set up to catch it, ends it as it
    # ends any program; that is no fault while the destination is untouched.
    untouched = rc == -sig and not compare(scenario.before, after)
    if rc == 0:
        finished = True
    elif victim == "client" and sig != signal.SIGKILL and rc != 20 and not finished and not untouched:
        found.append("exit: %s, not 20 (%s)" % (rc, err.strip()[-200:]))
    known = set(scenario.source) | set(scenario.before)
    strays = sorted(p for p in after if p not in known and not p.startswith(".part") and "/.part" not in p)
    if strays and sig != signal.SIGKILL and not finished and "--delay-updates" not in options:
        found.append("temps: left %s" % ", ".join(strays[:4]))
    for path, entry in after.items():
        src, old = scenario.source.get(path), scenario.before.get(path)
        if entry["type"] != "file" or not src or src["type"] != "file" or entry["hash"] == src["hash"]:
            continue
        if entry["size"] == src["size"] and entry["mtime"] // 10**9 == src["mtime"] // 10**9:
            found.append("trust: %s has the source's size and time and other contents" % path)
        elif not scenario.keeps_parts and old and old["type"] == "file" and entry["hash"] != old["hash"]:
            found.append("whole: %s is neither the old file nor the new one" % path)
        elif not scenario.keeps_parts and not old and src["size"] > 512 * 1024:
            found.append("whole: new file %s is there in part (%d of %d bytes)" % (path, entry["size"], src["size"]))
    # Again, to the end.
    rc, err, hung = finish(start(args, root, cfg.env), 120)
    if rc != 0 or hung:
        found.append("rerun: exit %s%s: %s" % (rc, ", hung" if hung else "", err.strip()[-300:]))
    else:
        got = snapshot(os.path.join(root, "dst"))
        window = (scenario.window[0], time.time_ns() + 2 * 10**9)
        ignore = [p for p in got if p not in scenario.reference and p in strays] + [".part"]
        differences = compare(scenario.reference, got, window=window, ignore=ignore)
        found += ["converge: " + str(line) for line in differences[:6]]
        left = [p for p in got if p in strays and p not in scenario.reference]
        if left and cfg.v:
            found.append("note: the rerun kept the killed run's %s" % ", ".join(left[:3]))
    wipe(os.path.dirname(root))
    if cfg.v and found:
        found.append("      " + " ".join(map(shlex.quote, args)))
    return label, found, finished


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--xsync", required=True)
    parser.add_argument("--rsync", default="/usr/bin/rsync")
    parser.add_argument("-n", type=int, default=200, help="kill points")
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--trees", type=int, default=3, help="distinct trees to draw from")
    parser.add_argument("--jobs", type=int, default=3)
    parser.add_argument("--control", action="store_true", help="put rsync through the cases instead")
    parser.add_argument("-v", action="store_true")
    cfg = parser.parse_args()
    cfg.rsync = os.path.abspath(cfg.rsync)
    cfg.tool = cfg.rsync if cfg.control else os.path.abspath(cfg.xsync)
    cfg.tmp = tempfile.mkdtemp(prefix="xskill-")
    os.mkdir(os.path.join(cfg.tmp, "home"))
    cfg.env = tool_env(os.path.join(cfg.tmp, "home"))
    cfg.env.update(XSYNC_CONFIG="", XSYNC_FALLBACK="0")
    import threading
    cfg.lock, cfg.scenarios = threading.Lock(), {}
    failed = finished = 0
    try:
        with concurrent.futures.ThreadPoolExecutor(cfg.jobs) as pool:
            for label, found, done in pool.map(lambda index: one(cfg, index), range(cfg.n)):
                finished += done
                real = [line for line in found if not line.startswith(("note:", "      "))]
                if real:
                    failed += 1
                if found:
                    print(label)
                    for line in found:
                        print("    " + line)
                    sys.stdout.flush()
    finally:
        wipe(cfg.tmp)
    print("%d of %d kill points failed a check (%d copies had finished before the signal)" % (failed, cfg.n, finished))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())

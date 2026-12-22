#!/usr/bin/env python3
"""Runs that are cut short, and sources that change under a run.

    interrupt_test.py --xsync PATH [-n RUNS] [--seed N] [--size MIB]

Each of the RUNS copies a tree over an older one and is killed at a random point: the client, or
the whole group with the far side, by SIGKILL, SIGTERM or SIGINT; as a local copy, a push or a
pull. No file may then be half old and half new under its own name (except with --inplace or
--append, which promise nothing). The same command run again must end as an undisturbed run does,
with no temporary file left by it.

Then files that grow, shrink and are replaced while they are read: the run ends (0, 23 or 24),
the files that did not change are right, and once they hold still another run copies them.
"""

import argparse
import hashlib
import os
import random
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time

from difftest import FAKESSH, compare, snapshot, tool_env, wipe

OPTIONS = [["-a"], ["-a", "--delete"], ["-aH"], ["-az"], ["-a", "--partial"], ["-a", "--partial-dir=.part"], ["-a", "--delay-updates"],
           ["-a", "--inplace"], ["-a", "--no-W"], ["-a", "-b"], ["-aS"], ["-a", "--delete-after", "-c"]]


def block(rng, size):
    return rng.randbytes(size)


def build(root, seed, size):
    """A source, and an older destination that shares some of it."""
    rng = random.Random(seed)
    for top in ("src", "dst"):
        os.makedirs("%s/%s/sub/deep" % (root, top))
    for number in range(120):
        name = "%s/f%03d" % (rng.choice([".", "sub", "sub/deep"]), number)
        data = block(rng, rng.choice([0, 10, 3000, 70000]))
        with open("%s/src/%s" % (root, name), "wb") as file:
            file.write(data)
        if number % 3 == 0:
            with open("%s/dst/%s" % (root, name), "wb") as file:
                file.write(data[: len(data) // 2] + b"old")
    for number in range(3):
        data = block(rng, size)
        with open("%s/src/big%d" % (root, number), "wb") as file:
            file.write(data)
        with open("%s/dst/big%d" % (root, number), "wb") as file:
            file.write(data[: size // 3] + block(rng, 5000) + data[size // 3 + 5000: size - 100])
    os.link(root + "/src/big0", root + "/src/big0_again")
    os.symlink("big1", root + "/src/link")
    with open(root + "/dst/extra", "w") as file:
        file.write("extra")
    for folder, names, files in os.walk(root, topdown=False):
        for name in names + files:
            old = "/dst" in folder
            os.utime(os.path.join(folder, name), (1.4e9, 1.4e9) if old else (1.5e9, 1.5e9), follow_symlinks=False)
        os.utime(folder, (1.5e9, 1.5e9))


def command(binary, options, way, root):
    line = [binary] + options
    if way != "local":
        line += ["-e", FAKESSH, "--rsync-path=" + binary]
    source, dest = root + "/src/", root + "/dst/"
    return line + ["fakehost:" + source if way == "pull" else source, "fakehost:" + dest if way == "push" else dest]


def digests(top):
    found = {}
    for folder, _, files in os.walk(top):
        for name in files:
            path = os.path.join(folder, name)
            if not os.path.islink(path):
                with open(path, "rb") as file:
                    found[os.path.relpath(path, top)] = hashlib.sha256(file.read()).digest()
    return found


def group_gone(pid):
    """Wait for what is left of a killed client's group to notice and end."""
    for _ in range(300):
        try:
            os.killpg(pid, 0)
        except ProcessLookupError:
            return True
        time.sleep(0.05)
    os.killpg(pid, signal.SIGKILL)
    return False


def killed(number, cfg, whole, expected):
    rng = random.Random(cfg.seed + number)
    options, way = rng.choice(OPTIONS), rng.choice(["local", "push", "pull"])
    sign, everyone = rng.choice([signal.SIGKILL, signal.SIGTERM, signal.SIGINT]), rng.random() < 0.5
    root = os.path.join(cfg.tmp, "run%d" % number)
    shutil.copytree(cfg.tmp + "/model", root, symlinks=True)
    relink(root)
    line = command(cfg.xsync, options, way, root)
    old, new = digests(root + "/dst"), digests(root + "/src")
    problems = []
    child = subprocess.Popen(line, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=cfg.env,
                             start_new_session=True)
    time.sleep(rng.random() * whole * 1.1)
    if child.poll() is None:
        (os.killpg if everyone else os.kill)(child.pid, sign)
    child.wait()
    if not group_gone(child.pid):
        problems.append("the far side was still running 15 s after the client was killed")
    if "--inplace" not in options:
        for name, digest in digests(root + "/dst").items():
            # --partial keeps what had arrived under the file's name, and says so. A small file
            # the destination lacks is made under its own name: only SIGKILL leaves part of one,
            # without its time, for the next run.
            known = name in old or name in new and sign != signal.SIGKILL
            if known and digest not in (old.get(name), new.get(name)) and "--partial" not in options:
                problems.append("half written: " + name)
    done = subprocess.run(line, stdin=subprocess.DEVNULL, capture_output=True, env=cfg.env, timeout=120)
    if done.returncode != 0:
        problems.append("the run after it ended with %d: %s" % (done.returncode, done.stderr.decode()[:300]))
    # A killed process cannot tidy up, so its own temporary files may stay: nothing else may.
    result = snapshot(root + "/dst")
    want = expected[tuple(options)]
    stray = [path for path in result if path not in want]
    left = [path for path in stray if sign == signal.SIGKILL and os.path.basename(path).startswith(".")]
    if stray and stray != left and sorted(stray) != sorted(left):
        problems.append("left behind: " + ", ".join(sorted(set(stray) - set(left))[:5]))
    lacking = [path for path in want if path not in result]
    wrong = [path for path in want if path in result and result[path].get("hash") != want[path].get("hash")]
    if lacking or wrong:
        problems.append("after the second run: missing %s, wrong %s" % (lacking[:5], wrong[:5]))
    wipe(root)
    return problems and ["%s %s, signal %d to %s:" % (way, " ".join(options), sign, "the group" if everyone else "the client")] + problems


def relink(root):
    """copytree makes a hard link two files."""
    os.unlink(root + "/src/big0_again")
    os.link(root + "/src/big0", root + "/src/big0_again")


def changing(way, options, cfg):
    """Sources that do not hold still."""
    root = tempfile.mkdtemp(prefix="changing", dir=cfg.tmp)
    os.makedirs(root + "/src")
    os.makedirs(root + "/dst")
    size = 24 << 20
    for name in ("steady", "grows", "shrinks", "replaced", "goes"):
        with open(root + "/src/" + name, "wb") as file:
            file.write(os.urandom(size))
    stop = threading.Event()

    def disturb():
        turn = 0
        while not stop.is_set():
            turn += 1
            with open(root + "/src/grows", "ab") as file:
                file.write(b"more" * 5000)
            try:
                os.truncate(root + "/src/shrinks", max(1000, size - turn * 200000))
            except OSError:
                pass
            if turn % 5 == 0:
                with open(root + "/src/.new", "wb") as file:
                    file.write(os.urandom(size // 2))
                os.rename(root + "/src/.new", root + "/src/replaced")
            if turn == 8 and os.path.exists(root + "/src/goes"):
                os.unlink(root + "/src/goes")
            time.sleep(0.01)

    thread = threading.Thread(target=disturb)
    line = command(cfg.xsync, options, way, root)
    thread.start()
    problems = []
    try:
        done = subprocess.run(line, stdin=subprocess.DEVNULL, capture_output=True, env=cfg.env, timeout=120)
        if done.returncode not in (0, 23, 24):
            problems.append("exit code %d: %s" % (done.returncode, done.stderr.decode()[:300]))
    except subprocess.TimeoutExpired:
        problems.append("did not end")
    stop.set()
    thread.join()
    want, have = digests(root + "/src"), digests(root + "/dst")
    if have.get("steady") != want["steady"]:
        problems.append("the file that did not change is wrong")
    # By contents: one replaced within the second its copy is dated by looks unchanged.
    done = subprocess.run(line + ["-c"], stdin=subprocess.DEVNULL, capture_output=True, env=cfg.env, timeout=120)
    have = digests(root + "/dst")
    if done.returncode != 0 or any(have.get(name) != digest for name, digest in want.items()):
        problems.append("a second run did not settle it (%d): %s" % (done.returncode, done.stderr.decode()[:300]))
    stray = [name for name in have if name.startswith(".") and name != ".new"]
    if stray:
        problems.append("left behind: " + ", ".join(stray))
    wipe(root)
    return problems and ["changing sources, %s %s:" % (way, " ".join(options))] + problems


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--xsync", required=True)
    parser.add_argument("--rsync", default="/usr/bin/rsync")
    parser.add_argument("-n", type=int, default=200, help="runs to kill")
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--size", type=int, default=6, help="MiB in each of the three large files")
    cfg = parser.parse_args()
    cfg.xsync = os.path.abspath(cfg.xsync)
    os.umask(0o022)
    cfg.tmp = tempfile.mkdtemp(prefix="xsinterrupt-")
    os.mkdir(cfg.tmp + "/home")
    cfg.env = tool_env(cfg.tmp + "/home")
    failed = 0
    try:
        build(cfg.tmp + "/model", cfg.seed, cfg.size << 20)
        # What rsync makes of each set of options, left alone; and how long xs takes.
        expected, longest = {}, 0
        for options in OPTIONS:
            for binary in (cfg.rsync, cfg.xsync):
                root = cfg.tmp + "/whole"
                shutil.copytree(cfg.tmp + "/model", root, symlinks=True)
                relink(root)
                began = time.time()
                before = time.time_ns() - 2 * 10**9
                subprocess.run(command(binary, options, "local", root), check=True, env=cfg.env, stdout=subprocess.DEVNULL)
                longest = max(longest, time.time() - began) if binary == cfg.xsync else longest
                result = snapshot(root + "/dst")
                if binary == cfg.rsync:
                    expected[tuple(options)], start = result, before
                elif compare(expected[tuple(options)], result, window=(start, time.time_ns() + 10**9)):
                    failed += 1
                    print("undisturbed, %s: not as rsync leaves it" % " ".join(options))
                wipe(root)
        for number in range(cfg.n):
            problems = killed(number, cfg, longest, expected)
            if problems:
                failed += 1
                print("run %d: %s" % (number, "\n    ".join(problems)))
        for way in ("local", "push", "pull"):
            for options in (["-a"], ["-a", "--inplace"], ["-a", "--no-W"]):
                problems = changing(way, options, cfg)
                if problems:
                    failed += 1
                    print("\n    ".join(problems))
    finally:
        wipe(cfg.tmp)
    print("%d runs killed, 9 with changing sources: %d wrong" % (cfg.n, failed))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())

#!/usr/bin/env python3
"""bigfiles.py - files past 4 GiB, sparse files, and files that change while they are copied (Q-09).

Every case runs once with rsync and once with xs on the same starting state, and is checked by
its own rule, then against rsync:

  past 4 GiB   a 4.5 GiB file that is mostly holes, with data at the start, across the 2 GiB and
               4 GiB offsets, and at the end: copied fresh, with -S, by delta over an older
               copy, with --inplace, and with --append-verify, locally and through fakessh.sh
  sparse       a gigabyte of nothing but a hole, with and without -S
  growing      a file appended to while it is sent
  shrinking    a file cut short while it is sent

For the last two neither program's result is fixed, so the rule is what a later run relies on: a
destination file with the source's size and time has the source's contents, and a second run,
once the source is still, ends with 0 and an equal tree.

    bigfiles.py --xsync path/to/xs-rs [--only NAME] [-v]

It needs about 1 GiB of real disk space and a filesystem with sparse files; on one that does not
keep holes (the probe says so) the allocation checks are skipped.
"""

import argparse
import hashlib
import os
import subprocess
import sys
import tempfile
import threading
import time

from difftest import FAKESSH, rnd, tool_env, wipe

MB = 1 << 20
GB = 1 << 30
WHEN = 1_600_000_000
BIG = 4 * GB + 512 * MB
# Where the big file has data: its start, both sides of 2 GiB and of 4 GiB, and its end.
ISLANDS = [(0, 3 * MB), (2 * GB - MB, 2 * MB), (4 * GB - MB, 2 * MB), (4 * GB + 100 * MB, 5 * MB), (BIG - MB, MB)]


def digest(path):
    """A hash of a file that skips its holes where the filesystem reports them."""
    h = hashlib.blake2b(digest_size=16)
    with open(path, "rb") as f:
        size = os.fstat(f.fileno()).st_size
        h.update(b"%d:" % size)
        at = 0
        while at < size:
            try:
                data = os.lseek(f.fileno(), at, os.SEEK_DATA)
            except OSError:
                break
            hole = os.lseek(f.fileno(), data, os.SEEK_HOLE)
            f.seek(data)
            left = hole - data
            while left > 0:
                chunk = f.read(min(left, 4 * MB))
                if not chunk:
                    break
                # Zeros are a hole wherever they lie, so two layouts of one file hash alike.
                if chunk.count(0) != len(chunk):
                    h.update(b"%d:" % (data + (hole - data - left)))
                    h.update(chunk)
                left -= len(chunk)
            at = hole
    return h.hexdigest()


def allocated(path):
    return os.stat(path).st_blocks * 512


def big(path, seed=1, change=None):
    """The 4.5 GiB file; `change` is (offset, length) of bytes that differ, for an older copy."""
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f:
        f.truncate(BIG)
        for index, (offset, length) in enumerate(ISLANDS):
            os.pwrite(f.fileno(), rnd(seed * 100 + index, length), offset)
        if change:
            os.pwrite(f.fileno(), rnd(999, change[1]), change[0])
    os.utime(path, (WHEN, WHEN))


class Case:
    def __init__(self, name, options, mode="local", setup=None, during=None, check=None, settle=False, slow=False):
        self.name, self.options, self.mode = name, options, mode
        self.setup, self.during, self.check, self.settle, self.slow = setup, during, check, settle, slow


def fresh_big(root):
    big(os.path.join(root, "src/big.bin"))


def older_big(root):
    fresh_big(root)
    big(os.path.join(root, "dst/big.bin"), change=(4 * GB + 101 * MB, MB))
    os.utime(os.path.join(root, "dst/big.bin"), (WHEN - 1000, WHEN - 1000))


def prefix_big(root):
    """The destination has the first 4 GiB and a megabyte, as an interrupted copy leaves it."""
    fresh_big(root)
    big(os.path.join(root, "dst/big.bin"))
    os.truncate(os.path.join(root, "dst/big.bin"), 4 * GB + MB)
    os.utime(os.path.join(root, "dst/big.bin"), (WHEN - 1000, WHEN - 1000))


def hole(root):
    path = os.path.join(root, "src/hole.bin")
    os.makedirs(os.path.dirname(path))
    with open(path, "wb") as f:
        f.truncate(GB)
    os.utime(path, (WHEN, WHEN))


def changing(root):
    path = os.path.join(root, "src/live.bin")
    os.makedirs(os.path.dirname(path))
    with open(path, "wb") as f:
        # More than either program reads ahead of a limited link, so the change lands while
        # the file is being read (xs queues about 50 MiB).
        f.write(rnd(5, 256 * MB))
    with open(os.path.join(root, "src/still.bin"), "wb") as f:
        f.write(rnd(6, 2 * MB))
    os.utime(path, (WHEN, WHEN))


def grow(root, stop):
    with open(os.path.join(root, "src/live.bin"), "ab") as f:
        while not stop.wait(0.05):
            f.write(rnd(7, 256 * 1024))
            f.flush()


def shrink(root, stop):
    if not stop.wait(1.0):
        os.truncate(os.path.join(root, "src/live.bin"), MB)


def same_contents(cfg, root, rc, _other):
    problems = [] if rc == 0 else ["exit %s" % rc]
    for name in os.listdir(os.path.join(root, "src")):
        src, dst = os.path.join(root, "src", name), os.path.join(root, "dst", name)
        if not os.path.exists(dst):
            problems.append("%s is missing" % name)
        elif digest(src) != digest(dst):
            problems.append("%s differs (%d and %d bytes)" % (name, os.path.getsize(src), os.path.getsize(dst)))
        elif int(os.stat(src).st_mtime) != int(os.stat(dst).st_mtime):
            problems.append("%s has another time" % name)
    return problems


def sparse_too(cfg, root, rc, other):
    problems = same_contents(cfg, root, rc, other)
    if cfg.holes:
        for name in os.listdir(os.path.join(root, "dst")):
            src, dst = os.path.join(root, "src", name), os.path.join(root, "dst", name)
            if allocated(dst) > allocated(src) + 64 * MB:
                problems.append("%s takes %d MiB on disk, the source %d" % (name, allocated(dst) // MB, allocated(src) // MB))
    return problems


def same_inode(cfg, root, rc, other):
    problems = same_contents(cfg, root, rc, other)
    if os.stat(os.path.join(root, "dst/big.bin")).st_ino != cfg.inode:
        problems.append("--inplace made a new file")
    return problems


def trusted(cfg, root, rc, _other):
    """After a copy of a file that was changing: nothing a later run would wrongly take as done."""
    problems = []
    for name in os.listdir(os.path.join(root, "src")):
        src, dst = os.path.join(root, "src", name), os.path.join(root, "dst", name)
        if not os.path.exists(dst):
            continue
        s, d = os.stat(src), os.stat(dst)
        if s.st_size == d.st_size and int(s.st_mtime) == int(d.st_mtime) and digest(src) != digest(dst):
            problems.append("%s has the source's size and time and other contents" % name)
    if isinstance(rc, str) or rc not in (0, 23, 24):
        problems.append("exit %s" % rc)
    return problems


CASES = [
    Case("past4g-fresh-local", ["-a"], setup=fresh_big, check=same_contents, slow=True),
    Case("past4g-fresh-push", ["-a"], "push", setup=fresh_big, check=same_contents, slow=True),
    Case("past4g-fresh-pull", ["-a"], "pull", setup=fresh_big, check=same_contents, slow=True),
    Case("past4g-sparse", ["-aS"], setup=fresh_big, check=sparse_too, slow=True),
    Case("past4g-delta-push", ["-a", "--no-W", "--stats"], "push", setup=older_big, check=same_contents, slow=True),
    Case("past4g-inplace", ["-a", "--inplace", "--no-W"], setup=older_big, check=same_inode, slow=True),
    Case("past4g-append-pull", ["-a", "--append-verify"], "pull", setup=prefix_big, check=same_contents, slow=True),
    Case("past4g-partial", ["-a", "--partial"], "push", setup=prefix_big, check=same_contents, slow=True),
    Case("sparse-gigabyte", ["-a"], setup=hole, check=same_contents),
    Case("sparse-gigabyte-S", ["-aS"], "push", setup=hole, check=sparse_too),
    Case("growing-local", ["-a", "--bwlimit=30m"], setup=changing, during=grow, check=trusted, settle=True),
    Case("growing-push", ["-a", "--bwlimit=30m"], "push", setup=changing, during=grow, check=trusted, settle=True),
    Case("growing-pull-inplace", ["-a", "--inplace", "--bwlimit=30m"], "pull", setup=changing, during=grow, check=trusted, settle=True),
    Case("shrinking-local", ["-a", "--bwlimit=30m"], setup=changing, during=shrink, check=trusted, settle=True),
    Case("shrinking-push", ["-a", "--bwlimit=30m"], "push", setup=changing, during=shrink, check=trusted, settle=True),
    Case("shrinking-pull-partial", ["-a", "--partial", "--bwlimit=30m"], "pull", setup=changing, during=shrink, check=trusted, settle=True),
]


def argv(binary, case, root):
    args = [binary] + case.options
    src, dst = "src/", "dst"
    if case.mode != "local":
        args += ["-e", FAKESSH, "--rsync-path=" + binary]
    if case.mode == "push":
        dst = "fake:" + os.path.join(root, "dst")
    elif case.mode == "pull":
        src = "fake:" + os.path.join(root, "src") + "/"
    return args + [src, dst]


def run(args, root, env, timeout):
    proc = subprocess.Popen(args, cwd=root, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE, start_new_session=True)
    try:
        out, err = proc.communicate(timeout=timeout)
        return proc.returncode, out.decode("utf-8", "replace"), err.decode("utf-8", "replace")
    except subprocess.TimeoutExpired:
        os.killpg(proc.pid, 9)
        out, err = proc.communicate()
        return "timeout after %ds" % timeout, out.decode("utf-8", "replace"), err.decode("utf-8", "replace")


def literal(out):
    for line in out.splitlines():
        if line.startswith("Literal data:"):
            return int(line.split()[2].replace(",", ""))
    return None


def one(cfg, case, binary):
    top = tempfile.mkdtemp(prefix="big-", dir=cfg.tmp)
    root = os.path.join(top, "root")
    os.makedirs(os.path.join(root, "dst"))
    case.setup(root)
    target = os.path.join(root, "dst/big.bin")
    cfg.inode = os.stat(target).st_ino if os.path.exists(target) else 0
    stop = threading.Event()
    helper = threading.Thread(target=case.during, args=(root, stop)) if case.during else None
    if helper:
        helper.start()
    began = time.time()
    rc, out, err = run(argv(binary, case, root), root, cfg.env, cfg.timeout)
    took = time.time() - began
    if helper:
        stop.set()
        helper.join()
    problems = case.check(cfg, root, rc, None)
    state = []
    if case.during:
        # What the first run left, for the report: neither program's result is fixed here.
        for name in sorted(os.listdir(os.path.join(root, "src"))):
            src, dst = os.path.join(root, "src", name), os.path.join(root, "dst", name)
            if not os.path.exists(dst):
                state.append("%s absent" % name)
            else:
                same = "equal" if digest(src) == digest(dst) else "not equal"
                state.append("%s %d of %d bytes, %s" % (name, os.path.getsize(dst), os.path.getsize(src), same))
    sent = literal(out)
    if "--stats" in case.options and (sent is None or sent > 64 * MB):
        problems.append("delta sent %s bytes of literal data for one changed megabyte" % sent)
    if case.settle:
        # The source is still now: a second run must finish the job.
        unlimited = [arg for arg in argv(binary, case, root) if not arg.startswith("--bwlimit")]
        again, _, err2 = run(unlimited, root, cfg.env, cfg.timeout)
        if again != 0:
            problems.append("second run: exit %s: %s" % (again, err2.strip()[-200:]))
        problems += ["second run: " + line for line in same_contents(cfg, root, 0, None)]
    wipe(top)
    return rc, problems, took, err.strip(), state


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--xsync", required=True)
    parser.add_argument("--rsync", default="/usr/bin/rsync")
    parser.add_argument("--only", help="run the cases whose name contains this")
    parser.add_argument("--quick", action="store_true", help="leave out the 4.5 GiB cases")
    parser.add_argument("--timeout", type=int, default=600)
    parser.add_argument("-v", action="store_true")
    cfg = parser.parse_args()
    cfg.tmp = tempfile.mkdtemp(prefix="xsbig-")
    os.mkdir(os.path.join(cfg.tmp, "home"))
    cfg.env = tool_env(os.path.join(cfg.tmp, "home"))
    cfg.env.update(XSYNC_CONFIG="", XSYNC_FALLBACK="0")
    # Does this filesystem keep holes, and does it store written zeros as data?
    probe = os.path.join(cfg.tmp, "probe")
    with open(probe, "wb") as f:
        f.truncate(64 * MB)
    cfg.holes = allocated(probe) < 8 * MB
    failed = 0
    try:
        for case in CASES:
            if cfg.only and cfg.only not in case.name or cfg.quick and case.slow:
                continue
            results = {}
            for label, binary in (("rsync", os.path.abspath(cfg.rsync)), ("xs", os.path.abspath(cfg.xsync))):
                results[label] = one(cfg, case, binary)
            (rc_a, bad_a, took_a, err_a, state_a), (rc_b, bad_b, took_b, err_b, state_b) = results["rsync"], results["xs"]
            # rsync's own failure of a rule is its habit, reported and not counted.
            ok = not bad_b and (case.settle or rc_a == rc_b)
            failed += not ok
            print("%s %-24s rsync exit %s in %.1fs, xs exit %s in %.1fs" % ("PASS" if ok else "FAIL", case.name, rc_a, took_a, rc_b, took_b))
            for who, bad, err, state in (("rsync", bad_a, err_a, state_a), ("xs", bad_b, err_b, state_b)):
                if state and cfg.v:
                    print("     %s left: %s" % (who, "; ".join(state)))
                for line in bad:
                    print("     %s: %s" % (who, line))
                if err and (bad or cfg.v):
                    print("     %s said: %s" % (who, err[-300:].replace("\n", " | ")))
            sys.stdout.flush()
    finally:
        wipe(cfg.tmp)
    print("%d failed%s" % (failed, "" if cfg.holes else " (no sparse files here: allocation not checked)"))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())

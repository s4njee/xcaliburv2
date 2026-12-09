#!/usr/bin/env python3
"""Differential test of the xsv5 no-op path against rsync's dry run.

Builds a small tree A, copies it to B with rsync -a, then applies one mutation at a time and
checks that `xsv5 noop A B` reports exactly the paths `rsync -ani --delete A/ B/` would
touch (reduced to the topmost changed path), for both -a and -c. After each case B is
resynced with rsync and both tools must agree that nothing is left to do. Run it with the
journal (default on macOS) and with --no-journal to cover the walk path.

  python3 tests/noop_test.py --bin target/release/xsv5 --work DIR [--rsync PATH] [--no-journal]
"""

import argparse
import os
import shutil
import subprocess
import sys
import time


def run(cmd, **kw):
    return subprocess.run(cmd, capture_output=True, text=True, **kw)


def minimal(paths, created_or_deleted_dirs):
    """Drops every path that lies below a directory created or deleted as a whole."""
    out = set()
    for p in paths:
        parts = p.rstrip("/").split("/")
        if any("/".join(parts[:i]) + "/" in created_or_deleted_dirs for i in range(1, len(parts))):
            continue
        out.add(p.rstrip("/"))
    return out


def rsync_changes(rsync, a, b, checksum):
    flags = "-anic" if checksum else "-ani"
    r = run([rsync, flags, "--delete", a + "/", b + "/"])
    if r.returncode != 0:
        sys.exit(f"rsync failed: {r.stderr}")
    paths, whole = set(), set()
    for line in r.stdout.splitlines():
        if line.startswith("*deleting"):
            p = line.split(None, 1)[1]
            paths.add(p)
            if p.endswith("/"):
                whole.add(p)
            continue
        code, p = line[:11], line[12:]
        if code[1] == "L":
            p = p.split(" -> ", 1)[0]
        if p == "./":
            if code.strip(".d") or "t" in code or "p" in code:
                paths.add(".")
            continue
        if code[0] == "c" and code[1] == "d" and "+" in code:
            whole.add(p)
        # Itemized lines with nothing but dots after the type are attribute-free updates.
        if code[2:].strip(".") or code[0] in "<>ch":
            paths.add(p)
    return minimal(paths, whole)


REMOTE = []


def xsv5_changes(xsv5, a, b, checksum, extra):
    if REMOTE:
        extra = extra + ["-e", REMOTE[0], "--remote-bin", xsv5]
        b = "fakehost:" + b
    cmd = [xsv5, "noop", "--max-lines", "100000", "--stats"] + extra + (["-c"] if checksum else []) + [a, b]
    r = run(cmd)
    if r.returncode not in (0, 1):
        sys.exit(f"xsv5 failed ({r.returncode}): {r.stdout}{r.stderr}")
    paths = set()
    for line in r.stdout.splitlines():
        if line[:2] in ("+ ", "- ", "~ "):
            p = line[2:].split(" (", 1)[0]
            paths.add("." if p == "./" else p.rstrip("/"))
    return paths, r.returncode == 0, r.stderr


def write(p, data, mtime=None):
    os.makedirs(os.path.dirname(p), exist_ok=True)
    with open(p, "w") as f:
        f.write(data)
    if mtime is not None:
        os.utime(p, (mtime, mtime))


def build(a):
    for d in range(4):
        for s in range(3):
            for f in range(5):
                write(f"{a}/d{d}/s{s}/f{f}.txt", f"file {d}/{s}/{f}\n" * (f + 1))
    write(f"{a}/top.txt", "top\n")
    os.symlink("d0/s0/f0.txt", f"{a}/link")
    os.makedirs(f"{a}/empty")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True)
    ap.add_argument("--work", required=True)
    ap.add_argument("--rsync", default=shutil.which("rsync"))
    ap.add_argument("--no-journal", action="store_true")
    ap.add_argument("--rsh", help="run the destination side through this remote shell, as host:path")
    args = ap.parse_args()
    xsv5 = os.path.abspath(args.bin)
    extra = ["--no-journal"] if args.no_journal else []
    if args.rsh:
        REMOTE.append(args.rsh)
    work = os.path.realpath(args.work)
    shutil.rmtree(work, ignore_errors=True)
    os.makedirs(work)
    os.environ["XSV5_CACHE"] = os.path.join(work, "cache")
    a, b, outside = f"{work}/A", f"{work}/B", f"{work}/outside"
    os.makedirs(outside)
    build(a)
    write(f"{outside}/linked.txt", "shared\n")
    os.link(f"{outside}/linked.txt", f"{a}/d1/hard.txt")
    run([args.rsync, "-aH", a + "/", b + "/"])

    def check(name, expect_change):
        failures = []
        for checksum in (False, True):
            want = rsync_changes(args.rsync, a, b, checksum)
            got, noop, stats = xsv5_changes(xsv5, a, b, checksum, extra)
            tag = f"{name} [{'-c' if checksum else '-a'}]"
            if got != want:
                failures.append(f"{tag}: xsv5 {sorted(got)} != rsync {sorted(want)}\n    {stats.strip()}")
            elif noop != (not want):
                failures.append(f"{tag}: exit status says no-op={noop}, rsync found {sorted(want)}")
            elif expect_change is not None and bool(want) != expect_change[checksum]:
                failures.append(f"{tag}: expected change={expect_change[checksum]}, rsync found {sorted(want)}")
            else:
                mode = [w for w in stats.split() if w.startswith("mode=")]
                print(f"ok   {tag}: {sorted(got) if got else 'no-op'}  {' '.join(mode)}")
        for f in failures:
            print("FAIL " + f)
        # Bring B back in line and require both tools to agree on a no-op.
        run([args.rsync, "-aHc", "--delete", a + "/", b + "/"])
        for checksum in (False, True):
            got, noop, stats = xsv5_changes(xsv5, a, b, checksum, extra)
            if not noop or rsync_changes(args.rsync, a, b, checksum):
                failures.append(f"{name}: after resync xsv5 still sees {sorted(got)}\n    {stats.strip()}")
                print("FAIL " + failures[-1])
        return failures

    both = {False: True, True: True}
    only_c = {False: False, True: True}
    none = {False: False, True: False}
    cases = []

    def case(name, expect):
        def deco(fn):
            cases.append((name, expect, fn))
            return fn
        return deco

    @case("baseline", none)
    def _():
        pass

    @case("touch file", both)
    def _():
        os.utime(f"{a}/d0/s0/f1.txt", (1_600_000_000, 1_600_000_000))

    @case("same size, same mtime, new content", only_c)
    def _():
        p = f"{a}/d0/s1/f2.txt"
        st = os.stat(p)
        data = open(p).read()
        write(p, data.replace("file", "FILE"), mtime=None)
        os.utime(p, ns=(st.st_atime_ns, st.st_mtime_ns))

    @case("append", both)
    def _():
        with open(f"{a}/d2/s2/f4.txt", "a") as f:
            f.write("more\n")

    @case("chmod file", both)
    def _():
        os.chmod(f"{a}/d1/s0/f0.txt", 0o600)

    @case("new file", both)
    def _():
        write(f"{a}/d3/s1/new.txt", "new\n")

    @case("delete file", both)
    def _():
        os.unlink(f"{a}/d3/s2/f3.txt")

    @case("new nested subtree", both)
    def _():
        for i in range(3):
            write(f"{a}/d0/fresh/deeper/n{i}.txt", f"{i}\n")

    @case("remove subtree", both)
    def _():
        shutil.rmtree(f"{a}/d2/s1")

    @case("rename file", both)
    def _():
        os.rename(f"{a}/d1/s1/f1.txt", f"{a}/d1/s1/renamed.txt")

    @case("move directory within tree", both)
    def _():
        os.rename(f"{a}/d3/s0", f"{a}/d1/moved")

    @case("move file in from outside", both)
    def _():
        write(f"{outside}/incoming.txt", "incoming\n")
        os.rename(f"{outside}/incoming.txt", f"{a}/d0/incoming.txt")

    @case("move file out of tree", both)
    def _():
        os.rename(f"{a}/d0/s2/f0.txt", f"{outside}/gone.txt")

    @case("retarget symlink", both)
    def _():
        os.unlink(f"{a}/link")
        os.symlink("top.txt", f"{a}/link")

    @case("file replaced by directory", both)
    def _():
        os.unlink(f"{a}/top.txt")
        write(f"{a}/top.txt/inner.txt", "inner\n")

    @case("extra file on destination", both)
    def _():
        write(f"{b}/d1/s2/extra.txt", "extra\n")

    @case("hardlink changed through outside path", both)
    def _():
        with open(f"{outside}/linked.txt", "a") as f:
            f.write("changed outside\n")

    @case("change through data-volume firmlink path", both)
    def _():
        alias = "/System/Volumes/Data" + a
        if not os.path.isdir(alias):
            print("skip firmlink alias: not present")
            os.utime(f"{a}/d0/s0/f3.txt", (1_600_000_001, 1_600_000_001))
            return
        os.utime(f"{alias}/d0/s0/f3.txt", (1_600_000_001, 1_600_000_001))

    @case("chmod root", both)
    def _():
        os.chmod(a, 0o700)

    @case("rewrite within the racy window, mtime restored", only_c)
    def _():
        # Index right after a write, then change content again with the same size and mtime.
        p = f"{a}/d1/s2/f1.txt"
        write(p, "racy one\n")
        run([args.rsync, "-a", a + "/", b + "/"])
        run([xsv5, "noop", "-c"] + extra + [a, b])
        st = os.stat(p)
        write(p, "racy two\n")
        os.utime(p, ns=(st.st_atime_ns, st.st_mtime_ns))

    @case("burst of changes right before the run", both)
    def _():
        for i in range(200):
            write(f"{a}/d2/burst/b{i}.txt", f"{i}\n")

    failures = []
    for name, expect, fn in cases:
        fn()
        failures += check(name, expect)
    print(f"\n{len(cases)} cases, {len(failures)} failure(s)")
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()

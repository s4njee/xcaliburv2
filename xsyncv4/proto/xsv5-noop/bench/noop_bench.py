#!/usr/bin/env python3
"""No-op benchmark: xsv5's index/Merkle path against rsync, xs-c++ and xs-rs.

Every arm runs a real no-op over identical trees (the lab's real-congress corpus by default),
in rotating order per block, with block 0 discarded as warm-up. Wall time includes process
start, ssh session setup and remote exit, as in the lab's wall_s. Each sample is checked to be
a no-op: xsv5 by exit status, the others by their --stats transfer count.

  python3 bench/noop_bench.py --cell push --blocks 9 [--checksum]
  python3 bench/noop_bench.py --cell local --blocks 9 [--checksum]
"""

import argparse
import json
import os
import re
import statistics
import subprocess
import sys
import time

HOME = os.path.expanduser("~")
LAB = f"{HOME}/benchmarks/xsbench.noindex"
SRC = f"{LAB}/corpora/real-congress"
HOST = "192.168.2.3"
RSH = "ssh -oBatchMode=yes -oCompression=no -oControlMaster=no -oConnectTimeout=10"
XS_CPP = ("cc8288d4f08c", f"{LAB}/bin/xs-cc8288d4f08c", "/home/sanjee/xsbench/bin/xs-cc8288d4f08c")
XS_RS = ("ac1aeef00c80-rs", f"{LAB}/bin/xs-ac1aeef00c80-rs", "/home/sanjee/xsbench/bin/xs-ac1aeef00c80-rs")
XSV5 = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "target", "release", "xsv5")
XSV5_REMOTE = "/home/sanjee/xsv5-bench/bin/xsv5"
RSYNC = "/opt/homebrew/bin/rsync"


def arms(cell, checksum, dst):
    c = ["-c"] if checksum else []
    xs_fixed = ["--stats", "--no-fallback", "--no-progress"]
    if cell == "push":
        target = f"{HOST}:{dst}/"
        return {
            "rsync": [RSYNC, "-a", *c, "--stats", "-e", RSH, SRC + "/", target],
            "xs-cpp": [XS_CPP[1], "-a", "-j4", *c, *xs_fixed, "-e", RSH, f"--rsync-path={XS_CPP[2]}", SRC + "/", target],
            "xs-rs": [XS_RS[1], "-a", *c, *xs_fixed, "-e", RSH, f"--rsync-path={XS_RS[2]}", SRC + "/", target],
            "xsv5-walk": [XSV5, "noop", "-q", "--stats", "--no-journal", *c, "-e", RSH, "--remote-bin", XSV5_REMOTE, SRC, f"{HOST}:{dst}"],
            "xsv5": [XSV5, "noop", "-q", "--stats", *c, "-e", RSH, "--remote-bin", XSV5_REMOTE, SRC, f"{HOST}:{dst}"],
        }
    return {
        "rsync": [RSYNC, "-a", *c, "--stats", SRC + "/", dst + "/"],
        "xs-cpp": [XS_CPP[1], "-a", "-j4", *c, *xs_fixed, SRC + "/", dst + "/"],
        "xs-rs": [XS_RS[1], "-a", *c, *xs_fixed, SRC + "/", dst + "/"],
        "xsv5-walk": [XSV5, "noop", "-q", "--stats", "--no-journal", *c, SRC, dst],
        "xsv5": [XSV5, "noop", "-q", "--stats", *c, SRC, dst],
    }


RUNNER_STATUS = f"{LAB}/runs/runner-status.json"


def lab_busy():
    """True while the lab runner has a run going or queued. The benchmark never runs alongside
    one: it stops instead, so neither skews the other."""
    try:
        with open(RUNNER_STATUS) as f:
            st = json.load(f)
    except (OSError, ValueError):
        return False
    return st.get("state") == "running" or st.get("queue_pending", 0) > 0


TRANSFERRED = re.compile(r"Number of regular files transferred:\s*([\d,]+)")


def is_noop(name, proc):
    if name.startswith("xsv5"):
        return proc.returncode == 0
    m = TRANSFERRED.search(proc.stdout + proc.stderr)
    # xs-rs prints no stats for local copies; the trees are verified identical before the run.
    return proc.returncode == 0 and (m is None or m.group(1).replace(",", "") == "0")


def abort(args, table, log, why):
    print(f"ABORT: {why}", file=sys.stderr, flush=True)
    if args.out:
        with open(args.out, "w") as f:
            json.dump({"cell": args.cell, "checksum": args.checksum, "aborted": why, "argv": table, "log": log}, f, indent=1)
    sys.exit(3)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--cell", choices=["push", "local"], required=True)
    ap.add_argument("--blocks", type=int, default=9)
    ap.add_argument("--checksum", action="store_true")
    ap.add_argument("--dst", help="destination tree (default per cell)")
    ap.add_argument("--only", help="comma-separated arm names")
    ap.add_argument("--out", help="write samples as JSON here")
    args = ap.parse_args()
    dst = args.dst or ("/home/sanjee/xsv5-bench/real-congress" if args.cell == "push" else f"{HOME}/xsv5-bench/real-congress")
    table = arms(args.cell, args.checksum, dst)
    if args.only:
        table = {k: v for k, v in table.items() if k in args.only.split(",")}
    names = list(table)
    samples = {n: [] for n in names}
    log = []
    for block in range(args.blocks):
        order = names[block % len(names):] + names[: block % len(names)]
        for n in order:
            if lab_busy():
                abort(args, table, log, f"lab runner became busy before block {block} {n}")
            t = time.perf_counter()
            p = subprocess.run(table[n], capture_output=True, text=True, stdin=subprocess.DEVNULL)
            wall = time.perf_counter() - t
            if lab_busy():
                abort(args, table, log, f"lab runner became busy during block {block} {n}; sample discarded")
            ok = is_noop(n, p)
            entry = {"block": block, "arm": n, "wall_s": wall, "noop": ok, "rc": p.returncode}
            if n.startswith("xsv5"):
                entry["stats"] = p.stderr.strip()
            log.append(entry)
            if not ok:
                print(f"block {block} {n}: NOT a no-op (rc={p.returncode})\n{p.stdout[-800:]}{p.stderr[-800:]}", file=sys.stderr)
                sys.exit(1)
            if block > 0:
                samples[n].append(wall)
            print(f"block {block} {n:10s} {wall:8.3f}s{'  (warm-up)' if block == 0 else ''}", flush=True)
    base = statistics.median(samples["rsync"]) if "rsync" in samples else None
    mode = "-ac" if args.checksum else "-a"
    print(f"\nreal-congress {args.cell} {mode} no-op, {args.blocks - 1} blocks (median [min, max] wall)")
    for n in names:
        s = samples[n]
        med = statistics.median(s)
        rel = f"{med / base:6.3f}x rsync" if base else ""
        print(f"  {n:10s} {med:8.3f}s  [{min(s):.3f}, {max(s):.3f}]  {rel}")
    if args.out:
        with open(args.out, "w") as f:
            json.dump({"cell": args.cell, "checksum": args.checksum, "dst": dst, "argv": table, "log": log}, f, indent=1)


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Runs the no-op benchmark once the lab is genuinely free, and never alongside it.

Waits until --not-before (default: the end of the T19 fill, Sunday 2026-10-25 07:00 Central),
then until the lab runner has been idle with nothing queued for --quiet-s seconds. It verifies
that the benchmark trees still match the corpus, runs the four cells (push and local, -a and
-ac), then samples the journal replay cost. Any lab activity makes noop_bench.py abort the cell
in progress, and the whole sequence stops there. Everything lands in bench/results/.

  python3 bench/after_fill.py [--dry-run]
"""

import argparse
import datetime
import json
import os
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import noop_bench as nb  # noqa: E402

UTC = datetime.timezone.utc


def now():
    return datetime.datetime.now(UTC)


def stamp():
    return now().strftime("%Y%m%dT%H%M%SZ")


def say(out, msg):
    line = f"[{now().strftime('%Y-%m-%dT%H:%M:%SZ')}] {msg}"
    print(line, flush=True)
    out.write(line + "\n")
    out.flush()


def wait_quiet(out, quiet_s, give_up):
    """Returns once the runner has been idle with an empty queue for quiet_s seconds."""
    since = None
    while now() < give_up:
        if nb.lab_busy():
            if since is not None:
                say(out, "lab runner busy again; waiting")
            since = None
        elif since is None:
            since = time.time()
        elif time.time() - since >= quiet_s:
            return True
        time.sleep(15)
    return False


def trees_match(out):
    checks = {
        "push": [nb.RSYNC, "-ani", "--delete", "-e", nb.RSH, nb.SRC + "/", f"{nb.HOST}:/home/sanjee/xsv5-bench/real-congress/"],
        "local": [nb.RSYNC, "-ani", "--delete", nb.SRC + "/", f"{nb.HOME}/xsv5-bench/real-congress/"],
    }
    ok = True
    for name, argv in checks.items():
        p = subprocess.run(argv, capture_output=True, text=True, stdin=subprocess.DEVNULL)
        if p.returncode != 0 or p.stdout.strip():
            say(out, f"{name} tree differs from the corpus (rc={p.returncode}): {p.stdout[:500]}{p.stderr[:500]}")
            ok = False
        else:
            say(out, f"{name} tree matches the corpus")
    return ok


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--not-before", default="2026-10-25T12:00:00+00:00")
    ap.add_argument("--give-up", default="2026-10-26T00:00:00+00:00")
    ap.add_argument("--quiet-s", type=int, default=300)
    ap.add_argument("--blocks", type=int, default=9)
    ap.add_argument("--dry-run", action="store_true", help="check preconditions now; run nothing")
    args = ap.parse_args()
    results = os.path.join(HERE, "results")
    os.makedirs(results, exist_ok=True)
    run = stamp()
    with open(os.path.join(results, f"{run}-after-fill.log"), "w") as out:
        not_before = datetime.datetime.fromisoformat(args.not_before)
        give_up = datetime.datetime.fromisoformat(args.give_up)
        if args.dry_run:
            say(out, f"dry run: lab busy={nb.lab_busy()}; would wait until {not_before.isoformat()}")
            for path in (nb.XSV5, nb.XS_CPP[1], nb.XS_RS[1], nb.RSYNC):
                say(out, f"{'ok  ' if os.access(path, os.X_OK) else 'MISSING'} {path}")
            if nb.lab_busy():
                say(out, "lab busy: skipping the remote binary check so as not to touch apollo now")
                return 0
            p = subprocess.run(["ssh", "-oBatchMode=yes", f"sanjee@{nb.HOST}", f"test -x {nb.XSV5_REMOTE} && test -x {nb.XS_CPP[2]} && test -x {nb.XS_RS[2]} && echo remote-binaries-ok"],
                               capture_output=True, text=True)
            say(out, (p.stdout + p.stderr).strip())
            return 0
        while now() < not_before:
            time.sleep(min(600, max(1, (not_before - now()).total_seconds())))
        say(out, f"waiting for {args.quiet_s}s of lab quiet (give up at {give_up.isoformat()})")
        if not wait_quiet(out, args.quiet_s, give_up):
            say(out, "gave up: the lab never went quiet")
            return 2
        if not trees_match(out):
            say(out, "stopping: benchmark trees no longer match the corpus")
            return 2
        cells = [("push", False), ("local", False), ("push", True), ("local", True)]
        for cell, checksum in cells:
            tag = f"{cell}-{'ac' if checksum else 'a'}"
            argv = [sys.executable, os.path.join(HERE, "noop_bench.py"), "--cell", cell, "--blocks", str(args.blocks),
                    "--out", os.path.join(results, f"{run}-{tag}.json")] + (["--checksum"] if checksum else [])
            say(out, f"cell {tag}: {' '.join(argv)}")
            p = subprocess.run(argv, capture_output=True, text=True, stdin=subprocess.DEVNULL)
            out.write(p.stdout + p.stderr)
            out.flush()
            print(p.stdout + p.stderr, flush=True)
            if p.returncode == 3:
                say(out, f"stopping: cell {tag} aborted because the lab became busy")
                return 3
            if p.returncode != 0:
                say(out, f"stopping: cell {tag} failed (rc={p.returncode})")
                return 1
        if nb.lab_busy():
            say(out, "skipping the journal-cost probe: the lab is busy")
            return 0
        p = subprocess.run([nb.XSV5, "journal-cost", nb.SRC, "0", "5", "30", "120"], capture_output=True, text=True)
        say(out, "journal-cost:\n" + p.stdout + p.stderr)
        say(out, "done")
    return 0


if __name__ == "__main__":
    sys.exit(main())

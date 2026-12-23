#!/usr/bin/env python3
"""End-to-end checks of xxplorer on a Mac (MAC-T3), in one command:

    scripts/mac/e2e.py [--binary PATH] [--keep DIR] [CHECK…]

It builds the app with the test socket and runs each check on a disk image of its own, with a new
home, settings and clipboard (see app.py). Each check looks at the disk as well as the window.
With no CHECK it runs all of them. --keep saves the app's log, and a screenshot when a check
fails.
"""

import argparse
import os
import plistlib
import subprocess
import sys
import time
from pathlib import Path

import app
from app import App, Disk, Failed

TAGS = "com.apple.metadata:_kMDItemUserTags"
CHECKS = []


def check(function):
    CHECKS.append(function)
    return function


def that(true, what):
    if not true:
        raise Failed(what)


def xattr(path, name):
    """An attribute's bytes, or None."""
    out = subprocess.run(["xattr", "-px", name, str(path)], capture_output=True, text=True)
    return bytes.fromhex(out.stdout) if out.returncode == 0 else None


def home_on(disk):
    home = disk.path / "home"
    work = home / "Work"
    (work / "Alpha").mkdir(parents=True)
    (work / "Beta").mkdir()
    for name in ("one.txt", "two.txt", "three.txt"):
        (work / "Alpha" / name).write_text(f"This is {name}.\n")
    os.chmod(work / "Alpha" / "two.txt", 0o640)
    subprocess.run(["xattr", "-w", "dev.xxplorer.test", "kept", work / "Alpha" / "two.txt"],
                   check=True)
    return home


@check
def open_and_navigate(ui, home):
    work = home / "Work"
    ui.at(work, 2)
    ui.select(work / "Alpha")
    ui.keys("cmd-down")
    ui.at(work / "Alpha", 3)
    ui.keys("cmd-up")
    ui.at(work, 2)
    ui.keys("cmd-[")
    ui.at(work / "Alpha", 3)
    ui.keys("cmd-]")
    ui.at(work, 2)
    # By typing a path.
    ui.keys("cmd-shift-g")
    ui.type(str(work / "Beta"))
    ui.keys("enter")
    ui.at(work / "Beta", 0)
    ui.keys("cmd-up")
    ui.at(work, 2)
    # A tab of its own, and back.
    ui.keys("cmd-t")
    ui.keys("cmd-shift-h")
    ui.at(home)
    ui.keys("cmd-w")
    ui.at(work, 2)


@check
def follow_other_programs(ui, home):
    alpha = home / "Work" / "Alpha"
    show(ui, alpha, 3)
    for i in range(500):
        (alpha / f"made {i}").write_text("x")
    ui.at(alpha, 503)
    (alpha / "one.txt").rename(alpha / "ONE.txt")
    for i in range(500):
        (alpha / f"made {i}").unlink()
    ui.at(alpha, 3)
    (alpha / "ONE.txt").rename(alpha / "one.txt")
    time.sleep(0.5)
    ui.at(alpha, 3)


@check
def create(ui, home):
    work = home / "Work"
    show(ui, work, 2)
    ui.keys("cmd-shift-n")
    ui.keys("cmd-a")
    ui.type("Made here")
    ui.keys("enter")
    ui.wait("the new folder", (work / "Made here").is_dir)
    ui.at(work, 3)


@check
def copy_and_paste(ui, home):
    alpha, beta = home / "Work" / "Alpha", home / "Work" / "Beta"
    show(ui, alpha, 3)
    ui.select(alpha / "two.txt")
    ui.keys("cmd-c")
    show(ui, beta, 0)
    ui.keys("cmd-v")
    ui.at(beta, 1)
    copy = beta / "two.txt"
    that(copy.read_bytes() == (alpha / "two.txt").read_bytes(), "the copy is the same")
    that(copy.stat().st_mode & 0o777 == 0o640, "the copy has the file's permissions")
    that(xattr(copy, "dev.xxplorer.test") == b"kept", "the copy has the file's attributes")
    # A second paste asks what to do, and until then leaves the first as it is.
    copied = copy.stat()
    ui.keys("cmd-v")
    time.sleep(2)
    that(copy.stat() == copied, "pasting again doesn't touch the first copy")
    that([*beta.iterdir()] == [copy], "nothing else is in the folder")
    # Option moves instead.
    show(ui, alpha, 3)
    ui.select(alpha / "one.txt")
    ui.keys("cmd-c")
    show(ui, beta, 1)
    ui.keys("cmd-alt-v")
    ui.at(beta, 2)
    ui.wait("one.txt to leave", lambda: not (alpha / "one.txt").exists())


@check
def trash_and_undo(ui, home):
    alpha = home / "Work" / "Alpha"
    show(ui, alpha, 3)
    before = (alpha / "three.txt").stat()
    ui.select(alpha / "three.txt")
    ui.keys("cmd-backspace")
    ui.at(alpha, 2)
    trash = home.parent / ".Trashes" / str(os.getuid())
    that((trash / "three.txt").is_file(), f"three.txt is in the disk's Trash, {trash}")
    # The file has left the folder a moment before the history knows.
    ui.wait("something to undo", lambda: ui.ask("undo"))
    ui.keys("cmd-z")
    ui.at(alpha, 3)
    after = (alpha / "three.txt").stat()
    that((after.st_ino, after.st_mtime_ns) == (before.st_ino, before.st_mtime_ns),
         "the same file came back")
    ui.wait("nothing to undo", lambda: ui.ask("undo") is None)
    ui.keys("cmd-shift-z")
    ui.at(alpha, 2)
    ui.wait("something to undo", lambda: ui.ask("undo"))
    ui.keys("cmd-z")
    ui.at(alpha, 3)


@check
def tag(ui, home):
    alpha = home / "Work" / "Alpha"
    show(ui, alpha, 3)
    ui.select(alpha / "two.txt")
    ui.ask("menu tag-new")
    ui.type("Checked")
    ui.keys("enter")
    tags = ui.wait("the tag", lambda: xattr(alpha / "two.txt", TAGS))
    names = [line.split("\n")[0] for line in plistlib.loads(tags)]
    that(names == ["Checked"], f"two.txt is tagged Checked, not {names}")


def show(ui, folder, count=None):
    ui.keys("cmd-shift-g")
    ui.type(str(folder))
    ui.keys("enter")
    ui.at(folder, count)


def relaunch(binary, home, log):
    """The last window comes back where it was, after a quit."""
    beta = home / "Work" / "Beta"
    with App(binary, home, home / "Work", log=log) as ui:
        ui.at(home / "Work")
        show(ui, beta)
        ui.keys("cmd-1")
        ui.keys("cmd-q")
        ui.process.wait(20)
    with App(binary, home, log=log) as ui:
        ui.at(beta)
        ui.quit()


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    names = [c.__name__ for c in CHECKS] + ["relaunch"]
    parser.add_argument("checks", nargs="*", metavar="CHECK", help=", ".join(names))
    parser.add_argument("--binary", type=Path, help="an xxplorer built with the test-shots feature")
    parser.add_argument("--keep", type=Path, help="where to save logs and screenshots")
    args = parser.parse_args()
    if unknown := set(args.checks) - set(names):
        parser.error(f"no check {', '.join(sorted(unknown))}; there are {', '.join(names)}")
    if not app.layout_is_us():
        print("The keyboard layout isn't a US one, so some keys may type others.", file=sys.stderr)
    binary = (args.binary or app.build("test-shots")).absolute()
    keep = args.keep.absolute() if args.keep else None
    if keep:
        keep.mkdir(parents=True, exist_ok=True)
    failed = 0
    for name in args.checks or names:
        started = time.monotonic()
        with Disk() as disk:
            home = home_on(disk)
            log = (keep or disk.folder) / f"{name}.log"
            try:
                if name == "relaunch":
                    relaunch(binary, home, log)
                else:
                    one(globals()[name], binary, home, log, keep)
                print(f"PASS {name} ({time.monotonic() - started:.1f} s)")
            except Failed as why:
                failed += 1
                print(f"FAIL {name}: {why}")
            if "panicked" in (text := log.read_text()):
                failed += 1
                print(f"FAIL {name}: the app panicked\n{text}")
    sys.exit(1 if failed else 0)


def one(function, binary, home, log, keep):
    with App(binary, home, home / "Work", log=log) as ui:
        try:
            function(ui, home)
        except Failed:
            if keep:
                ui.ask(f"shot {keep / function.__name__}.png")
            raise
        ui.quit()


if __name__ == "__main__":
    main()

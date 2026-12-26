#!/usr/bin/env python3
"""Go through the runbooks and the user guide (QA-4): bring about each situation, run the commands of
the page as they are there, and see whether all came back.

XXBACKUP is the program to test. Lines that end with "# yours" get values of the test, and blocks
that are not marked as sh, such as those with systemctl, are not run.
"""

import filecmp
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

docs = Path(__file__).resolve().parent.parent / "docs"
program = Path(os.environ.get("XXBACKUP") or shutil.which("xxbackup") or "xxbackup").resolve()


def section(page, title):
    """The commands below a heading, without the lines that everyone has to change."""
    text = (docs / page).read_text()
    found = re.search(rf"^## {re.escape(title)}\n(.*?)(?=^## |\Z)", text, re.M | re.S)
    assert found, title
    blocks = re.findall(r"^( *)```sh\n(.*?)^ *```$", found[1], re.M | re.S)
    assert blocks, title
    lines = [line[len(indent):] for indent, block in blocks for line in block.splitlines()]
    return [line for line in lines if not line.rstrip().endswith("# yours")]


class Place:
    def __init__(self, work):
        self.work = work
        self.home = work / "home/me"
        self.repo = work / "backups"
        self.password = work / "password"
        for folder in ("Documents", "Pictures"):
            (self.home / folder).mkdir(parents=True)
        (self.home / "Documents/report 1.odt").write_text("a report\n")
        (self.home / "Documents/plan.txt").write_text("a plan\n" * 1000)
        (self.home / "Pictures/a.jpg").write_bytes(os.urandom(3_000_000))
        self.password.write_text("correct horse\n")
        bin = work / "bin"
        bin.mkdir()
        (bin / "xxbackup").symlink_to(program)
        self.env = {
            "PATH": f"{bin}:{os.environ['PATH']}",
            "HOME": str(self.home),
            "XXB_REPO": str(self.repo),
            "XXB_PASSWORD_FILE": str(self.password),
            "XXB_CACHE_DIR": str(work / "cache"),
            "TMPDIR": str(work),
        }

    def sh(self, lines, values=None, fails=False):
        given = [f"{name}='{value}'" for name, value in (values or {}).items()]
        script = "\n".join(["set -eu", *given, *lines])
        done = subprocess.run(
            ["sh", "-c", script], env=self.env, cwd=self.work, text=True,
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        )
        if (done.returncode != 0) != fails:
            sys.exit(f"exit code {done.returncode}\n{script}\n{done.stdout}")
        return done.stdout

    def backup(self, host="laptop"):
        self.sh([f"xxbackup backup -q --host {host} '{self.home}'"])
        return self.ids()[-1]

    def ids(self):
        shown = self.sh(["xxbackup snapshots --json"])
        return re.findall(r'"id": ?"(\d{8}T\d{6}Z-[0-9a-f]+)"', shown)

    def same(self, root, wanted):
        there = Path(root) / str(self.home).lstrip("/")
        found = {path.relative_to(there) for path in there.rglob("*")}
        assert found == {path.relative_to(wanted) for path in wanted.rglob("*")}, found
        for path in found:
            if (wanted / path).is_file():
                assert filecmp.cmp(wanted / path, there / path, shallow=False), path

    def kept(self):
        """How the files were."""
        copy = self.work / "kept"
        shutil.rmtree(copy, ignore_errors=True)
        shutil.copytree(self.home, copy)
        return copy


def new(work, name):
    (work / name).mkdir()
    place = Place(work / name)
    place.sh(["xxbackup init -q --recovery-kit kit.html"])
    page = (place.work / "kit.html").read_text()
    key = re.search(r'<pre id="key">([^<]*)<', page)[1]
    (place.work / "repository.key").write_text(key + "\n")
    return place


def gone(work):
    place = new(work, "gone")
    id, kept = place.backup(), place.kept()
    shutil.rmtree(place.home)
    shutil.rmtree(place.work / "cache")
    lines = section("runbooks.md", "A computer is gone")
    before = next(at for at, line in enumerate(lines) if line.startswith("xxbackup backup"))
    values = {"host": "laptop", "id": id, "new": place.work / "restore", "folder": place.home}
    place.sh(lines[:before], values)
    place.same(place.work / "restore", kept)
    shutil.move(place.work / "restore" / str(place.home).lstrip("/"), place.home)
    size = lambda: sum(it.stat().st_size for it in (place.repo / "parts").rglob("*.tar*"))
    stored = size()
    place.sh(lines[before:], values)
    assert len(place.ids()) == 2 and size() - stored < 1_000_000


def lost(work):
    place = new(work, "lost")
    place.backup()
    password = place.password.read_text()
    old = re.findall(r"^([0-9a-f]{32}) ", place.sh(["xxbackup key list"]), re.M)
    assert len(old) == 1
    place.password.unlink()
    (place.work / "new.password").write_text("a new and long password\n")
    place.sh(section("runbooks.md", "The password is lost"), {"lost": old[0]})
    place.password.write_text(password)
    place.sh(["xxbackup snapshots"], fails=True)
    place.sh(["xxbackup --password-file new.password check"])


def ransomware(work):
    place = new(work, "ransomware")
    good, kept = place.backup(), place.kept()
    for path in [path for path in place.home.rglob("*") if path.is_file()]:
        path.write_bytes(os.urandom(path.stat().st_size))
        path.rename(f"{path}.locked")
    bad = place.backup()
    assert good != bad
    values = {"good": good, "bad": bad, "new": place.work / "restore"}
    place.sh(section("runbooks.md", "Ransomware"), values)
    place.same(place.work / "restore", kept)
    assert place.ids() == [good]


def change(work):
    place = new(work, "change")
    place.backup()
    kept = place.kept()
    (place.work / "next.password").write_text("another long password\n")
    (place.work / "kit.html").unlink()
    place.sh(section("runbooks.md", "Change the key"))
    place.sh(["xxbackup snapshots"], fails=True)
    shown = place.sh(["xxbackup --identity repository.key snapshots"], fails=True)
    assert "was replaced" in shown, shown
    place.sh(["xxbackup --password-file next.password prune --grace 0s"])
    place.password.write_text("another long password\n")
    place.sh(["xxbackup check --read-data", "xxbackup restore latest -t back"])
    place.same(place.work / "back", kept)


def move(work):
    place = new(work, "move")
    place.backup()
    lines = section("runbooks.md", "Move to other storage")
    place.sh(lines[:1], {"to": place.work / "new"})
    place.backup()
    kept, ids = place.kept(), place.ids()
    place.sh(lines[1:], {"to": place.work / "new"})
    place.env["XXB_REPO"] = str(place.work / "new")
    shutil.rmtree(place.repo)
    assert place.ids() == ids and len(ids) == 2
    place.sh(["xxbackup restore latest -t back"])
    place.same(place.work / "back", kept)


def damaged(work):
    place = new(work, "damaged")
    place.backup()
    part = max((place.repo / "parts").rglob("*.tar*"), key=lambda it: it.stat().st_size)
    part.chmod(0o600)
    with part.open("r+b") as file:
        file.seek(part.stat().st_size // 2)
        file.write(b"damage")
    lines = section("runbooks.md", "The repository is damaged")
    place.sh(["xxbackup check --read-data"], fails=True)
    place.sh(lines[:-3])
    place.backup()
    kept = place.kept()
    # A day passes.
    place.sh([lines[-3], "xxbackup prune --grace 0s", *lines[-2:]])
    place.sh(["xxbackup restore latest -t back"])
    place.same(place.work / "back", kept)


def guide(work):
    (work / "guide").mkdir()
    place = Place(work / "guide")
    place.sh(section("guide.md", "A first backup"))
    old = place.ids()[-1]
    (place.home / "Documents/plan.txt").write_text("a new plan\n")
    place.sh(["xxbackup backup -q ~/Documents ~/Pictures"])
    place.sh(section("guide.md", "Get files back"), {"old": old})
    assert (place.home / "restored").is_dir()
    place.sh(section("guide.md", "How long backups stay"))
    place.sh(section("guide.md", "Does it still work?"))
    assert place.ids()


with tempfile.TemporaryDirectory() as work:
    for part in (guide, gone, lost, ransomware, change, move, damaged):
        part(Path(work).resolve())
        print(f"{part.__name__}: passed", flush=True)

#!/usr/bin/env python3
"""Random trees and random option sets through rsync and xs, compared (Q-08).

    python3 xs/tests/difffuzz.py --xsync PATH [--rsync PATH] [-n COUNT] [--seed N]
                              [--stdout] [--remote] [--jobs N] [--known]

Each case is one seed: it makes a source tree, a destination that is partly like it, a third
tree for --link-dest and its kin, a set of options, and the paths to copy. Both programs get
the same of each, and the exit code and the whole sandbox afterwards must agree; with --stdout
so must the lines they print, in any order. A case that differs is cut down to the options that matter and
printed as a command, with its seed: `--seed N -n 1 -v` runs it again.

Differences this harness knows and leaves out are in KNOWN, with their reasons; --known
runs them too. A finding worth keeping goes into difftest.py as a named case.
"""

import argparse
import concurrent.futures
import os
import random
import re
import shutil
import subprocess
import sys
import tempfile
import time
import zlib

import difftest
from difftest import FAKESSH, compare, run_tool, snapshot, tool_env, wipe

NAMES = ["a", "b", "c.o", "d1", "d2", "foo", "foo-bar", "sp ace", ".hid", "x~", "z.log", "caf\u00e9", "core", "keep"]
TIMES = [1_500_000_000, 1_500_000_001, 1_500_000_000.25, 1_600_000_000, 1_400_000_000, 1_500_003_600]
FILE_MODES = [0o644, 0o644, 0o644, 0o600, 0o755, 0o444, 0o640, 0o700, 0o4755]
DIR_MODES = [0o755, 0o755, 0o755, 0o700, 0o750, 0o555, 0o1777, 0o2755]
RULES = ["- *.o", "- foo*", "+ foo", "- d1/", "- /d1", "- *", "+ */", "P x~", "- d1/a", "- **/b", "H z.log", "R keep", "- /*/a",
         "+ d2/***", "- core", "-! */", "- [a-c]*", "S a", "-p b", "- .*"]
# Per-directory rule files, by these names, and what asks for them.
RULE_FILES = [".rules", ".rules", ".rsync-filter"]
MERGES = [["-F"], ["-FF"], ["--filter=: .rules"], ["--filter=: .rules"], ["--filter=:n .rules"], ["--filter=:e .rules"], ["--filter=:s .rules"],
          ["--filter=:r .rules"], ["--filter=: /.rules"], ["--filter=:- .rules"], ["--filter=:w+ .rules"], ["--filter=:p .rules"]]

# Regular expressions over the joined argument list, what they stand for, and why a match is not a
# finding. The last two are a table in docs/differences.md: run differences.py --write after a change.
KNOWN = [
    (r"(?=.*--fake-super).* -A ",
     "`--fake-super` with `-A`",
     "xs refuses the pair: --fake-super does not keep ACLs"),
    (r"--fake-super.*(link|compare|copy)-dest|(link|compare|copy)-dest.*--fake-super",
     "`--fake-super` with `--link-dest`, `--compare-dest` or `--copy-dest`",
     "rsync compares a real symlink there with the file it would keep one in"),
    (r"--backup-dir.*--fake-super",
     "`--fake-super` with `--backup-dir`",
     "how each stands in for a backup directory's mode"),
    (r"--safe-links.*--fake-super",
     "`--fake-super` with `--safe-links`",
     "rsync keeps no backup of a real symlink there"),
    (r"--cc=none.* -c |-c .*--cc=none",
     "`--cc=none` with `-c`",
     "rsync refuses the pair only once it reaches a file"),
    (r"(?=.*(-F|rules)).*(--delete-(before|after|delay|excluded)|--delay-updates|-m) .*-R |^(?=.*(-F|rules)).*-R .*(--delay-updates|-m) ",
     "`-R` and rule files, with `--delete-*`, `--delay-updates` or `-m`",
     "without incremental recursion rsync leaves out the rule files above a -R source"),
    (r"(?=.*(-F|rules)).*src/ third/",
     "Two sources and rule files",
     "rsync holds the second directory's own entries against the first one's rule files"),
    (r"(?=.*(-F|rules)).*--delete-delay",
     "`--delete-delay` and rule files",
     "rsync deletes a noted directory's contents by its own rule files alone"),
    (r"--max-delete=[13].*--delete|--del.*--max-delete=[13]",
     "`--max-delete=N`, which deletions",
     "which deletions come first, and so are made"),
    (r"(?=.* -y ).*-dest=",
     "`-y` with `--link-dest`, `--compare-dest` or `--copy-dest`",
     "rsync's -y sees the files it has just put there from the alternate directory"),
    (r"(?=.*-S ).*--append",
     "`-S` with `--append`",
     "rsync writes zeros over what is there"),
    (r"(?=.*--delete-after).*--backup-dir=old",
     "`--delete-after` with a `--backup-dir` in the destination",
     "rsync then finds the backups there to delete, and backs them up"),
    (r"(?=.* -K ).* -k | -K .* -k ",
     "`-k` with `-K`",
     "a link that both stand for a directory: which one's time is set"),
    (r"^pull: .*(-R .*--(exclude|filter)|--(exclude|filter).* -R)",
     "A pull with `-R` and filters",
     "a pulling rsync refuses an implied directory its rules exclude"),
    (r"^pull: .*src/[^/]*/\.\. ",
     "A pull of `DIR/..`",
     "rsync refuses the names it gets for a pull of `DIR/..`"),
    (r"--existing.* src/ third/ ",
     "`--existing` with two sources",
     "rsync makes the destination for the second source's own entry"),
    (r" -m .*(src/\S*|third/) (src|third)/",
     "`-m` with a folder that two sources have",
     "rsync's -m keeps an empty directory that two sources have"),
    (r" -m .*src/\./(\S+)/\S+ (.*/)?src/\./\1 | -m .*src/\./(\S+) (\S*/)?src/\./\3/",
     "`-m` with a folder and one inside it as sources",
     "the same, for a directory and one inside it"),
    (r"-H .*(src/\S+) \1 ",
     "`-H` with a source given twice",
     "rsync links nothing it has listed twice"),
    (r"(?=.*(-F|rules)).*-R .*src/\./(\S+)/\S+ (\S*/)?src/\./\2|(?=.*(-F|rules)).*-R .*src/\./(\S+) (\S*/)?src/\./\5/",
     "`-R` and rule files, with two sources in one folder",
     "of two names with the same parent rsync reads the rule files above for the first alone"),
    (r"^push: (?=.*--delete-missing-args).*(--filter|--exclude|-C )",
     "A push with `--delete-missing-args` and filters",
     "a pushing rsync deletes what a rule excludes, a local one does not"),
    (r"--no-implied-dirs.*--delete-missing-args.*missing",
     "`--no-implied-dirs` with `--delete-missing-args`",
     "rsync does not make the directory above a missing name"),
    (r"--delete-missing-args.*missing .*missing",
     "`--delete-missing-args` with a source given twice",
     "rsync counts a missing argument given twice as two"),
    (r"--remove-source-files.*third/",
     "`--remove-source-files` with a source that is also the alternate folder",
     "a source that is the alternate directory too"),
    (r"--existing .*src/[^/ ]+/ \S*dst/",
     "`--existing` with an empty folder where a dead link is",
     "an empty directory for a link that leads nowhere: rsync makes it"),
    (r"-T \.\./tmpdir",
     "`-T` with `..`",
     "rsync 3.5.2 opens no temporary file through `..`"),
    (r"--append(?!-verify).*--partial-dir|--partial-dir.*--append(?!-verify)",
     "`--append` with `--partial-dir`",
     "refused by both in different words"),
]


def tree_spec(rng, depth=0, budget=None):
    """A nested dict: name -> ("dir", mode, time, children) | ("file", mode, time, data) | ..."""
    budget = budget if budget is not None else [rng.randint(3, 16)]
    out = {}
    for name in rng.sample(NAMES, rng.randint(1, 6)):
        if budget[0] <= 0:
            break
        budget[0] -= 1
        when = rng.choice(TIMES)
        kind = rng.random()
        if kind < 0.30 and depth < 3:
            out[name] = ("dir", rng.choice(DIR_MODES), when, tree_spec(rng, depth + 1, budget))
        elif kind < 0.42:
            target = rng.choice(["a", "b", "d1", "d1/a", "../a", "/etc/hostname", "../../outside", "nowhere", "foo", ".", "d1/../a", "./d1/a", "d1/.."])
            out[name] = ("link", 0, when, target)
        elif kind < 0.46:
            out[name] = ("fifo", rng.choice([0o644, 0o600]), when, None)
        else:
            out[name] = ("file", rng.choice(FILE_MODES), when, contents(rng))
    return out


def contents(rng):
    size = rng.choice([0, 1, 5, 5, 6, 700, 5000])
    return bytes(rng.choice(b"xy") for _ in range(min(size, 6))) * (size // 6 + 1) if size else b""


def mutate(rng, spec):
    """A destination like the source: some entries as they are, some changed, some gone, some new."""
    out = {}
    for name, (kind, mode, when, data) in spec.items():
        roll = rng.random()
        if roll < 0.2:
            continue
        if kind == "dir":
            data = mutate(rng, data)
        if roll < 0.35:
            when = rng.choice(TIMES)
        if roll > 0.9:
            mode = rng.choice(DIR_MODES if kind == "dir" else FILE_MODES)
        if 0.35 < roll < 0.5 and kind == "file":
            data = contents(rng)
        if 0.5 < roll < 0.56:
            kind, mode, when, data = rng.choice([
                ("file", 0o644, when, b"other"), ("dir", 0o755, when, {"in": ("file", 0o644, when, b"in")}),
                ("dir", 0o755, when, {}), ("link", 0, when, "a")])
        out[name] = (kind, mode, when, data)
    for name, entry in tree_spec(rng, 2, [rng.randint(0, 4)]).items():
        out.setdefault(name, entry)
    return out


def with_rules(rng, spec):
    """The same tree with rule files in some of its directories."""
    out = {name: entry[:3] + (with_rules(rng, entry[3]),) if entry[0] == "dir" else entry for name, entry in spec.items()}
    if rng.random() < 0.4:
        lines = [rng.choice(RULES + ["!", "- /a", "- /d1/", "- /foo/a", "+ /b"]) for _ in range(rng.randint(1, 3))]
        out[rng.choice(RULE_FILES)] = ("file", 0o644, rng.choice(TIMES), "\n".join(lines).encode())
    return out


class Links:
    """Makes about a third of the files further names of ones made before."""

    def __init__(self, seed):
        self.rng = random.Random(seed)
        self.files = []

    def twin(self):
        return self.rng.choice(self.files) if self.files and self.rng.random() < 0.35 else None


MAC_RULES = ["nobody deny execute", "everyone allow read,readattr", "staff allow read,write,file_inherit,directory_inherit",
             "everyone allow read,file_inherit"]


def mac_marks(path, mode):
    """On a Mac: an ACL on some, and on some a creation time that is not the time of the run."""
    if sys.platform != "darwin":
        return
    pick = zlib.crc32(os.path.basename(path).encode() + bytes([mode & 0o77]))
    if pick % 4 == 0:
        os.utime(path, (TIMES[4] - 10**7, TIMES[4] - 10**7), follow_symlinks=False)
    if pick % 7 == 0 and not os.path.islink(path):
        subprocess.run(["chmod", "+a", MAC_RULES[pick // 7 % len(MAC_RULES)], path], check=True)


def build(path, spec, links):
    os.makedirs(path, exist_ok=True)
    later = []
    for name, (kind, mode, when, data) in spec.items():
        p = os.path.join(path, name)
        if kind == "dir":
            build(p, data, links)
            later.append((p, mode, when))
            continue
        if kind == "link":
            os.symlink(data, p)
        elif kind == "fifo":
            os.mkfifo(p)
            os.chmod(p, mode)
        else:
            # A rule file with some other file's contents would only test the parser.
            plain = links and name not in RULE_FILES and os.path.basename(path) != ".part"
            twin = links.twin() if plain else None
            if twin:
                os.link(twin, p)
            else:
                with open(p, "wb") as f:
                    f.write(data)
                os.chmod(p, mode)
                if plain:
                    links.files.append(p)
        mac_marks(p, mode)
        os.utime(p, (when, when), follow_symlinks=False)
    for p, mode, when in later:
        os.chmod(p, mode)
        os.utime(p, (when, when))


def options(rng):
    """Option groups, each a list of arguments that go or stay together."""
    pick = []

    def maybe(chance, *choices):
        if rng.random() < chance:
            pick.append(list(rng.choice(choices)))

    pick.append(list(rng.choice([["-a"], ["-a"], ["-a"], ["-r"], ["-rt"], ["-rlpt"], ["-rl"], ["-d"], ["-dlt"], []])))
    maybe(0.35, ["-H"])
    maybe(0.12, ["-u"])
    maybe(0.12, ["-c"])
    maybe(0.08, ["-I"])
    maybe(0.08, ["--size-only"])
    maybe(0.08, ["--existing"])
    maybe(0.08, ["--ignore-existing"])
    maybe(0.35, ["--delete"], ["--del"], ["--delete-before"], ["--delete-after"], ["--delete-delay"], ["--delete-excluded"])
    maybe(0.10, ["--force"])
    maybe(0.07, ["--max-delete=1"], ["--max-delete=0"], ["--max-delete=3"])
    maybe(0.12, ["-b"], ["-b", "--suffix=.bak"], ["--backup-dir=old"], ["--backup-dir=../old"], ["--backup-dir=old", "--suffix=~"])
    maybe(0.15, ["-R"])
    maybe(0.05, ["--no-implied-dirs"])
    maybe(0.06, ["-L"])
    maybe(0.06, ["-k"])
    maybe(0.06, ["-K"])
    maybe(0.06, ["--safe-links"])
    maybe(0.05, ["--copy-unsafe-links"])
    maybe(0.04, ["--munge-links"])
    maybe(0.05, ["-S"])
    maybe(0.10, ["--no-W"], ["-W"])
    maybe(0.10, ["--inplace"])
    maybe(0.05, ["--append"], ["--append-verify"])
    maybe(0.12, ["-m"])
    maybe(0.08, ["-O"])
    maybe(0.05, ["-J"])
    maybe(0.05, ["-E"])
    maybe(0.08, ["--no-p"], ["--no-t"], ["--no-l"], ["--no-D"], ["--no-specials"])
    maybe(0.08, ["--chmod=u+w"], ["--chmod=D755,F644"], ["--chmod=go-rwx"], ["--chmod=a+X"], ["--chmod=ug=rwX,o="])
    maybe(0.05, ["-C"])
    maybe(0.12, *MERGES)
    for _ in range(rng.choice([0, 0, 0, 1, 1, 2, 3])):
        pick.append(["--filter=" + rng.choice(RULES)])
    maybe(0.08, ["--exclude=foo"], ["--exclude=*.o"], ["--include=a", "--exclude=*"], ["--exclude=d1/"])
    maybe(0.06, ["--max-size=10"], ["--min-size=3"], ["--max-size=1K-1"])
    maybe(0.06, ["--partial-dir=.part"], ["--delay-updates"], ["--partial"])
    maybe(0.03, ["-T", "../tmpdir"])
    maybe(0.16, ["--link-dest=../third"], ["--link-dest=../third"], ["--compare-dest=../third"], ["--copy-dest=../third"])
    maybe(0.07, ["--remove-source-files"])
    maybe(0.06, ["--ignore-missing-args"], ["--delete-missing-args"])
    maybe(0.05, ["-y"])
    maybe(0.12, ["-n"])
    maybe(0.05, ["--modify-window=1"], ["--modify-window=4000"])
    maybe(0.05, ["-x"])
    maybe(0.05, ["--mkpath"])
    maybe(0.04, ["-z"])
    maybe(0.04, ["--old-dirs"])
    maybe(0.03, ["--numeric-ids"])
    maybe(0.03, ["--ignore-errors"])
    maybe(0.03, ["--fake-super"])
    maybe(0.03, ["--cc=none"])
    if sys.platform == "darwin":
        maybe(0.2, ["-N"])
        maybe(0.15, ["-A"])
    return pick


def without(spec, mode=None, target=None):
    """A tree with one directory mode, or one link target, replaced by a harmless one."""
    out = {}
    for name, (kind, bits, when, data) in spec.items():
        if kind == "dir":
            out[name] = (kind, 0o755 if bits == mode else bits, when, without(data, mode, target))
        else:
            out[name] = (kind, bits, when, "a" if kind == "link" and data == target else data)
    return out


def match_mode(line, bits):
    """Whether the two modes in the line differ by nothing but `bits`."""
    found = re.search(r"mode expected=(\d+) got=(\d+)$", line)
    return bool(found) and int(found[1], 8) & ~bits == int(found[2], 8) & ~bits


def excused(line, case, errors):
    """A difference that is rsync's oddity, by the line that reports it."""
    given = {arg for group in case.options for arg in group}
    # A new destination is the new name of the one folder, or the one name of several, that rsync
    # finds something to send of. For xs it is the folder they go in, whatever is in them.
    if case.dest.rstrip("/") == case.dest and not case.dest.startswith("dst") or case.dest.startswith("dst/") and case.dest[4:] not in case.dst:
        names = {os.path.basename(source) for source in case.sources}
        if "-R" in given:
            names |= {"src", "third"}
        place = re.match(r"(?:only in \w+ result: )?(.*?)(?:  \[|: )", line)
        if "" not in names and place and (place[1] in (case.dest, "dst") or place[1][len(case.dest) + 1 :].split("/")[0] in names):
            return True
    # The same, where the name is a file's.
    if line == "exit code: rsync=0 xs=3" and len(case.sources) > 1:
        return True
    # Both refuse a destination that is a link leading nowhere it can.
    if line.startswith("exit code: rsync=3 ") and "cannot stat destination" in errors:
        return True
    # xs deletes nothing when a source could not be read.
    if "link_stat" in errors and "only in xsync result" in line and any(arg.startswith("--del") for arg in given):
        return True
    # xs leaves a source link alone whose file it has just removed.
    if "-L" in given and "--remove-source-files" in given and line.startswith("only in xsync result: src/"):
        return True
    # xs leaves a destination that is read-only so, unless -p gives it the source's mode.
    if "Permission denied" in errors and not re.search(r"(^| )-(a|\w*p)", " ".join(given)) and re.match("exit code: rsync=0 xs=23|only in rsync", line):
        return True
    # Within the window, a folder that was changed gets the source's time in xs, its old one in rsync.
    if any(arg.startswith("--modify-window") for arg in given) and "dir-mtime" in line:
        return True
    # xs keeps a file that is newer by less than a second, too.
    if "-u" in given and re.search(r"content expected|sub-second part only", line):
        return True
    # rsync's real folder has no set-ID bits there, whoever set them.
    if match_mode(line, 0o7000) and "--fake-super" in given:
        return True
    # rsync's backup of a linked file that stays as it is.
    if "-H" in given and case.linked > 1 and "only in rsync result" in line and "/old" in line:
        return True
    # -m keeps a folder with something in it that rsync skips, such as a link without -l.
    if "-m" in given and re.match(r"only in rsync result: .*\[dir\]", line):
        return True
    # xs's backup of a file it writes in place has that one's time, without -t too.
    if re.search(r"(~|\.bak|/old/\S*): mtime expected=<now>", line):
        return True
    # rsync makes a file writable before it moves it to the backup, or finds that the limit
    # of --max-delete is reached, or a directory before it finds it is not empty.
    # Before it deletes too, which another name of the file then shows.
    match = re.search(r"mode expected=(\d+) got=(\d+)$", line)
    # Without -p, a file finished from an earlier run's part of it has that one's mode.
    if match and "--partial-dir=.part" in given and not re.search(r"(^| )-(a|\w*p)", " ".join(given)):
        return True
    opened = case.linked > 1 or any(arg.startswith(("-b", "--backup", "--max-delete", "--del")) for arg in given) or "could not make way" in errors
    if match and opened and int(match[1], 8) == int(match[2], 8) | 0o200:
        return True
    # rsync's backup of a file it writes in place, when another name of it is being written too.
    if "--inplace" in given and case.linked and re.search(r"(~|\.bak)(: |  )|/old/", line):
        return True
    # A file with the size and time of another is taken for it, from whichever name is looked at first.
    size = re.search(r"content expected=(\d+) bytes.* got=(\d+) bytes", line)
    if "-H" in given and any("-dest=" in arg for arg in given) and size and size[1] == size[2]:
        return True
    # And --inplace writes the contents of both into it.
    if case.linked > 1 and "--inplace" in given and "content expected" in line:
        return True
    # A file rsync gets by -y is new, where xs links to the name that was up to date.
    if "-y" in given and case.linked > 1 and "hardlinks" in line:
        return True
    # What --compare-dest leaves out of a group is linked or not by how far rsync's list has come.
    if "-H" in given and any(arg.startswith("--compare-dest") for arg in given) and re.search("hardlinks|only in ", line):
        return True
    # A source error stops xs's deletions before the limit is met; rsync's exit says the one or the other.
    if line in ("exit code: rsync=25 xs=23", "exit code: rsync=23 xs=25"):
        return True
    # rsync 3.5 has a followed link's own creation time; and an inherited ACL comes with a file
    # that was finished in the partial directory.
    if "crtime" in line and given & {"-L", "-k", "--copy-unsafe-links"} or " acl " in line and "--partial-dir=.part" in given:
        return True
    # rsync's backups of linked files are copies without the ACL.
    if " acl " in line and re.search(r"(^|/)old/|~: |\.bak: ", line):
        return True
    # Files that share an inode here but not in the source: whichever is seen to last has its say.
    if case.linked > 1 and re.search("mode expected|mtime expected", line):
        return True
    # rsync's -H links a name that -u or --append would leave, if one before it was there.
    if "-H" in given and given & {"-u", "--append", "--append-verify"} and re.match("dst|new|only in rsync result", line):
        return True
    # xs keeps every file that --link-dest replaces in a linked group, rsync all but the first.
    if "-H" in given and any(arg.startswith("--link-dest") for arg in given) and "only in xsync result" in line and re.search(r"~|\.bak|old", line):
        return True
    if "could not make way" in errors and "dir-mtime" in line:
        return True
    # rsync's partial directory outlives a group of links.
    if "-H" in given and "--partial-dir=.part" in given and ".part" in line:
        return True
    # A backup directory has the mode of the one it mirrors: rsync's --delete-before looks before
    # that has its new one.
    if match and "--delete-before" in given and re.match(r"(dst/)?old/", line):
        return True
    # A backup directory made in the destination after rsync gave that its time.
    if "--backup-dir=old" in given and re.match(r"dst\S*: dir-mtime expected=<now>", line):
        return True
    # rsync's --append takes what an alternate directory or -y found for the file itself, and
    # with nothing to append makes none.
    appends = any(arg.startswith("--append") for arg in given)
    if appends and any("-dest=" in arg or arg == "-y" for arg in given):
        return True
    # rsync deletes nothing from the first error on, xs nothing at all; and what rsync was not
    # permitted to make in a read-only directory xs opened it up for.
    more = "only in xsync result" in line or "dir-mtime" in line or "hardlinks" in line
    more = more or line.startswith("only in rsync result") and (".bak" in line or "/old" in line)
    if more and re.search("has no referent|readlink_stat|Permission denied", errors):
        return True
    # Without -p, which of a group of linked files, or file like it, gives the mode.
    if ("-H" in given and any("-dest=" in arg for arg in given) or "-y" in given) and match and not re.search("-a|p", " ".join(a for a in given if re.match("-[a-z]+$", a))):
        return True
    # What --ignore-existing leaves alone rsync may still give a directory's attributes.
    if "--ignore-existing" in given and re.search("mode|mtime", line):
        return True
    if ("--append" in given or "--append-verify" in given) and line.startswith("stdout"):
        return False
    # Without -p, a file put in a symlink's place may get its 0777.
    return bool(match and int(match[1], 8) == 0o777)


def settled(here, there):
    """The destination without what meets a directory of the source and is not one."""
    out = {}
    for name, entry in there.items():
        other = here.get(name)
        if other and other[0] == "dir":
            if entry[0] != "dir":
                continue
            entry = entry[:3] + (settled(other[3], entry[3]),)
        out[name] = entry
    return out


def paths(rng, spec):
    names = list(spec) or ["a"]
    folders = [name for name in names if spec.get(name, ("",))[0] == "dir"] or [""]
    some = lambda: rng.choice(names + ["missing"] if rng.random() < 0.15 else names)
    sources = rng.choice([["src/"]] * 6 + [["src"], ["src/" + some()], ["src/" + some(), "src/" + some()],
                                         ["src/./" + some()], ["./src/" + some()], ["src/", "third/"], ["src/" + rng.choice(folders) + "/.."] if folders[0] else ["src/."], ["src/" + rng.choice(folders) + "/"], ["src/."]])
    dest = rng.choice(["dst"] * 6 + ["dst/", "new", "new/", "dst/" + rng.choice(NAMES), "dst/new"])
    return sources, dest


class Case:
    def __init__(self, seed, remote):
        rng = random.Random(seed)
        self.seed = seed
        self.src = tree_spec(rng)
        self.dst = mutate(rng, self.src) if rng.random() < 0.8 else {}
        self.third = mutate(rng, self.src)
        self.linked = rng.choice([0, 0, 0, 1, 2])
        self.options = options(rng)
        given = {arg for group in self.options for arg in group}
        if any(group in MERGES for group in self.options):
            self.src, self.dst, self.third = with_rules(rng, self.src), with_rules(rng, self.dst), with_rules(rng, self.third)
        for tree in ("src", "dst", "third"):
            spec = getattr(self, tree)
            # rsync cannot write in a read-only directory when -O, or -b which implies it, has
            # it leave directories' attributes alone; and it follows a link to `.` for ever.
            if given & {"-O", "-b"}:
                spec = without(spec, mode=0o555)
            if given & {"-L", "-k", "--copy-unsafe-links"}:
                for target in (".", "../a", "d1/.."):
                    spec = without(spec, target=target)
            # With --ignore-existing rsync goes into the directory it has not made there.
            if "--ignore-existing" in given and tree == "dst":
                spec = settled(self.src, spec)
            if tree == "dst" and "--partial-dir=.part" in given and rng.random() < 0.5:
                # What an earlier run left.
                kept = {name: entry[:3] + (entry[3][: len(entry[3]) // 2],) for name, entry in self.src.items() if entry[0] == "file"}
                spec = dict(spec, **{".part": ("dir", 0o700, TIMES[0], kept)})
            if tree == "dst":
                # A destination that is a link to its own directory.
                spec = without(spec, target=".")
            setattr(self, tree, spec)
        self.sources, self.dest = paths(rng, self.src)
        if "-R" in given and rng.random() < 0.3:
            # Names in one another: a directory, and what is in it.
            deep = [name + "/" + child for name, entry in self.src.items() if entry[0] == "dir" for child in entry[3]]
            if deep:
                name = rng.choice(deep)
                self.sources = rng.sample(["src/./" + name, "src/./" + name.split("/")[0]], 2)
        # Without -r rsync leaves out the rule files above a -R source.
        if "-R" in given and not any(re.match(r"-[ar]", arg) for arg in given):
            self.options = [group for group in self.options if group not in MERGES]
        self.output = rng.choice([["-i"], ["-i"], ["-v"], ["-ii"], ["-vv"], []])
        self.how = rng.choice(["local", "push", "pull"]) if remote else "local"

    def argv(self, chosen, root, binary):
        args = [arg for group in chosen for arg in group] + self.output
        sources, dest = list(self.sources), self.dest
        if self.how != "local":
            args += ["-e", FAKESSH, "--rsync-path=" + binary]
        if self.how == "push":
            dest = "fakehost:" + os.path.join(root, dest)
        elif self.how == "pull":
            cut = "/./" if any(group == ["-R"] for group in chosen) else "/"
            sources = ["fakehost:" + root + cut + s for s in sources]
        return args + sources + [dest]

    def build(self, root):
        # Trees linked alike, or the source alone.
        links = lambda tree: Links(self.seed) if self.linked and (tree == "src" or self.linked > 1) else None
        build(os.path.join(root, "src"), self.src, links("src"))
        build(os.path.join(root, "dst"), self.dst, links("dst"))
        build(os.path.join(root, "third"), self.third, links("third"))
        os.mkdir(os.path.join(root, "tmpdir"))
        with open(os.path.join(root, "outside"), "w") as f:
            f.write("outside")
        for name, when in (("third", TIMES[4]), ("dst", TIMES[3]), ("src", TIMES[0]), ("tmpdir", TIMES[0]), ("outside", TIMES[0])):
            os.utime(os.path.join(root, name), (when, when))


NOISE = re.compile(
    r"^(sent |total size|total: matches|created (directory|\d+ director)|sending incremental|building file list|receiving |delta-transmission"
    r"|done$|deleting in |opening connection|removing duplicate name|would transfer|\(new\) backup_dir|rsync error|transport is|\s*$)")


def shown(text):
    # rsync 3.5 no longer shows a rule file's patterns.
    lines = [re.sub(r"pattern .*( \[per-dir .*\])$", r"pattern\1", line) for line in text.splitlines() if not NOISE.match(line)]
    return sorted(lines)


def brief(spec):
    """A tree for the report, long contents cut short."""
    return {name: (kind, oct(mode), when, brief(data) if isinstance(data, dict)
                   else "%d bytes %r" % (len(data), data[:6]) if isinstance(data, bytes) else data)
            for name, (kind, mode, when, data) in spec.items()}


def differences(case, chosen, cfg):
    """What differs between the two programs for this case with these option groups."""
    start = time.time_ns() - 2 * 10**9
    results = []
    for side, binary in (("ref", cfg.rsync), ("got", cfg.xsync)):
        # The same length of path on both sides, and a root that holds nothing else.
        top = tempfile.mkdtemp(prefix="xsfuzz-", dir=cfg.tmp)
        root = os.path.join(top, "root")
        os.mkdir(root)
        case.build(root)
        argv = [binary] + case.argv(chosen, root, binary)
        rc, out, err = run_tool(argv, root, cfg.env, 30)
        results.append((rc, snapshot(root, "-N" in argv), out.replace(root, "ROOT"), err.replace(root, "ROOT")))
        wipe(top)
    window = (start, time.time_ns() + 2 * 10**9)
    (rc_a, snap_a, out_a, err_a), (rc_b, snap_b, out_b, err_b) = results
    found = []
    if rc_a != rc_b:
        line = "exit code: rsync=%s xs=%s" % (rc_a, rc_b)
        found += [] if excused(line, case, err_a) else [line]
    found += [str(line) for line in compare(snap_a, snap_b, window=window) if not excused(str(line), case, err_a)]
    # Where rsync gives up: at a rule file it cannot follow, or on its own backups.
    if "backup mkdir" in err_a and "Permission denied" in err_a:
        return [], (err_a, err_b)
    if rc_a in (1, 11, 12) and re.search("merge file contains|backup mkdir", err_a) or "/old/" in err_a and "(22)" in err_a:
        return [], (err_a, err_b)
    # rsync 3.5 follows no link that leaves the destination; a file where a directory was to go.
    if rc_a == 23 and re.search("Too many levels|failed to stat .*Not a directory", err_a):
        return [], (err_a, err_b)
    # rsync's -H can wait for a name of a group for ever.
    if str(rc_a).startswith("timeout") and any(group == ["-H"] for group in chosen) and not str(rc_b).startswith("timeout"):
        return [], (err_a, err_b)
    if rc_b == 3 and "symbolic links" in err_b and "skipping directory ." in out_a:
        return [], (err_a, err_b)
    # Two sources with the same linked file; a pull of names in one another.
    if rc_a == 2 and re.search("hard-link gnum|hlink.c|Invalid packet at end of run", err_a) or rc_a == 4 and "rejecting excluded" in err_a:
        return [], (err_a, err_b)
    # It goes on into a directory --ignore-existing kept it from making; and it still deletes
    # when a source could not be removed.
    if "--ignore-existing" in case.argv(chosen, "", "") and rc_a == 23 and rc_b == 0 or "failed to remove" in err_b:
        return [], (err_a, err_b)
    # What rsync was not permitted to do in a read-only directory, xs opened it up for.
    if rc_a == 23 and rc_b == 0 and "Permission denied" in err_a:
        return [], (err_a, err_b)
    if "has no referent" in err_a or "Permission denied" in err_a:
        # As in `excused`: what is deleted, or made, before and after an error.
        out_a = out_b = ""
    argv = case.argv(chosen, "", "")
    if "-vv" in argv and ("--delete-after" in argv or "-L" in argv or "third/" in argv):
        # What rsync says of the rules as it looks again at each directory, or at each source.
        out_a, out_b = (re.sub(r"(?m)^\[(sender|generator)\] .*\n", "", out) for out in (out_a, out_b))
    if any(arg.startswith("--append") for arg in argv) and any("-dest=" in arg or arg == "-y" for arg in argv):
        out_a = out_b = ""
    if "--append-verify" in argv:
        # Sent again once the first attempt fails to verify, which rsync says twice.
        out_a, out_b = "\n".join(sorted(set(out_a.splitlines()))), "\n".join(sorted(set(out_b.splitlines())))
    if "-n" in argv:
        # rsync does not look whether something in an extra directory stays.
        out_a, out_b = (re.sub(r"(?m)^(\*deleting|deleting|cannot delete) .*\n", "", out) for out in (out_a, out_b))
    if cfg.stdout and shown(out_a) != shown(out_b):
        a, b = shown(out_a), shown(out_b)
        found += ["stdout only rsync: " + line for line in a if line not in b][:6]
        found += ["stdout only xs:    " + line for line in b if line not in a][:6]
    return found, (err_a, err_b)


def minimise(case, chosen, cfg):
    """The fewest option groups that still differ, taking one out at a time."""
    changed = True
    while changed:
        changed = False
        for index in range(len(chosen)):
            fewer = chosen[:index] + chosen[index + 1:]
            if differences(case, fewer, cfg)[0]:
                chosen, changed = fewer, True
                break
    return chosen


def one(seed, cfg):
    case = Case(seed, cfg.remote)
    line = " ".join(case.argv(case.options, "", "BIN"))
    line = case.how + ": " + re.sub("fakehost:/?", "", line)
    if not cfg.known and any(re.search(pattern, line) for pattern, *_ in KNOWN):
        return None
    found, _ = differences(case, case.options, cfg)
    if not found:
        return None
    # Twice, so that a clock tick or rsync's own races are not findings.
    if not differences(case, case.options, cfg)[0]:
        return None
    chosen = minimise(case, case.options, cfg)
    found, errors = differences(case, chosen, cfg)
    return case, chosen, found, errors


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--xsync", required=True)
    parser.add_argument("--rsync", default="/usr/bin/rsync")
    parser.add_argument("-n", type=int, default=300, help="cases to run")
    parser.add_argument("--seed", type=int, default=1, help="the first case's seed")
    parser.add_argument("--stdout", action="store_true", help="compare what is printed too")
    parser.add_argument("--remote", action="store_true", help="push and pull through fakessh.sh as well")
    parser.add_argument("--known", action="store_true", help="run cases with known differences too")
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--stop", type=int, default=20, help="stop after this many findings")
    parser.add_argument("-v", action="store_true", help="show the trees and stderr of a finding")
    cfg = parser.parse_args()
    cfg.xsync, cfg.rsync = os.path.abspath(cfg.xsync), os.path.abspath(cfg.rsync)
    cfg.tmp = tempfile.mkdtemp(prefix="xsfuzz-")
    home = os.path.join(cfg.tmp, "home")
    os.mkdir(home)
    cfg.env = tool_env(home)
    findings = 0
    ran = 0
    try:
        with concurrent.futures.ThreadPoolExecutor(cfg.jobs) as pool:
            for result in pool.map(lambda seed: one(seed, cfg), range(cfg.seed, cfg.seed + cfg.n)):
                ran += 1
                if result is None or findings >= cfg.stop:
                    continue
                findings += 1
                case, chosen, found, errors = result
                print("seed %d (%s): %s" % (case.seed, case.how, " ".join(map(difftest.shlex.quote, case.argv(chosen, "", "BIN")))))
                for line in found[:8]:
                    print("    " + line)
                if cfg.v:
                    print("  src   =", brief(case.src))
                    print("  dst   =", brief(case.dst))
                    print("  third =", brief(case.third))
                    print("  rsync:", errors[0].strip()[:600])
                    print("  xs   :", errors[1].strip()[:600])
    finally:
        wipe(cfg.tmp)
    print("%d of %d cases differ" % (findings, ran))
    return 1 if findings else 0


if __name__ == "__main__":
    sys.exit(main())

#!/usr/bin/env python3
"""rsync's options, one vector at a time, through rsync and xs on one small tree: does xs take
each as rsync's option parser (popt) does, with the same exit code and the same resulting tree?

    options_test.py --xsync PATH [--rsync PATH] [--stdout] [-v]

An option this rsync does not know but xs does is no difference: rsync's versions differ in that
themselves, and xs takes a `--no-` form of a few options that rsync leaves out.
"""

import argparse
import concurrent.futures
import os
import subprocess
import sys
import tempfile

from difftest import tool_env, wipe

LONG = """
verbose no-verbose no-v quiet no-quiet no-q no-motd motd stats no-stats human-readable no-human-readable no-h
dry-run no-dry-run no-n archive recursive no-recursive no-r inc-recursive no-inc-recursive i-r no-i-r dirs no-dirs
no-d old-dirs old-d perms no-perms no-p executability no-executability no-E acls no-acls no-A xattrs no-xattrs no-X
times no-times no-t atimes no-atimes no-U open-noatime no-open-noatime crtimes no-crtimes no-N omit-dir-times
no-omit-dir-times no-O omit-link-times no-omit-link-times no-J modify-window=1 super no-super fake-super
no-fake-super owner no-owner no-o group no-group no-g no-D devices no-devices copy-devices no-copy-devices
write-devices no-write-devices specials no-specials links no-links no-l copy-links no-copy-links no-L
copy-unsafe-links safe-links munge-links no-munge-links copy-dirlinks keep-dirlinks hard-links no-hard-links no-H
relative no-relative no-R implied-dirs no-implied-dirs no-i-d i-d chmod=u+x ignore-times no-ignore-times no-I
size-only one-file-system no-one-file-system no-x update existing ignore-non-existing ignore-existing max-size=1M
min-size=1 max-alloc=1G sparse no-sparse no-S preallocate inplace no-inplace append append-verify no-append del
delete delete-before delete-during delete-delay delete-after delete-excluded delete-missing-args ignore-missing-args
remove-sent-files remove-source-files force force-delete no-force no-force-delete ignore-errors no-ignore-errors
max-delete=5 cvs-exclude whole-file no-whole-file no-W checksum no-checksum no-c checksum-choice=md5 cc=xxh3
block-size=700 compare-dest=/tmp copy-dest=/tmp link-dest=/tmp fuzzy no-fuzzy no-y compress no-compress no-z
old-compress new-compress compress-choice=zstd zc=zlibx zc=none skip-compress=gz compress-level=5 zl=3 zstd-level=3
progress no-progress partial no-partial partial-dir=.p delay-updates no-delay-updates prune-empty-dirs
no-prune-empty-dirs no-m log-file=/dev/null log-file-format=%f no-log-file out-format=%n log-format=%n
itemize-changes no-itemize-changes no-i bwlimit=1M no-bwlimit backup no-backup backup-dir=bak suffix=.x list-only
read-batch=/nonexistent write-batch=/dev/null from0 no-from0 old-args no-old-args secluded-args no-secluded-args
protect-args no-protect-args no-s trust-sender no-trust-sender numeric-ids no-numeric-ids usermap=0:0 groupmap=0:0
timeout=30 no-timeout contimeout=3 no-contimeout fsync no-fsync stop-after=5 time-limit=5 stop-at=23:59 rsh=ssh
rsync-path=rsync temp-dir=/tmp iconv=. no-iconv ipv4 ipv6 8-bit-output no-8-bit-output no-8 qsort copy-as=me
address=1.2.3.4 port=873 sockopts=x password-file=/dev/null early-input=/dev/null blocking-io no-blocking-io
outbuf=L remote-option=--version-x protocol=31 checksum-seed=3 msgs2stderr no-msgs2stderr stderr=errors stderr=all
info=name info=none info=all0 info=del2,name0 info=help info=bogus info=name9 info=STATS2 debug=none debug=all
debug=flist2 debug=bogus no-whole-file mkpath no-mkpath one-file-system no-specials files-from=/dev/null exclude=a
include=a exclude-from=/dev/null include-from=/dev/null filter=bogus chmod=bogus max-size=x min-size=x
modify-window=x max-delete=x bwlimit=x timeout=x compress-level=x chown=root chown=: chown=nosuchuser_x usermap=x
groupmap=1:2:3 block-size=x zc=bogus cc=bogus protocol=5 checksum-seed=x stop-at=x stop-after=0 suffix=a/b suffix=
backup-dir= partial-dir= temp-dir=/nonexistent compare-dest=/nonexistent server sender detach no-detach config=x
dparam=x bogus no-bogus archive=1 verbose=2 perms=x delete=1 timeout bwlimit
""".split()

SHORT = """
v q n a r d l L k K H p E A X t U O J o g D x u I c W S y b z P i h m C F 0 8 s R 4 6 N j Z G w Q V vv vvv qv hh hhh
xx FF yy UU ii XX zz aAXH rlptgoD aP
""".split()

# Values, combinations and mistakes.
VECTORS = [
    ["--filter=- a"], ["-e", "ssh"], ["-essh"], ["-e=ssh"], ["-T", "/tmp"], ["-B700"], ["-B", "700"], ["-B=700"],
    ["-f", "- a"], ["-f- a"], ["-@1"], ["-@", "-1"], ["-M--quiet"], ["-M", "--quiet"], ["-Mx"],
    ["--compress-level", "3"], ["--exclude", "a"], ["--max-size", "0x10"], ["--timeout", "0x10"], ["--max-delete=-1"],
    ["--modify-window=-1"], ["--max-size=1.5K"], ["--max-size=1KB"], ["--max-size=1K-1"], ["--max-size=1K+1"],
    ["--bwlimit=1.5m"], ["--bwlimit=0"], ["--delete", "--delete-before", "--delete-after"],
    ["--del", "--delete-before"], ["--delete-after", "--delete-excluded"], ["--inplace", "--partial-dir=x"],
    ["--sparse", "--inplace"], ["--append", "--whole-file"], ["--link-dest=/a", "--copy-dest=/b"], ["--delete", "-d"],
    ["--delete"], ["--delete", "-r"], ["-a", "--files-from=/dev/null"], ["--compare-dest=x", "-y"],
    ["--remove-source-files", "--remove-sent-files"], ["--ignore-missing-args", "--delete-missing-args"],
    ["--backup", "--suffix="], ["--delay-updates", "--inplace"], ["--min-size=5", "--max-size=3"],
    ["--usermap=0:0", "--chown=x"], ["--usermap=0:0", "--usermap=1:1"], ["-aR", "--no-implied-dirs"],
    ["--list-only", "--write-batch=x"], ["--itemize-changes", "--out-format="], ["-z", "--zc=none"],
    ["-c", "--cc=none"], ["-c", "--cc=md5,none"], ["--cc=none,md5", "-c"], ["-aW", "--no-W"], ["-a", "--no-D"],
    ["-a", "--no-o", "--no-g"], ["--super", "-a"], ["-n", "--delete", "-r"], ["--daemon", "--bogus"], ["--help"],
    ["--version"], ["-h"], ["-V"], ["--"], ["-"], ["--compress", "--zl=0"], ["--zl=-1"], ["--zc=lz4", "--zl=3"],
    ["--zc=zstd", "--zl=22"], ["--skip-compress="], ["--skip-compress=g[z"], ["--log-file=/nonexistent/x"],
    ["--timeout=-1"], ["--max-alloc=0"], ["--max-alloc=1T"], ["--out-format=%C", "-c", "-a"], ["--info=progress2"],
    ["--info=progress"], ["--info="], ["--debug="], ["--outbuf=x"], ["--outbuf=n"], ["--outbuf=block"],
    ["--chmod=D755,F644", "-a"], ["--chmod=a+X", "-a"], ["--chown=:"], ["--files-from=/nonexistent"],
    ["--exclude-from=/nonexistent"],
]

# Where xs differs on purpose. Also a table in docs/differences.md (differences.py --write).
KNOWN = {
    ("--server",): "both wait for a client, and end in their own way when there is none",
    ("-M--quiet",): "in a local copy rsync 3.2.8 makes a directory beside the destination for it",
    ("-M", "--quiet"): "the same",
    ("--list-only", "--write-batch=x"): "xs lists, and writes no batch file for it",
    ("--read-batch=/nonexistent",): "xs has no batch files, and says so (exit 1)",
    ("--write-batch=/dev/null",): "the same",
    ("--contimeout=3",): "xs gives it to ssh, so it is not for a daemon alone",
    ("--remote-option=--version-x",): "xs knows which options the other end takes, and refuses the rest itself",
    ("--files-from=/dev/null",): "rsync 3.5 fails on a closed descriptor when standard input is /dev/null",
    ("-a", "--files-from=/dev/null"): "the same",
}


def make(root):
    os.makedirs(root + "/src/sub")
    os.makedirs(root + "/dst")
    for name, text in (("src/a", "hello\n"), ("src/sub/b", "world\n" * 300), ("src/c.gz", "zz"), ("dst/old", "old"), ("dst/a", "other")):
        with open(root + "/" + name, "w") as file:
            file.write(text)
    os.symlink("a", root + "/src/l")
    for name in ("src/a", "src/sub/b", "src/c.gz", "src/l", "src/sub", "dst/old", "dst/a", "dst", "src"):
        os.utime(root + "/" + name, (1.5e9, 1.5e9), follow_symlinks=False)


def tree(root):
    found = []
    for folder, names, files in os.walk(root):
        for name in sorted(names + files):
            path = os.path.join(folder, name)
            stat = os.lstat(path)
            when = int(stat.st_mtime) if stat.st_mtime < 1.7e9 else "now"
            data = os.readlink(path) if os.path.islink(path) else ""
            if os.path.isfile(path) and not os.path.islink(path):
                with open(path, "rb") as file:
                    data = file.read()
            found.append((os.path.relpath(path, root), oct(stat.st_mode), when, data))
    return sorted(found)


def run(binary, vector, cfg):
    top = tempfile.mkdtemp(dir=cfg.tmp)
    root = top + "/w"
    make(root)
    done = subprocess.run([binary, "-r"] + vector + ["src/", "dst"], cwd=root, stdin=subprocess.DEVNULL, capture_output=True,
                          timeout=60, env=cfg.env)
    result = done.returncode, tree(root), done.stdout.decode("latin1"), done.stderr.decode("latin1")
    wipe(top)
    return result


def compare(vector, cfg):
    if tuple(vector) in KNOWN:
        return None
    want, have = run(cfg.rsync, vector, cfg), run(cfg.xsync, vector, cfg)
    if want[0] == 1 and "unknown option" in want[3] and have[0] != 1:
        return None
    if "preallocation is not supported on this" in want[3]:
        return None
    why = []
    if want[0] != have[0]:
        why.append("exit code: rsync=%d xs=%d" % (want[0], have[0]))
    if want[1] != have[1]:
        why.append("tree")
    if cfg.stdout and want[2] != have[2]:
        why.append("stdout")
    return (vector, why, want, have) if why else None


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--xsync", required=True)
    parser.add_argument("--rsync", default="/usr/bin/rsync")
    parser.add_argument("--stdout", action="store_true", help="compare what is printed too")
    parser.add_argument("-v", action="store_true", help="show the entries that differ")
    cfg = parser.parse_args()
    cfg.xsync, cfg.rsync = os.path.abspath(cfg.xsync), os.path.abspath(cfg.rsync)
    os.umask(0o022)
    cfg.tmp = tempfile.mkdtemp(prefix="xsoptions-")
    os.mkdir(cfg.tmp + "/home")
    cfg.env = tool_env(cfg.tmp + "/home")
    vectors = [["--" + name] for name in LONG] + [["-" + name] for name in SHORT] + VECTORS
    try:
        with concurrent.futures.ThreadPoolExecutor(4) as pool:
            found = [item for item in pool.map(lambda vector: compare(vector, cfg), vectors) if item]
    finally:
        wipe(cfg.tmp)
    for vector, why, want, have in found:
        print("%s: %s" % (" ".join(vector), ", ".join(why)))
        for name, side in (("rsync", want), ("xs", have)):
            print("    %-5s %s" % (name, (side[3] or side[2]).strip().split("\n")[0][:160]))
        if cfg.v and want[1] != have[1]:
            print("    only rsync:", [entry for entry in want[1] if entry not in have[1]][:4])
            print("    only xs:   ", [entry for entry in have[1] if entry not in want[1]][:4])
    print("%d of %d option vectors differ" % (len(found), len(vectors)))
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())

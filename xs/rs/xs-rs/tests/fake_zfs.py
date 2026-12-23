#!/usr/bin/env python3
"""A stand-in for `zfs`, enough for xs's --journal tests (tests/journal.rs).

xs runs it in place of zfs when $XS_RS_ZFS names it. Its state is a JSON file named
by $FAKE_ZFS_STATE:

    {"datasets": [{"name": "tank/src", "mountpoint": "/tmp/.../src", "guid": 7}],
     "snapshots": {},          # name -> {"guid": N, "manifest": {...}}
     "deny": [],               # subcommands to refuse, as zfs does without `zfs allow`
     "calls": []}              # every command line, for the tests to read

A snapshot is a manifest of the dataset's tree (inode, type, times, link count); `diff`
compares two of them, or one with the live tree, by inode as `zfs diff -F -H` reports.
"""

import json
import os
import stat
import sys


def load():
    with open(os.environ["FAKE_ZFS_STATE"]) as f:
        return json.load(f)


def save(state):
    path = os.environ["FAKE_ZFS_STATE"]
    with open(path + ".new", "w") as f:
        json.dump(state, f)
    os.replace(path + ".new", path)


def fail(text, code=1):
    sys.stderr.write(text + "\n")
    sys.exit(code)


def kind(mode):
    if stat.S_ISDIR(mode):
        return "/"
    if stat.S_ISLNK(mode):
        return "@"
    if stat.S_ISSOCK(mode):
        return "="
    if stat.S_ISFIFO(mode):
        return "|"
    if stat.S_ISBLK(mode) or stat.S_ISCHR(mode):
        return "B"
    return "F"


def manifest(root):
    out = {}

    def record(rel, path):
        st = os.lstat(path)
        out[str(st.st_ino)] = {
            "path": rel,
            "type": kind(st.st_mode),
            "mtime": st.st_mtime_ns,
            "ctime": st.st_ctime_ns,
            "nlink": st.st_nlink,
        }

    record("", root)
    for top, dirs, files in os.walk(root):
        for name in dirs + files:
            path = os.path.join(top, name)
            record(os.path.relpath(path, root), path)
    return out


def escape(text):
    out = []
    for b in os.fsencode(text):
        if 32 < b < 127 and b != ord("\\"):
            out.append(chr(b))
        else:
            out.append("\\%04o" % b)
    return "".join(out)


def absolute(mountpoint, rel):
    return escape(mountpoint if rel == "" else os.path.join(mountpoint, rel))


def dataset_of(state, name):
    for dataset in state["datasets"]:
        if dataset["name"] == name:
            return dataset
    return None


def main(argv):
    state = load()
    state["calls"].append(argv)
    save(state)
    command, args = argv[0], argv[1:]
    if command in state.get("deny", []):
        target = args[-1] if args else ""
        fail(f"cannot {command} '{target}': permission denied")
    if command == "list" and args[-1][:1] in "/.":
        path = os.path.realpath(args[-1])
        found = [d for d in state["datasets"] if (path + "/").startswith(os.path.realpath(d["mountpoint"]) + "/")]
        if not found:
            fail(f"cannot open '{args[-1]}': not a ZFS filesystem")
        print(max(found, key=lambda d: len(d["mountpoint"]))["name"])
        return
    if command == "list" and "filesystem" in args:
        for dataset in state["datasets"]:
            print(f"{dataset['name']}\t{dataset['mountpoint']}\tyes")
        return
    if command == "list" and "snapshot" in args:
        name = args[-1]
        for snapshot in sorted(state["snapshots"]):
            if snapshot.startswith(name + "@"):
                print(snapshot)
        return
    if command == "get":
        name = args[-1]
        if name in state["snapshots"]:
            print(state["snapshots"][name]["guid"])
            return
        dataset = dataset_of(state, name)
        if dataset is None:
            fail(f"cannot open '{name}': dataset does not exist")
        print(dataset["guid"])
        return
    if command == "snapshot":
        name = args[-1]
        dataset = dataset_of(state, name.split("@")[0])
        if dataset is None:
            fail(f"cannot open '{name.split('@')[0]}': dataset does not exist")
        if name in state["snapshots"]:
            fail(f"cannot create snapshot '{name}': dataset already exists")
        state["next_guid"] = state.get("next_guid", 1000) + 1
        state["snapshots"][name] = {"guid": state["next_guid"], "manifest": manifest(dataset["mountpoint"])}
        save(state)
        return
    if command == "destroy":
        name = args[-1]
        if name not in state["snapshots"]:
            fail(f"could not find any snapshots to destroy; check snapshot names.")
        del state["snapshots"][name]
        save(state)
        return
    if command == "diff":
        names = [arg for arg in args if not arg.startswith("-")]
        base = names[0]
        if base not in state["snapshots"]:
            fail(f"cannot open '{base}': dataset does not exist")
        dataset = dataset_of(state, base.split("@")[0])
        old = state["snapshots"][base]["manifest"]
        if len(names) > 1 and "@" in names[1]:
            if names[1] not in state["snapshots"]:
                fail(f"cannot open '{names[1]}': dataset does not exist")
            new = state["snapshots"][names[1]]["manifest"]
        else:
            new = manifest(dataset["mountpoint"])
        mount = dataset["mountpoint"]
        for ino, entry in old.items():
            if ino not in new or new[ino]["type"] != entry["type"]:
                print(f"-\t{entry['type']}\t{absolute(mount, entry['path'])}")
        for ino, entry in new.items():
            before = old.get(ino)
            if before is None or before["type"] != entry["type"]:
                print(f"+\t{entry['type']}\t{absolute(mount, entry['path'])}")
            # As write_inuse_diffs_one does: a link count change wins over a rename.
            elif entry["type"] != "/" and before["nlink"] != entry["nlink"]:
                print(f"M\t{entry['type']}\t{absolute(mount, entry['path'])}\t({entry['nlink'] - before['nlink']:+d})")
            elif before["path"] != entry["path"]:
                print(f"R\t{entry['type']}\t{absolute(mount, before['path'])}\t{absolute(mount, entry['path'])}")
            elif before["ctime"] != entry["ctime"] or before["mtime"] != entry["mtime"]:
                print(f"M\t{entry['type']}\t{absolute(mount, entry['path'])}")
        return
    fail(f"fake zfs: unsupported command: {' '.join(argv)}", 2)


if __name__ == "__main__":
    main(sys.argv[1:])

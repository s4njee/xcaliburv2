#!/usr/bin/env python3
"""LAB-4 spike: join ncdu exports from several machines into one, each machine a folder.

    join.py OUT.json NAME=SCAN.json [NAME=SCAN.json ...]

Each scan's root (its path, such as "/home") becomes a folder named NAME under a root called
"All machines". Machines can repeat device numbers, and xx-du counts a hard-linked file once per
(device, inode), so each machine's device numbers are moved into a range of their own.

The files are read through mmap and written out in pieces, so a join of many gigabytes needs
little memory. Only their structure is read: names are copied as their bytes.
"""

import mmap
import re
import sys

DEV = re.compile(rb'(?<!\\)"dev":(\d+)')


def skip_value(data: bytes, i: int) -> int:
    """The index after the JSON value at `i` (an object or array here), strings respected."""
    depth = 0
    in_string = False
    while True:
        c = data[i]
        if in_string:
            if c == 0x5C:  # backslash
                i += 1
            elif c == 0x22:
                in_string = False
        elif c == 0x22:
            in_string = True
        elif c in (0x5B, 0x7B):
            depth += 1
        elif c in (0x5D, 0x7D):
            depth -= 1
            if depth == 0:
                return i + 1
        i += 1


def root_span(data) -> tuple[int, int]:
    """Where the root of `[1,2,{meta},ROOT]` is."""
    m = re.compile(rb'\s*\[\s*1\s*,\s*\d+\s*,\s*').match(data)
    if not m:
        sys.exit("not an ncdu export")
    after_meta = skip_value(data, m.end())
    start = re.compile(rb'\s*,\s*').match(data, after_meta).end()
    # The root runs to the export's closing bracket: walking gigabytes to find it would be slow.
    end = data.rfind(b"]")
    while data[end - 1 : end] in (b" ", b"\n", b"\r", b"\t"):
        end -= 1
    return start, end


def write_root(out, data, name: bytes, machine: int) -> None:
    """The scan's root, renamed `name`, its device numbers moved, written to `out` in pieces."""
    start, end = root_span(data)
    info_at = data.find(b'{', start)
    m = re.compile(rb'\{"name":"((?:[^"\\]|\\.)*)"').match(data, info_at)
    out.write(data[start : m.start(1)])
    out.write(name)
    shift = machine << 40
    at = m.end(1)
    for d in DEV.finditer(data, at, end):
        out.write(data[at : d.start(1)])
        out.write(b"%d" % (int(d.group(1)) + shift))
        at = d.end(1)
    out.write(data[at:end])


def main() -> None:
    out, *pairs = sys.argv[1:]
    if not pairs:
        sys.exit(__doc__)
    with open(out, "wb") as f:
        f.write(b'[1,2,{"progname":"lab4-join","progver":"0"},\n[{"name":"All machines"}')
        for machine, pair in enumerate(pairs, start=1):
            name, path = pair.split("=", 1)
            with (
                open(path, "rb") as scan,
                mmap.mmap(scan.fileno(), 0, access=mmap.ACCESS_READ) as data,
            ):
                f.write(b",\n")
                write_root(f, data, name.encode(), machine)
        f.write(b"]]\n")


if __name__ == "__main__":
    main()

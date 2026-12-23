#!/usr/bin/env python3
"""Write the xsfs sample frames from the tables in docs/xsfs-protocol.md.

A third encoder, apart from kernel/proto.h and rs/xsfs/src/proto.rs, so neither codec checks
itself against its own output. Each line of a .hex file is one field, with its name.
"""
import os
import struct

HERE = os.path.dirname(os.path.abspath(__file__))
HANDLE_A = bytes(range(0x01, 0x11))
HANDLE_B = bytes(range(0xA0, 0xB0))
ATTR = [  # (field, struct format, value)
    ("mode", "<I", 0o100644), ("nlink", "<I", 2), ("uid", "<I", 1000), ("gid", "<I", 100),
    ("rdev_major", "<I", 0), ("rdev_minor", "<I", 0),
    ("size", "<Q", 5_000_000_000), ("blocks", "<Q", 8), ("ino", "<Q", 0x1_0000_002A),
    ("change", "<Q", 0xFEED),
    ("atime_sec", "<q", 1_766_016_000), ("atime_nsec", "<I", 123_456_789), ("blksize", "<I", 4096),
    ("mtime_sec", "<q", -1), ("mtime_nsec", "<I", 999_999_999), ("reserved", "<I", 0),
    ("ctime_sec", "<q", 0x1_0000_0000), ("ctime_nsec", "<I", 0), ("reserved", "<I", 0),
]


def frame(name, title, op, ident, fields, reply=True, status=0):
    body = [(n, struct.pack(f, v) if f else v) for n, f, v in fields]
    length = 24 + sum(len(b) for _, b in body)
    head = [("length", "<I", length), ("opcode", "<H", op), ("flags", "<H", 1 if reply else 0),
            ("id", "<Q", ident), ("status", "<I", status), ("reserved", "<I", 0)]
    rows = [(n, struct.pack(f, v)) for n, f, v in head] + body
    with open(os.path.join(HERE, name + ".hex"), "w") as out:
        out.write(f"# {title}\n# Written by make.py from docs/xsfs-protocol.md.\n")
        for n, b in rows:
            out.write(f"{b.hex(' '):<48} # {n}\n")


def string(s):
    return struct.pack("<H", len(s)) + s


frame("hello_request", "HELLO request, id 1: version 1 to 1, max frame 1052672, max I/O 1048576, "
      "64 credits, no capabilities", 1, 1, [
          ("magic", "<I", 0x31465358), ("min_version", "<H", 1), ("max_version", "<H", 1),
          ("max_frame", "<I", 1_052_672), ("max_io", "<I", 1_048_576), ("credits", "<H", 64),
          ("reserved", "<H", 0), ("caps", "<Q", 0)], reply=False)
frame("hello_reply", "HELLO reply, id 1: version 1, 32 credits, max frame 266240, max I/O 262144, "
      "epoch 0x0123456789abcdef", 1, 1, [
          ("version", "<H", 1), ("credits", "<H", 32), ("max_frame", "<I", 266_240),
          ("max_io", "<I", 262_144), ("reserved", "<I", 0), ("caps", "<Q", 0),
          ("epoch", "<Q", 0x0123456789ABCDEF)])
frame("lookup_request", "LOOKUP request, id 0x1122334455667788: handle 01..10, the name "
      "\"caf\\xc3\\xa9-\\xff\" (bytes, not UTF-8)", 4, 0x1122334455667788, [
          ("handle", None, HANDLE_A), ("name", None, string(b"caf\xc3\xa9-\xff"))], reply=False)
frame("lookup_reply", "LOOKUP reply, id 0x1122334455667788: handle a0..af; attributes "
      "mode 0o100644, nlink 2, uid 1000, gid 100, size 5000000000, blocks 8, ino 0x10000002a, "
      "change 0xfeed, atime 1766016000.123456789, blksize 4096, mtime -1.999999999, "
      "ctime 4294967296.0", 4, 0x1122334455667788,
      [("handle", None, HANDLE_B)] + ATTR)
frame("readdir_reply", "READDIR reply, id 9: verifier 0xdeadbeefcafef00d, eof; entries "
      "(next 1, ino 11, directory, \"sub\") and (next 2, ino 12, regular, \"a b.txt\")", 5, 9, [
          ("verifier", "<Q", 0xDEADBEEFCAFEF00D), ("count", "<I", 2), ("eof", "<B", 1),
          ("reserved", None, bytes(3)),
          ("next", "<Q", 1), ("ino", "<Q", 11), ("type", "<B", 2), ("reserved", "<B", 0),
          ("name", None, string(b"sub")),
          ("next", "<Q", 2), ("ino", "<Q", 12), ("type", "<B", 1), ("reserved", "<B", 0),
          ("name", None, string(b"a b.txt"))])
frame("read_reply", "READ reply, id 10: 5 bytes \"hello\", eof", 6, 10, [
          ("count", "<I", 5), ("eof", "<B", 1), ("reserved", None, bytes(3)),
          ("data", None, b"hello")])
frame("statfs_reply", "STATFS reply, id 11: blocks 1000, free 400, available 300, files 64, "
      "free files 32, block size 4096, longest name 255", 7, 11, [
          ("blocks", "<Q", 1000), ("bfree", "<Q", 400), ("bavail", "<Q", 300),
          ("files", "<Q", 64), ("ffree", "<Q", 32), ("bsize", "<I", 4096),
          ("namemax", "<I", 255)])
frame("getattr_stale", "GETATTR reply, id 3: STALE (70), empty body", 3, 3, [], status=70)

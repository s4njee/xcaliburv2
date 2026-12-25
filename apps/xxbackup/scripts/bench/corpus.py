#!/usr/bin/env python3
"""Makes the same test data every time: corpus.py NAME DIRECTORY SCALE, or corpus.py change DIRECTORY.

photos  files of 2 to 8 MB that do not compress       (4 GiB at scale 1)
image   one disk image with text, noise and holes     (4 GiB)
mail    small text files with long names              (100,000 files)
small   files of up to 2 KB, 100 in each directory    (1,000,000 files)
source  a source tree: text files of up to 60 KB      (60,000 files)
change  writes 1% of the files again
"""
import os
import random
import sys

WORDS = [
    "".join(random.Random(n).choices("abcdefghijklmnopqrstuvwxyz", k=2 + n % 9))
    for n in range(4000)
]


def text(rng, size):
    out = []
    length = 0
    while length < size:
        line = " ".join(rng.choices(WORDS, k=12)) + "\n"
        out.append(line)
        length += len(line)
    return "".join(out)[:size].encode()


def write(path, data):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as file:
        file.write(data)
    # Nothing that was written just now, which files caches do not trust.
    os.utime(path, (1_700_000_000, 1_700_000_000))


def main():
    name, root = sys.argv[1:3]
    rng = random.Random(name)
    if name == "change":
        paths = sorted(os.path.join(d, f) for d, _, files in os.walk(root) for f in files)
        for path in rng.sample(paths, max(1, len(paths) // 100)):
            size = os.path.getsize(path)
            with open(path, "r+b") as file:
                file.seek(rng.randrange(max(1, size)))
                file.write(rng.randbytes(min(1000, size + 1)))
        return
    scale = float(sys.argv[3])
    # Pieces of one text are much faster than new text.
    pool = text(rng, 8 << 20)

    def piece(size):
        at = rng.randrange(len(pool) - size)
        return pool[at : at + size]

    if name == "photos":
        for n in range(int(820 * scale)):
            data = rng.randbytes(rng.randrange(2_000_000, 8_500_000))
            write(f"{root}/20{n % 20:02}/IMG_{n:05}.jpg", data)
    elif name == "image":
        with open(os.path.join(root, "disk.img"), "wb") as file:
            for n in range(int(4096 * scale)):
                kind = n % 4
                if kind == 3:
                    file.seek(1 << 20, os.SEEK_CUR)
                else:
                    file.write(rng.randbytes(1 << 20) if kind else piece(1 << 20))
            file.truncate(int(4096 * scale) << 20)
    elif name == "mail":
        for n in range(int(100_000 * scale)):
            data = piece(rng.randrange(500, 12_000))
            write(f"{root}/folder{n % 40}/cur/{1_600_000_000 + n}.M{n}P1.host,S={len(data)}:2,S", data)
    elif name == "small":
        for n in range(int(1_000_000 * scale)):
            write(f"{root}/{n // 10_000}/{n // 100 % 100}/{n % 100}", piece(rng.randrange(2000)))
    elif name == "source":
        for n in range(int(60_000 * scale)):
            size = int(rng.paretovariate(1.2) * 2000) % 60_000
            write(f"{root}/dir{n % 97}/sub{n % 31}/file{n}.c", piece(size))
    else:
        sys.exit(__doc__)


main()

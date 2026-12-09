# xsv5 no-op prototype

A standalone Rust prototype of the xsv5 no-op path: each end keeps a persistent index of its
tree, refreshes it from the platform's change journal where there is one, and the two ends
compare 32-byte Merkle roots. Only when the roots differ do they exchange directory listings,
level by level, for the subtrees whose hashes differ. It detects differences; it does not
transfer anything.

```sh
cargo build --release
target/release/xsv5 noop SRC DST                 # either side may be host:path
target/release/xsv5 noop -c SRC host:DST         # compare content hashes too (rsync -c)
target/release/xsv5 index PATH                   # refresh the local index, print the root
target/release/xsv5 journal-cost PATH 5 60       # macOS: replay cost after N idle seconds
```

Exit status 0 means a no-op (roots match), 1 means differences were found and listed (`+`
source only, `-` destination only, `~` differs, with the reason). `--stats` prints each
side's refresh breakdown. The remote side runs `xsv5 serve` over `-e` (default `ssh`);
`--remote-bin` names its binary.

## How a refresh works

- **Index.** Per directory: the sorted entry list with type, mode, size, mtime, ctime, inode,
  link count, symlink target and, with `-c`, a BLAKE3 content hash. Each entry's leaf hash
  covers what rsync's `-a` quick check compares; a directory's hash covers its own metadata and
  the hash of its contents. The index lives in `~/Library/Caches/xsv5` or `~/.cache/xsv5`
  (`XSV5_CACHE` overrides), split into a small head (root hash, journal position) and a body.
- **Content hashes are ctime-keyed.** A cached hash is reused only while inode, size, mtime and
  ctime are all unchanged. Userspace can restore an mtime but not a ctime. Files whose ctime
  was within 2 s of the moment they were hashed are re-hashed next time (racy-git rule).
- **macOS journal.** The FSEvents history fseventsd keeps per volume. A refresh replays events
  under the root since the last saved event ID, up to a *fence*: a file created in the cache
  directory after the stream starts. When the fence's event arrives, every earlier change has
  been delivered, and its ID is the next starting point. No events and an unchanged root means
  the body is never read: a no-op costs the head, the replay and one round trip.
- **Incremental rescan.** Each event marks its directory (and itself, if a directory); each is
  normalized to its nearest indexed ancestor that still exists. Marked directories are
  relisted, new subdirectories walked whole, vanished ones dropped, and each relisted
  directory's own entry re-stat'd in its parent (its mtime lives there). Hashes are then
  recomputed bottom-up for the touched directories and their ancestors.
- **Elsewhere** (Linux here), and as the fallback: a parallel walk (`-j`, default
  min(CPUs, 16)) with `-c` content hashes reused from the saved index.

## When the journal is not trusted

The index falls back to a full walk when: there is no index, or its options, root path or root
inode differ; the volume's FSEvents UUID changed (history reset or purged); the replay reports
wrapped IDs, a moved root, or a mount inside the tree; the fence does not arrive within
`XSV5_FENCE_TIMEOUT` seconds (default 10); or the body does not match the head. Events marked
must-scan-subdirs (coalesced or dropped by the kernel or fseventsd) trigger a full rescan of
that subtree. Hardlinked files are re-stat'd on every run, because a write through a link
outside the tree is journalled under that other path. Only local volumes are journalled.

Known limits: changes made while the volume was mounted by another OS are not in its
history; network filesystems have no history; mtime is compared at whole seconds by default
(`--mtime-res s`), as rsync's default quick check does, and owner and group are not compared
unless `--owner`/`--group` are given (a non-root receiver cannot set them anyway).

## Tests

```sh
python3 tests/noop_test.py --bin target/release/xsv5 --work /tmp/xsv5-t
python3 tests/noop_test.py --bin target/release/xsv5 --work /tmp/xsv5-t --no-journal
python3 tests/noop_test.py --bin target/release/xsv5 --work /tmp/xsv5-t --rsh "$PWD/tests/fakessh.sh"
```

Each of 21 cases mutates a tree and checks that xsv5 reports the same topmost changed paths
as `rsync -ani --delete` (and `-anic`), then that both agree on a no-op after resyncing. The
cases include renames and moves across the tree boundary, type changes, symlink retargets,
hardlinks changed from outside, changes through the `/System/Volumes/Data` firmlink, a root
chmod, same-size same-mtime rewrites, and a burst of 200 creates right before the run.

## Benchmark

`bench/noop_bench.py` runs rsync, xs-c++, xs-rs, `xsv5 --no-journal` and `xsv5` in rotating
order over identical copies of the lab's real-congress corpus, discarding block 0.

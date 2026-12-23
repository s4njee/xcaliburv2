# Experiment LAB-4: One map of every machine — results

backlog-experimental.md LAB-4, tried 2026-12-16. This is the "try first" scope: scan two machines,
join the files under one root, and open the result in `xxdu`, with no new interface.

**Verdict: it works with what exists, plus a 70-line join (`join.py`).** freya's `/home` and the
Mac's home folder open as one map of 2.7 TB in 95.8 million items. Each machine is a tile at the
top. Whether that answers anything two separate maps don't is the entry's own test, and it is the
owner's to judge by looking at it.

## What was run

| Step | freya (`/home`, ZFS) | mbp (`~`, APFS) |
|---|---|---|
| Scan, `xxdu --export` | 75 s, 27.3 M items, 1.4 TB, 3 unreadable | 1012 s, 68.5 M items, 1.27 TB, 30,239 unreadable |
| Export file | 2.15 GB | 4.55 GB |
| Copy to freya (`rsync -z`) | — | 9 s |

- **Join (`join.py` here):** 60 s for 6.7 GB out. Its peak resident size is 8.5 GB, but that is
  almost all the mmap'd input, which the kernel can drop at any time. The script itself holds
  very little.
- **Import, `xxdu --summary`:** 45 s and 11.2 GB peak for 95.8 M items. The result is "All
  machines: 2.7 TB", with freya 1.4 TB and mbp 1.3 TB, the same as the scans themselves.

The scans and the joined file stay out of the repository, since they list every file name:
`~/.cache/lab4` on freya (13 GB) and `~/Library/Caches/lab4` on the Mac (4.5 GB).

## Findings

1. **Device numbers must be moved apart.** xx-du counts a hard-linked file once per
   (device, inode), and two machines can repeat both. Joining one scan with itself without the
   shift gave 311 KB instead of 614 KB: the second machine's hard-linked file was dropped.
   `join.py` adds machine × 2⁴⁰ to every `dev`. A real version must do the same, or key links
   by machine.
2. **`xdu HOST:PATH` wasn't usable for the Mac.** It needs `xdu` installed there, and the Mac
   only has the xxplorer checkout. On the Mac, `xxdu --export` scanned locally and the file was
   copied over. A real version should scan each machine with what it has, and fetch the file.
3. **The Mac's scan is the slow one.** 68 M items took 17 min on APFS against 75 s for 27 M on
   freya's ZFS. Over ssh, the 30,239 folders macOS protects for privacy can't be read: the ssh
   shell has no Full Disk Access. The map shows them as unreadable, not as empty.
4. **Memory is the limit, not the format.** 96 M items need 11 GB just to import, before any
   window. All my storage on two machines fits on freya (61 GB), but not on a smaller machine.
   Merging small files into their folder at import, as the treemap already does when it draws,
   would be the lever.
5. **Small bug seen in passing.** `xxdu --summary FILE | head -1` panics with "failed printing to
   stdout: Broken pipe". The summary should stop quietly when its reader goes away.

## To look at it

```sh
xxdu --import ~/.cache/lab4/all.json
```

This needs about 11 GB free. The map opens with freya and mbp as its two top tiles.

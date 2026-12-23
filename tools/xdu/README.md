# xdu

Find what fills a disk. `xdu` scans a folder in parallel and lets you browse it by size while it
scans, as ncdu does. It can also show the folder as a treemap, scan another machine over ssh, and
move what you don't need to the Trash.

```sh
xdu                             # this folder
xdu /home                       # another one
xdu --cross-filesystems /       # the disks mounted below it too
xdu apollo:/mnt                 # another machine's
xdu --exclude '*.iso' --exclude node_modules ~

xdu -o scan.json /srv           # write the scan instead of browsing it
xdu -f scan.json                # browse it later, or on another machine
ncdu -o - /srv | xdu -f -       # ncdu's files work, and ncdu reads xdu's
```

Build with `cargo build --release --locked -p xdu`, or install with
`cargo install --locked --path xdu`. The program needs only libc.

## Keys

| Key | What it does |
|---|---|
| `↑` `↓` `j` `k`, PgUp, PgDn, Home, End | Move |
| Enter, `→`, `l` | Open the folder |
| `←`, `h`, Backspace | Go back up |
| `t` | Switch between the list and the treemap |
| `s` `n` `C` `M` | Sort by size, name, items or newest; again to reverse |
| `a` | Switch between space used on disk and file lengths |
| `e` | Hide or show hidden items |
| `i` | Details of the selected item |
| `!` | What could not be read, and why |
| `r` | Scan this folder again |
| `d` | Move to the Trash |
| `u` | Put back what `d` moved, newest first |
| `D` | Delete for good, after a question |
| `?` | All of this, and what the marks mean |
| `q` | Leave |

## What is counted

- **One filesystem**, unless `--cross-filesystems` is given. The datasets of a ZFS pool and the subvolumes
  of a btrfs disk count as one. A folder on another disk is listed with `>`. To scan just that one, open it and
  press `r`.
- **Space on disk** rather than file lengths, so a sparse file counts for what it uses. `a` or `--apparent`
  shows lengths.
- **A file with several names once.** Such files are marked `H`. Deleting one name frees nothing until the last
  one goes.

## What keeps files safe

- `d` uses the desktop's Trash, so a file can also be restored from the file manager. The space is free
  only once the Trash is emptied.
- `D` deletes only when you answer `y`. Any other key keeps the item.
- Before either, the item is compared with what the scan saw. If it changed since, nothing happens, and `xdu`
  says to scan the folder again.
- `--read-only` turns both off. Saved scans and other machines' scans are always read-only.
- Names are shown with control characters escaped, so a file name cannot send commands to the terminal.

## Other machines

`xdu HOST:PATH` runs `xdu` there over ssh and browses the result here, so it must be installed on both. `HOST` is a name
from the suite's [`hosts.toml`](../../docs/hosts.example.toml) or anything ssh accepts. A host with `transport = "xsh"`
is reached through xsh. A path without a leading `/` starts in the home folder there.

`XCAL_XDU_REMOTE_BIN` names the program to run there, if it is not on its `PATH` or in `~/.local/bin`.

## Speed

One million files in 3,546 folders, on ext4 with the cache warm, each tool writing its scan to `/dev/null`. The
machine was also encoding video on all 32 threads. Median of 21 runs:

| | Time | Fastest | Slowest |
|---|---|---|---|
| `xdu` | 0.64 s | 0.44 s | 0.79 s |
| `ncdu` 2.9.2, as it comes | 2.75 s | 2.32 s | 3.30 s |
| `ncdu` 2.9.2 with `-t32` | 0.55 s | 0.34 s | 0.67 s |

`xdu` uses several threads by itself; ncdu uses one unless told otherwise. With the same 32 threads the two are about
equally fast. Both counted the same items and bytes. Run it yourself with
`python3 tools/xdu/bench/compare.py target/release/xdu DIR`.

## Exit codes

0 means everything was read. 1 means a scan was written with `-o` but some folders could not be read. 2 is a wrong
command line, and 20 an interrupted run. Other failures use the codes of `sysexits.h`, such as 66 for a folder that
is not there and 69 for a machine that could not be reached. `--progress=json` writes
[the suite's events](../../docs/events.md) to stderr.

The scanner, the treemap and the ncdu format come from [`xx-du`](../../xxplorer/crates/xx-du), which xxplorer's disk usage
view uses too. Trash and delete come from [`xx-ops`](../../xxplorer/crates/xx-ops).

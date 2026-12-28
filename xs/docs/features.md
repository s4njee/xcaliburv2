# xsync features

What xs does today, grouped by what a user wants from it, with the features that are planned shown
in the same places. Compared with the source tree on 2026-12-24; a test in
`xs-engine/src/lib.rs` checks that the program takes every option listed here as working, and refuses
every one listed as not supported.

The program is built from `rs/` and is called `xs`; servers may still have it as `xs-rs`, which some rows
below use. The C++ `xs` is retired and kept in `legacy/` as the reference for the wire protocol; its own features are in [reference.md](../../legacy/xs-cpp/docs/reference.md).

## How this document is kept

- **Status** is one of:
  - **Available**: in the current source tree, tested.
  - **Partial**: works, with the gaps named.
  - **Planned**: in a backlog; the ID links to it. All are in
    [backlog.md](../backlog.md), where F numbers are written `FEAT-F8`, letters with numbers
    like M6 or B1 are written `OPT-M6`, and P numbers are unchanged.
  - **Refused** (section 17): not supported; xs exits with an error before writing anything.
- **When a feature lands,** change its row's status and fill in the "Use" column. A planned feature
  already sits in the section it belongs to, so the document grows without being reorganised.
- **A new feature with no row** goes in the section it serves. Sections 13 to 16 exist for the larger
  features (`FEAT-` in the backlog) and are mostly planned for now.
- **Keep the "Use" column to the option or command.** How it works belongs in the README's "How it
  works" or in a design document, linked from the row.

## Contents

1. [Transfers](#1-transfers)
2. [Choosing what to copy](#2-choosing-what-to-copy)
3. [Deciding what changed](#3-deciding-what-changed)
4. [Deleting](#4-deleting)
5. [File metadata](#5-file-metadata)
6. [Safety and integrity](#6-safety-and-integrity)
7. [Resume and delta](#7-resume-and-delta)
8. [Speed and scale](#8-speed-and-scale)
9. [Remote hosts and transports](#9-remote-hosts-and-transports)
10. [Output, progress and logs](#10-output-progress-and-logs)
11. [Configuration](#11-configuration)
12. [Platforms and packaging](#12-platforms-and-packaging)
13. [Knowing what changed without walking](#13-knowing-what-changed-without-walking)
14. [Backup, history and verification](#14-backup-history-and-verification)
15. [Access without copying](#15-access-without-copying)
16. [Running jobs day to day](#16-running-jobs-day-to-day)
17. [Not supported](#17-not-supported)

---

## 1. Transfers

| Feature | Use | Status | Notes |
|---|---|---|---|
| Local copy | `xs-rs -a src/ dst/` | Available | The receiver runs as a forked peer over a pipe, with the same engine as a remote transfer |
| Push over ssh | `xs-rs -a src/ host:dst/` | Available | |
| Pull over ssh | `xs-rs -a host:src/ dst/` | Available | |
| rsync's trailing-slash rules | `src/` copies contents, `src` copies the directory | Available | |
| Several sources into one destination | `xs-rs -a a/ b/ dst/` | Available | Same-named directories from several sources are merged, as rsync does |
| Recursion and single directories | `-r`, `-d` | Available | Without `-r` or `-d`, a directory is skipped with rsync's message |
| Sources that are not there | `--ignore-missing-args`, `--delete-missing-args` | Available | Goes on without them; the second also deletes them at the destination, a folder with things in it only with `--force` or `--delete` |
| Parent folders of `-R` | `--no-implied-dirs` | Available | They keep their own attributes at the destination |
| Keep path components | `-R`, with `/./` to mark where they start | Available | |
| Copy a list of paths | `--files-from=FILE`, `-0` | Available | The list may be on the remote host (`--files-from=host:list`) |
| Dry run | `-n`, `--dry-run` | Available | Ends with `would transfer N files (SIZE), delete M`. Pushing one needs a receiver that confirms it honours `-n`; xs-rs refuses to push to one that doesn't (exit 4) |
| List instead of copy | `--list-only`, or one path with no destination | Available | rsync's `ls -l` style, locally or from a server; opens no file |
| Wildcards in remote sources | `host:'dir/*.log'` | Available | Several sources on one host too |
| Remote to remote | `xs -a hostA:src/ hostB:dst/` | Available | The data passes through this computer, unless `--direct` can connect the two hosts |
| A folder into one archive, and back | `xs pack SRC... [HOST:]ARCHIVE`, `xs unpack [HOST:]ARCHIVE FOLDER` | Available | Tar with five compressions, ZIP and 7z, made by `xc` as it is sent, with xs's filters. The other host needs only a shell. `--encrypt-to=KEY` encrypts it here first. A lost connection leaves neither a cut archive nor half a folder |
| Block devices and disk images | `xs --write-devices IMAGE /dev/DISK`, `xs /dev/DISK BACKUP.img.zst` | Partial (F23) | Linux. The written disk is read back unless `--no-verify`. An update from the previous image is planned |
| Object storage (S3-compatible) | `s3://BUCKET/PATH` | Partial (F12) | Push, pull and list, with `-R` and `--files-from` too. From one bucket to another, or between a bucket and an ssh host, the data passes through this computer, and both buckets are reached with the same keys. `--watch` keeps a bucket up to date with a folder: each run lists the whole prefix, one request for 1,000 objects, and writes the index anew, so choose a longer `--watch-delay` for a large one |
| Downloads over HTTP(S) | `xs URL... [DEST]` | Available | Several connections for each file, resumed, checked with `--checksum=sha256:HEX` |
| The same path from many computers | `xs get HOST:PATH... FOLDER` | Available | Eight computers at a time; each has a folder of its own |

## 2. Choosing what to copy

| Feature | Use | Status | Notes |
|---|---|---|---|
| Exclude and include patterns | `--exclude`, `--include` | Available | rsync's matching, anchoring and `**` rules |
| Filter rules | `--filter`/`-f`, merge files | Available | Protect (`P`) and perishable rules included |
| CVS-style excludes | `-C`, `--cvs-exclude` | Available | rsync's built-in list, `~/.cvsignore`, `$CVSIGNORE` and per-directory `.cvsignore` |
| Stay on one filesystem | `-x`, `-xx` | Available | `-xx` needs xs-rs as the sender |
| Rule files | `--exclude-from`, `--include-from` | Available | |
| Prune empty directories | `-m`, `--prune-empty-dirs` | Available | |
| Size limits | `--max-size`, `--min-size` | Available | |
| rsync's `-F` shorthands | `-F`, `-FF` | Available | |
| Choosing files | `--gitignore`, `--no-git-dir`, `--skip`, `--only`, `--newer-than`, `--older-than` | Available | `.gitignore` files as git reads them, folder by folder; named sets of clutter, caches and build output (`--skip=list`); some paths of a source in their places; files by age or date. `--delete` leaves what they leave out (UX-U35 to UX-U38). `--gitignore` and, when sending, the age options need this version at the other end |

## 3. Deciding what changed

| Feature | Use | Status | Notes |
|---|---|---|---|
| Quick check (size and mtime) | default | Available | Unchanged files are never asked for |
| Full-content comparison | `-c`, `--checksum` | Available | Both ends hash, with XXH3-128 or, with `--checksum-choice=blake3`, BLAKE3 |
| Skip newer destination files | `-u`, `--update` | Available | |
| Size only | `--size-only` | Available | |
| Time tolerance | `--modify-window=N` | Available | |
| Only existing or only new files | `--existing`, `--ignore-existing` | Available | |
| Files that never change, named after their BLAKE3 | `--immutable` | Available | Names that are there are skipped. A new file whose name is 64 hex digits, alone or before a dot, must have that BLAKE3. Files are written to the disk (`--fsync`) before they get their names, unless `--no-fsync` is given |
| Ignore times | `-I` | Available | |
| Whole files, no delta | `-W` | Available | |
| Change journals as the source of the walk | `--journal` | Partial (F1) | See section 13 |
| A persistent index of the destination | `--dest-index` | Available | Folders that did not change since the last clean run are not read again. Nothing else may write into the destination |

## 4. Deleting

| Feature | Use | Status | Notes |
|---|---|---|---|
| Delete extraneous files | `--delete` | Available | Skipped after a source I/O error unless `--ignore-errors` |
| Delete timings | `--delete-before`, `--delete-during`, `--delete-delay`, `--delete-after` | Partial | All accepted. xs deletes at the end, once every file is in place, and lists the deletions where rsync does |
| Delete excluded files | `--delete-excluded` | Available | |
| Cap deletions | `--max-delete=N` | Available | Also counts what `--force` or `--delete` removes from a folder that a file replaces, as rsync does |
| Deletion guard by share of the destination | `--max-delete=N%` | Available | Deletes nothing, exit 25, when more than N% of the destination would go; names an empty source as the likely cause. Not with `--journal`, `--watch` or `--files-from` (UX-U6) |
| Mirror a directory | `xs mirror SRC/ DST/` | Available | `-aHAX --delete --max-delete=50%`; refuses, before writing, a non-empty destination with nothing the source has at its top level (exit 25); never falls back to rsync (UX-U5) |
| Replace a non-empty directory | `--force` | Available | Without it, a non-empty directory that a file would replace is kept |
| Remove sources after copying | `--remove-source-files` | Available | Once the destination has the file. Folders stay |

## 5. File metadata

| Feature | Use | Status | Notes |
|---|---|---|---|
| Archive mode | `-a` (`-rlptgoD`) | Available | |
| Permissions, times, group, owner | `-p`, `-t`, `-g`, `-o` | Available | Without `-p`, new files get rsync's default modes, not 0600 |
| Symlinks | `-l`, `-L` | Available | |
| Devices and specials | `-D`, `--devices`, `--specials` | Available | Devices as root. What is left out is reported as rsync's `skipping non-regular file` |
| A device's contents as a file | `--copy-devices`, `--write-devices` | Available | |
| Hard links | `-H` | Available | |
| ACLs | `-A` | Available | POSIX ones, and from one Mac to another a Mac's own. Between a Mac and anything else none are copied, with a warning, and those there stay |
| Extended attributes | `-X`, `-XX` | Available | |
| Change incoming modes | `--chmod=RULES` | Available | Each side applies its own; never sent |
| Executability without `-p` | `-E` | Available | |
| Access times | `-U`, `-UU`, `--open-noatime` | Available | |
| Ownership mapping | `--chown=USER:GROUP`, `--numeric-ids` | Available | |
| Sparse files | `-S` | Available | Holes are skipped on write and punched out of delta and resume prefixes |
| Preallocation | `--preallocate` | Available | xs-rs-only on the wire; a C++ receiver refuses it |
| Flush each file | `--fsync` | Available | xs-rs-only on the wire |
| Omit directory or link times | `-O`, `-J` | Available | |
| User and group maps | `--usermap`, `--groupmap` | Available | |
| Super and fake-super | `--super`, `--fake-super` | Available | rsync's own attribute, so either can restore the other's copy. Not with `-A` |
| Creation times | `-N` | Available | Between two Macs. Not with `--dest-index` |
| Permissions of symlinks | `-p` | Available | Where a system has them: a Mac |
| macOS file flags | `--fileflags` | Available | From Mac to Mac; not part of `-a`. The flags are set when all else is done. New contents do not go into a locked file at the destination: xs says so and ends with code 23. `%i` gets a twelfth column, `f` |

## 6. Safety and integrity

| Feature | Use | Status | Notes |
|---|---|---|---|
| Unknown or unsupported options refused | | Available | Exit 1 before anything is written; nothing is silently ignored |
| Safe publication | default | Available | Replaced and large files are written under a temporary name and renamed into place. A small file the destination lacks is created under its own name; an interrupted run leaves it without its times, so the next run resends it |
| Checked blocks | default | Available | Every DATA block carries an XXH3-64 the receiver verifies |
| Interrupt cleanup | Ctrl-C, SIGTERM, SIGHUP | Available | Exit 20; temporary files are removed |
| Sticks and cards | `--eject` | Available | FAT and exFAT get names, contents and times, with one note on what they cannot keep, and a second copy sends nothing. A copy to a removable disk ends with `Synced. Safe to unplug.` once the disk has everything (UX-U14, UX-U15). Recognised on Linux and macOS |
| Help by example | `xs help examples`, `xs help OPTION` | Available | Everyday commands, and what one option does, rsync's common ones too |
| Comparing | `xs diff A B` | Available | Only in A, only in B, content, time and metadata, in words or with `--json`. Exits with 1 when they differ |
| Why a file is sent | `--explain=PATH` | Available | Size, time, contents or missing, and why another is left alone. Changes nothing |
| Short names | `xs place add NAME PLACE` | Available | `photos:` then works wherever xs takes a path, with the place's own options |
| Moved files | `--detect-renames` | Available | A file over 1 MiB that was only moved in the source is made at the destination from the copy there. Contents are compared, never assumed. On APFS, btrfs and XFS it shares the old copy's storage and takes no new space. Smaller files are sent again |
| Files that are the same | `--dedup` | Available | Of files over 512 KiB with the same contents, one is sent, and the others are made from it at the destination. They are compared to the last byte at the source, never assumed. On APFS, btrfs and XFS they share its storage. Each stays a file of its own; for names of one file see `-H`. The source reads such files once more. A file that was there before is not looked at (`--detect-renames` does that). Not with `--inplace`, `--append`, `--sparse`, `--preallocate`, `--delay-updates`, `--no-clone` or s3:// (FEAT-F22) |
| A snapshot after a copy | `--snapshot-dest` | Available for ZFS, tested with a stand-in for `zfs` only | Taken on the computer that received the copy, and never removed by xs. Datasets below the destination's are not in it |
| After a copy | `--then`, `--then-if-changed`, `--notify` | Available | The command runs on the computer that received the copy. `--notify` uses the desktop's notifications, or a command of yours |
| Staying awake | `--allow-sleep` | Available | From a minute into a copy this computer does not sleep while idle. Uses `caffeinate` or `systemd-inhibit` |
| Far end as root | `--remote-sudo` | Available | Where sudo runs xs without a password; otherwise xs says the sudoers line |
| Errors that name what to do | | Available | A file, folder or link the destination refuses is named and left out, and the rest arrives (exit 23). After the common errors one line starting `xs: hint:` says what may help (UX-U32) |
| rsync's exit codes | | Available | 1 for wrong options, 23 for partial transfers, 24 for vanished files, 20 for signals, 25 where `--max-delete` stops |
| Unreadable and vanished sources reported | | Available | Exit 23 or 24, never a silent 0 |
| Overlapping sources | | Available | |
| A copy into its own source | `src/ src/backup/` | Available | The destination is left out of what is copied, so a second run does not copy it into itself |
| Safe symlink handling | `--safe-links`, `--copy-unsafe-links`, `--munge-links`, `-k`, `-K` | Available | |
| Verify and scrub | `xsum diff A B` | Partial (F5) | The suite's `xsum` compares two trees by content, over ssh too, and checks manifests. xs has no command of its own for it |

## 7. Resume and delta

| Feature | Use | Status | Notes |
|---|---|---|---|
| Resumable transfers | `--partial`, `-P` | Available | Verified-prefix resume: both sides hash the kept prefix and only the rest is sent. After a crash or a kill, the next run goes on with a large file too |
| Large files resume by default | `--no-partial` turns it off | Available | A file of 64 MiB or more whose copy stops leaves its verified start (8 MiB or more) in a hidden `.xs-partial` folder beside it. The next run says `resuming NAME`, sends the rest and removes the folder. Not when run as `rsync`, with an xs without this on the other end, over an older version of the file (delta sends only what differs), or after a full disk |
| Delta transfer | default above 1 MiB | Available | The receiver sends block signatures; the sender sends what doesn't match |
| Write in place | `--inplace` | Available | |
| Append | `--append`, `--append-verify` | Available | |
| Partial directory, temp directory | `--partial-dir`, `-T` | Available | |
| Delayed updates | `--delay-updates` | Available | |
| Delta tuning | `-B`, `--checksum-choice` | Available | Blocks of 1K to 256K; `blake3` stands up to files made to collide, and is slower. The other names mean XXH3 |
| Fuzzy basis | `-y` | Available | Same size and time, else the most alike name in the folder |
| Delta chosen per file by cost | | Planned (W4) | Weighs link time saved against the receiver's basis read |
| Going on after a crash or a lost connection | `--reconnect`; large files by default | Available | See section 16. xs has no command to pause a run |

## 8. Speed and scale

| Feature | Use | Status | Notes |
|---|---|---|---|
| Parallel walk | default | Available | One task per directory on the sending workers |
| Parallel sender and receiver | `-j N` | Available | 8 sending and 4 receiving workers by default |
| Large files across workers | `-jN` (explicit) | Available | A lone file of 32 MiB or more is read in 4 MiB ranges |
| Small files packed together | default | Available | Many files' records share one DATA block; listing, reading, sending and writing overlap |
| Adaptive compression | `-z`, `--compress-level`, `--compress-choice` | Available | zstd; the level follows the link rate and this machine's speed |
| Automatic compression on pushes | default; `--no-auto-compress` | Available | Compresses while the link is slower than compression, even without `-z` |
| Skip incompressible data | `--skip-compress=LIST` | Available | rsync's suffix list and more photo, book, comic and game formats, plus a sample probe for unknown types |
| Bulk directory reads | default | Available | `statx` per entry on Linux, `getattrlistbulk` on macOS |
| Paths relative to open directories | default | Available | `openat`, `renameat`, `futimens`; a directory is opened once, from its parent |
| Directories created with their own listing | default | Available | About 25% faster on slow cards; fewer write IOs |
| Bounded memory | default | Available | Neither end holds the whole tree. A 400k-file copy peaks at about 40 MiB on the Pi stand-in; csearchv3 (1.8M entries) at about 330 MiB on the Mac |
| Bandwidth limit | `--bwlimit=RATE` | Available | `--bwlimit=08-18:5M,0` follows the time of day: 5 MiB/s from 08:00 to 18:00 and no limit otherwise. It changes during a copy, at the client's time. On a pull from an xs without this, the rate of the start holds |
| Low priority | `--nice` | Available | At both ends: nice 10, and for the disks the lowest best-effort level on Linux or the utility policy on macOS. An xs without this at the other end stays at its own priority and xs says so |
| Directory state freed as subtrees finish | default | Available | To be measured on the largest trees (OPT-M2) |
| One limit for buffers | `--memory=SIZE` | Partial (M6) | At both ends; by default a quarter of the free memory, 128 MiB at most. Sizing them by the link's rate is left |
| Local copies share storage | default; `--no-clone` | Available | Files over 512 KiB, on APFS, btrfs, XFS and ZFS 2.2 or later. Elsewhere on Linux the kernel copies (`copy_file_range`). Tried on APFS only |
| A higher compression ladder for slow links | | Planned (W1) | |
| Dictionaries for small files | | Planned (W2) | |
| Deduplicate within a transfer | `--dedup=link\|clone\|copy` | Planned (F22) | |

More performance work is in [backlog.md](../backlog.md), under `OPT-`.

## 9. Remote hosts and transports

| Feature | Use | Status | Notes |
|---|---|---|---|
| ssh as the transport | `-e CMD`, `$XSYNC_RSH`, `$RSYNC_RSH` | Available | |
| Finding the remote program | default; `--rsync-path=PROG`, `$XSYNC_REMOTE_PATH` | Available | `xs-rs`, then `xs`, each on the `PATH` or in `~/.local/bin` |
| Install on a host | `xs --install HOST`, `xs --upgrade`, `--force` | Available | Linux x86-64, Linux ARM64 and macOS; checked against the release's signed `SHA256SUMS` |
| Fall back to rsync | default; `--no-fallback`, `XSYNC_FALLBACK=0` | Available | When the remote has no xs |
| Works with the C++ `xs` | | Available | Either can be client or server; feature bits decide what is used |
| Server mode | `--server` | Available | Started by the client through ssh |
| Idle timeout | `--timeout=SECONDS` | Available | |
| Stop at a time | `--stop-after=MINUTES`, `--stop-at=TIME` | Available | Stops as Ctrl-C does, with exit code 30 |
| ssh options | `-4`, `-6`, `--port`, `--contimeout` | Available | Given to ssh |
| Options for the other end | `-M` | Available | `--fake-super` and `--super` only |
| Filename conversion | `--iconv=LOCAL,REMOTE`, `$RSYNC_ICONV` | Available | Names and link targets travel in UTF-8. One that a side has no way to write is an error and is left out, and `--delete` leaves its folder alone. Both ends need this version; not for `s3://` or between two remote hosts. Filter rules are not converted, as in rsync |
| Serve a tree to file managers | `--browse` | Available | xxplorer uses it. Read-only |
| Explain xs to a language model | `--help-llm` | Available | Prints [a page](../../docs/llm/xs.md) |
| Over iroh, without ssh | `iroh:ID/PATH` | Available | Dials by key, through NAT, with `xs-helper` at both ends ([transports.md](transports.md)) |
| Data beside the ssh connection | `--direct`, `--no-direct` | Available | ssh signs in, and file data goes over encrypted TCP connections of its own |
| A server with keys and exports | `xsh:` addresses | Partial (F10) | xsh serves paired computers. Named exports and a log are left |
| Post-quantum key exchange | `--require-pq` | Available | Refuses a connection without one ([crypto.md](crypto.md)) |
| Windows as a sender and receiver | | Planned (F13) | |

## 10. Output, progress and logs

| Feature | Use | Status | Notes |
|---|---|---|---|
| Progress bars | on when stderr is a terminal; `--progress`, `--no-progress` | Available | Per file and for the whole transfer, in Evangelion NERV colours; `NO_COLOR` turns colour off |
| Whole-transfer progress | `--info=progress2` | Available | |
| What is said | `--info=NAME[N],...`, `--stderr=all` | Available | Takes every name rsync has; `NAME`, `DEL`, `FLIST`, `STATS` and `PROGRESS` have an effect. `--info=help` lists them |
| Machine-readable progress | `--progress=json` | Available | The suite's events (`docs/events.md`). Each failed file is an `error` event with its path, side and errno, from either end; `done` always comes last with the real exit code, after a signal or a lost connection too (XDO-02) |
| Digest of each written file | `-i --progress=json` | Available | `item` events carry `xxh3_128`, as `xxh128sum` prints it, computed from the file as written; on a push by the remote receiver (XDO-05.1) |
| Pin the remote build | `--require-same-version`, `--require-version=COMMIT` | Available | Exit 15, before anything is written, for a remote of another build; `start` names both builds (XDO-05.2, 05.3) |
| Itemized changes | `-i`, `--out-format=FORMAT` | Available | rsync's `%i` and its escapes |
| Verbose and quiet | `-v`, `-vv`, `-q` | Available | rsync's lines in rsync's order. `-vv` adds the files left as they are, and on a local copy or a push the names filters leave out, with the rule |
| Statistics | `--stats`, `-h`, `-hh` | Available | |
| Log file | `--log-file=FILE`, `--log-file-format=FMT` | Available | rsync's format and stamps, whatever `-q` says |
| Eight-bit names | `-8` | Available | |
| Full-screen view with live controls | `--tui` | Available | What each worker is at, the files on their way, the speed of each second, and keys to hold the copy, change its rate and the number of this end's workers. The other end needs no support. What would have been printed is printed when the view closes. See [commands.md](commands.md#watch-a-long-copy) |
| Counts over HTTP | `--metrics=[ADDRESS:]PORT` | Available | `http://ADDRESS:PORT/metrics`, in Prometheus's text format, while the copy runs; to this computer only unless an address is given. Counts only, no names |
| Run history and status | | Planned (F17) | |

## 11. Configuration

| Feature | Use | Status | Notes |
|---|---|---|---|
| Environment for the remote side | `$XSYNC_RSH`, `$XSYNC_REMOTE_PATH`, `$XSYNC_FALLBACK` | Available | |
| Personal defaults | `~/.config/xsync/config`, `$XSYNC_CONFIG`, `$XSYNC_OPTS`, `--no-defaults` | Available | One option to a line, quoted as in a shell, `#` for comments. Flags win over the environment, and that over the file; filters add up, and `--filter='!'` drops the earlier ones. For copies and `xs mirror`, not `xs backup`, downloads or a program named `rsync` |
| Named jobs | | Planned (F17) | |

## 12. Platforms and packaging

| Feature | Use | Status | Notes |
|---|---|---|---|
| Linux x86-64 and ARM64 | static musl binaries | Available | Raspberry Pi included |
| macOS | universal binary, macOS 11+ | Available | The tests run on macOS in CI. File flags are left (P2-6) |
| Releases | GitHub releases with `SHA256SUMS` | Available | |
| Build from source | `cargo build --release -p xs` | Available | zstd and xxHash through FFI |
| Version names its commit | `xs --version` | Available | |
| Windows | | Planned (F13) | |

## 13. Knowing what changed without walking

For repeated runs over large trees that mostly do not change. Without these options every run walks the
source and reads the destination's folders in full.

| Feature | Use | Status | Notes |
|---|---|---|---|
| Change journals as the source of the walk | `--journal` | Partial (F1) | Sources on ZFS, for a local copy or a push. btrfs, APFS and NTFS are left |
| A persistent index of the destination | `--dest-index` | Available | Folders that did not change since the last clean run are not read again. Nothing else may write into the destination |
| Watch mode: continuous one-way sync | `--watch` | Partial (F3) | Linux (inotify) and macOS (FSEvents); a full run every 60 s where neither works. Each run connects anew |

## 14. Backup, history and verification

| Feature | Use | Status | Notes |
|---|---|---|---|
| Dated backups | `xs backup SRC... DST` | Available | `DST/2026-12-22T19-05-33/` holds everything; unchanged files are hard links to the backup before. A dated folder appears only once the copy is complete and on disk (UX-U10) |
| Remove old backups | `xs backup prune --keep=daily=7,weekly=4 [--yes] DST` | Available | Shows what would go; deletes with `--yes` (UX-U11) |
| Find and restore a version | `xs backup list`, `versions`, `restore` | Available | `restore` copies into a folder and replaces nothing (UX-U12) |
| Hard-link snapshots | `--link-dest`, `--compare-dest`, `--copy-dest` | Available | What `xs backup` is made of. A changed file is made from the earlier copy, so only what changed is sent |
| Keep what a copy replaces or deletes | `--trash`, `xs trash list`, `restore`, `empty` | Available | In `DST/.xs-trash/DATE/`; an older xs or rsync with `--delete` at the other end would delete that folder (UX-U7) |
| Undo the last copy | `xs undo DST` | Available | After a copy with `--trash`; leaves files that changed since, unless `--force` (UX-U17) |
| Move with a check | `xs mv SRC... DST` | Available | Renames on one disk. Otherwise compares by content and writes to disk before the source goes (UX-U8) |
| Import a camera or phone | `xs import SRC... DST` | Available | Into `DST/2026/12/08/` by the EXIF day, or the file's own for videos and for raws without readable EXIF, such as CR3. Skips what is anywhere in DST, numbers a name that is taken, and `--then-delete` removes only what was read back. Folders on this computer only (UX-U16) |
| Backups of replaced files | `-b`, `--backup-dir`, `--suffix` | Available | |
| Filesystem snapshots around a run | `--snapshot-dest` | Partial (F4) | ZFS, after a copy. Before a copy, and btrfs, are left |
| A deduplicating backup store | | Planned (F6) | |
| Encryption at rest | | Planned (F7) | |

## 15. Access without copying

| Feature | Use | Status | Notes |
|---|---|---|---|
| A Linux tree as a read-only Windows drive | | Planned (F14) | A first version is on the branch `mount/serve-fs` |
| Mounts on Linux and macOS | `xsfs` (Linux) | Partial (F14) | |
| Writable mounts | | Planned (F14) | |
| Two-way sync | | Planned (F15) | |
| Media source for the media centres | `xs-helper serve`, `pair`, `find` | Partial (F16) | Read-only, over iroh, to paired devices ([media-source.md](media-source.md)). Not tried from a phone or tablet |

## 16. Running jobs day to day

| Feature | Use | Status | Notes |
|---|---|---|---|
| Named jobs, schedules, history | | Planned (F17) | |
| Know whether a copy fits | default, `--confirm` | Available | Warns as soon as the files to copy need more room than the destination has, and `-n` prints both figures. `--confirm` works them out first and asks; what does not fit is not started. Not with `-S`, or for a local copy that can share the source's blocks |
| Look at a copy before it is made | `--plan=FILE`, `--apply=FILE` | Available | Saves what would change; applying does nothing if either side changed since |
| Go on after a lost connection | `--reconnect[=N]` | Available | Connects again and resumes the cut off file, also when the receiving machine crashed |
| Live dashboard and runtime controls | | Planned (F20) | |
| Background mode | low CPU and IO priority | Planned (D2) | |

## 17. Not supported

These are refused with an error before anything is written. Most are rare, belong to rsync's daemon,
or are planned above.

| Option | Why |
|---|---|
| `rsync://`, `host::module`, `--daemon` | rsync's daemon protocol. Such an address goes to rsync itself, where it is installed |
| `--write-batch`, `--read-batch`, `--only-write-batch` | Batch files |
| `--copy-as` | Rarely used |

Accepted and without effect, because xs always behaves this way or does without: `--protect-args`,
`--blocking-io`, `--no-motd`, `--inc-recursive`, `--trust-sender`, `--qsort`, `--checksum-seed`,
`--max-alloc` and `--outbuf` (their values are still checked), `--early-input`, and `--address`,
`--sockopts` and `--password-file`, which only rsync's daemon uses. `--old-args` is refused with a remote
path: xs gives the other side its paths as they are. `--debug` takes every name rsync has, and only
`FILTER` and `DELTASUM` say anything.

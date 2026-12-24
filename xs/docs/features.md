# xsync features

What xs-rs does today, grouped by what a user wants from it, with the features that are being built
or planned shown in the same places. Written 2026-12-08 against the source tree: `main` plus the
unreleased work on `rs/p2`. The 0.1.0 release predates much of it.

xs-rs (in `rs/`) is the maintained implementation. The C++ `xs` in `src/` is deprecated and kept as
the wire-protocol reference and interop peer; its own features are in [reference.md](../../legacy/xs-cpp/docs/reference.md).

## How this document is kept

- **Status** is one of:
  - **Available**: in the current source tree, tested.
  - **Partial**: works, with the gaps named.
  - **Branch**: built on a branch, not merged yet (the branch is named).
  - **Planned**: in a backlog; the ID links to it. All are in
    [backlog.md](../backlog.md), where F numbers are written `FEAT-F8`, letters with numbers
    like M6 or B1 are written `OPT-M6`, and P numbers are unchanged.
  - **Refused**: not supported; xs-rs exits with an error before writing anything.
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
| Keep path components | `-R`, with `/./` to mark where they start | Available | |
| Copy a list of paths | `--files-from=FILE`, `-0` | Partial | A list file on a remote host (`host:list`) is not read yet (P1-9) |
| Dry run | `-n`, `--dry-run` | Available | Ends with `would transfer N files (SIZE), delete M`. Pushing one needs a receiver that confirms it honours `-n`; xs-rs refuses to push to one that doesn't (exit 4) |
| List instead of copy | `--list-only`, or one path with no destination | Available | rsync's `ls -l` style, locally or from a server; opens no file |
| Wildcards in remote sources | `host:'dir/*.log'` | Planned (P1-8) | |
| Remote to remote | `hostA:src/ hostB:dst/` | Planned (F11) | |
| Archives as source or destination | `src/ host:backup.tar.zst` | Planned (F21) | The C++ engine packed archives |
| Block devices and disk images | | Planned (F23) | Sparse-aware, with delta against the previous image |
| Object storage (S3-compatible) | | Planned (F12) | |

## 2. Choosing what to copy

| Feature | Use | Status | Notes |
|---|---|---|---|
| Exclude and include patterns | `--exclude`, `--include` | Available | rsync's matching, anchoring and `**` rules |
| Filter rules | `--filter`/`-f`, merge files | Available | Protect (`P`) and perishable rules included |
| CVS-style excludes | `-C`, `--cvs-exclude` | Available | rsync's built-in list, `~/.cvsignore`, `$CVSIGNORE` and per-directory `.cvsignore` |
| Stay on one filesystem | `-x`, `-xx` | Available | `-xx` needs xs-rs as the sender |
| Rule files | `--exclude-from`, `--include-from` | Planned (P1-9) | |
| Prune empty directories | `-m` | Planned (P1-9) | |
| Size limits | `--max-size`, `--min-size` | Planned (P1-9) | |
| rsync's `-F` shorthands | `-F`, `-FF` | Planned (P1-9) | |

## 3. Deciding what changed

| Feature | Use | Status | Notes |
|---|---|---|---|
| Quick check (size and mtime) | default | Available | Unchanged files are never asked for |
| Full-content comparison | `-c`, `--checksum` | Available | Both ends hash |
| Skip newer destination files | `-u`, `--update` | Available | |
| Size only | `--size-only` | Available | |
| Time tolerance | `--modify-window=N` | Available | |
| Only existing or only new files | `--existing`, `--ignore-existing` | Available | |
| Ignore times | `-I` | Available | |
| Whole files, no delta | `-W` | Available | |
| Change journals as the source of the walk | | Planned (F1) | ZFS, btrfs, FSEvents, NTFS USN |
| A persistent index of the destination | | Planned (F2) | |

## 4. Deleting

| Feature | Use | Status | Notes |
|---|---|---|---|
| Delete extraneous files | `--delete` | Available | Skipped after a source I/O error unless `--ignore-errors` |
| Delete timings | `--delete-before`, `-during`, `-delay`, `-after` | Partial | All accepted, all delete at the end once every file is in place, as the C++ engine does |
| Delete excluded files | `--delete-excluded` | Available | |
| Cap deletions | `--max-delete=N` | Available | |
| Deletion guard by share of the destination | `--max-delete=N%` | Available | Deletes nothing, exit 25, when more than N% of the destination would go; names an empty source as the likely cause. Not with `--journal`, `--watch` or `--files-from` (UX-U6) |
| Mirror a directory | `xs mirror SRC/ DST/` | Available | `-aHAX --delete --max-delete=50%`; refuses, before writing, a non-empty destination with nothing the source has at its top level (exit 25); never falls back to rsync (UX-U5) |
| Replace a non-empty directory | `--force` | Available | Without it, a non-empty directory that a file would replace is kept |
| Remove sources after copying | `--remove-source-files` | Planned (P1-13) | Refused today |

## 5. File metadata

| Feature | Use | Status | Notes |
|---|---|---|---|
| Archive mode | `-a` (`-rlptgoD`) | Available | |
| Permissions, times, group, owner | `-p`, `-t`, `-g`, `-o` | Available | Without `-p`, new files get rsync's default modes, not 0600 |
| Symlinks | `-l`, `-L` | Available | |
| Devices and specials | `-D`, `--devices`, `--specials` | Available | Devices as root. What is left out is reported as rsync's `skipping non-regular file` |
| A device's contents as a file | `--copy-devices`, `--write-devices` | Available | |
| Hard links | `-H` | Partial | A second identical run itemizes the directory's time again (P1-10) |
| POSIX ACLs | `-A` | Available | Darwin ACLs are planned (P2-6) |
| Extended attributes | `-X`, `-XX` | Available | |
| Change incoming modes | `--chmod=RULES` | Available | Each side applies its own; never sent |
| Executability without `-p` | `-E` | Available | |
| Access times | `-U`, `-UU`, `--open-noatime` | Available | |
| Ownership mapping | `--chown=USER:GROUP`, `--numeric-ids` | Available | |
| Sparse files | `-S` | Available | Holes are skipped on write and punched out of delta and resume prefixes |
| Preallocation | `--preallocate` | Available | xs-rs-only on the wire; a C++ receiver refuses it |
| Flush each file | `--fsync` | Available | xs-rs-only on the wire |
| Omit directory or link times | `-O`, `-J` | Planned (P1-10) | |
| User and group maps | `--usermap`, `--groupmap` | Yes | |
| Super and fake-super | `--super`, `--fake-super` | Yes | rsync's own attribute, so either can restore the other's copy. Not with `-A` |
| Creation times | `-N` | Planned (P2-6) | macOS |
| macOS file flags | `--fileflags` | Planned (P2-6) | |

## 6. Safety and integrity

| Feature | Use | Status | Notes |
|---|---|---|---|
| Unknown or unsupported options refused | | Available | Exit 1 before anything is written; nothing is silently ignored |
| Safe publication | default | Available | Replaced and large files are written under a temporary name and renamed into place. A small file the destination lacks is created under its own name; an interrupted run leaves it without its times, so the next run resends it |
| Checked blocks | default | Available | Every DATA block carries an XXH3-64 the receiver verifies |
| Interrupt cleanup | Ctrl-C, SIGTERM, SIGHUP | Available | Exit 20; temporary files are removed |
| Choosing files | `--gitignore`, `--no-git-dir`, `--skip`, `--only`, `--newer-than`, `--older-than` | Available | `.gitignore` files as git reads them, folder by folder; named sets of clutter, caches and build output (`--skip=list`); some paths of a source in their places; files by age or date. `--delete` leaves what they leave out (UX-U35 to UX-U38). `--gitignore` and, when sending, the age options need this version at the other end |
| Sticks and cards | `--eject` | Available | FAT and exFAT get names, contents and times, with one note on what they cannot keep, and a second copy sends nothing. A copy to a removable disk ends with `Synced. Safe to unplug.` once the disk has everything (UX-U14, UX-U15). Recognised on Linux and macOS |
| Help by example | `xs help examples`, `xs help OPTION` | Available | Everyday commands, and what one option does, rsync's common ones too |
| Comparing | `xs diff A B` | Available | Only in A, only in B, content, time and metadata, in words or with `--json`. Exits with 1 when they differ |
| Why a file is sent | `--explain=PATH` | Available | Size, time, contents or missing, and why another is left alone. Changes nothing |
| Short names | `xs place add NAME PLACE` | Available | `photos:` then works wherever xs takes a path, with the place's own options |
| Moved files | `--detect-renames` | Available | A file over 1 MiB that was only moved in the source is made at the destination from the copy there. Contents are compared, never assumed. On APFS, btrfs and XFS it shares the old copy's storage and takes no new space. Smaller files are sent again |
| A snapshot after a copy | `--snapshot-dest` | Available for ZFS, tested with a stand-in for `zfs` only | Taken on the computer that received the copy, and never removed by xs. Datasets below the destination's are not in it |
| After a copy | `--then`, `--then-if-changed`, `--notify` | Available | The command runs on the computer that received the copy. `--notify` uses the desktop's notifications, or a command of yours |
| Staying awake | `--allow-sleep` | Available | From a minute into a copy this computer does not sleep while idle. Uses `caffeinate` or `systemd-inhibit` |
| Far end as root | `--remote-sudo` | Available | Where sudo runs xs without a password; otherwise xs says the sudoers line |
| Errors that name what to do | | Available | A file, folder or link the destination refuses is named and left out, and the rest arrives (exit 23). After the common errors one line starting `xs: hint:` says what may help (UX-U32) |
| rsync's exit codes | | Partial | 23 for partial transfers, 24 for vanished files, 20 for signals; some argument errors still differ (P1-7) |
| Unreadable and vanished sources reported | | Available | Exit 23 or 24, never a silent 0 |
| Overlapping sources | | Available | |
| A copy into its own source | `src/ src/backup/` | Planned (P1-11) | Today the second run copies `backup/` into itself |
| Safe symlink handling | `--safe-links`, `--copy-unsafe-links`, `--munge-links`, `-k`, `-K` | Planned (P1-12) | |
| Verify and scrub | `xs-rs verify` | Planned (F5) | Hash both ends with no data on the wire; optional manifest |
| Plan, review, apply | `--plan`, `--apply` | Planned (F18) | |

## 7. Resume and delta

| Feature | Use | Status | Notes |
|---|---|---|---|
| Resumable transfers | `--partial`, `-P` | Available | Verified-prefix resume: both sides hash the kept prefix with XXH3-128 and only the rest is sent. After a crash or a kill, the next run goes on with a large file too |
| Large files resume by default | `--no-partial` turns it off | Available | A file of 64 MiB or more whose copy stops leaves its verified start (8 MiB or more) in a hidden `.xs-partial` folder beside it. The next run says `resuming NAME`, sends the rest and removes the folder. Not when run as `rsync`, with an xs without this on the other end, over an older version of the file (delta sends only what differs), or after a full disk |
| Delta transfer | default above 1 MiB | Available | The receiver sends block signatures; the sender sends what doesn't match |
| Write in place | `--inplace` | Planned (P1-11) | Refused today |
| Append | `--append`, `--append-verify` | Planned (P1-11) | |
| Partial directory, temp directory | `--partial-dir`, `-T` | Available | |
| Delayed updates | `--delay-updates` | Planned (P1-11) | |
| Delta tuning | `-B`, `--checksum-choice` | Yes | Blocks of 1K to 256K; `xxh128` and `xxh3` only |
| Fuzzy basis | `-y` | Yes | Same size and time, else the most alike name in the folder |
| Delta chosen per file by cost | | Planned (W4) | Weighs link time saved against the receiver's basis read |
| Pause and restart after a crash | | Planned (F19) | Skips finished directories after a restart |

## 8. Speed and scale

| Feature | Use | Status | Notes |
|---|---|---|---|
| Parallel walk | default | Available | One task per directory on the sending workers |
| Parallel sender and receiver | `-j N` | Available | 8 sending and 4 receiving workers by default |
| Large files across workers | `-jN` (explicit) | Available | A lone file of 32 MiB or more is read in 4 MiB ranges |
| Small files packed together | default | Available | Many files' records share one DATA block; listing, reading, sending and writing overlap |
| Adaptive compression | `-z`, `--compress-level`, `--compress-choice` | Available | zstd; the level follows the link rate and this machine's speed |
| Automatic compression on pushes | default; `--no-auto-compress` | Available | Compresses while the link is slower than compression, even without `-z` |
| Skip incompressible data | `--skip-compress=LIST` | Available | rsync's suffix list, plus a sample probe for unknown types |
| Bulk directory reads | default | Available | `statx` per entry on Linux, `getattrlistbulk` on macOS |
| Paths relative to open directories | default | Available | `openat`, `renameat`, `futimens`; a directory is opened once, from its parent |
| Directories created with their own listing | default | Available | About 25% faster on slow cards; fewer write IOs |
| Bounded memory | default | Available | Neither end holds the whole tree. A 400k-file copy peaks at about 40 MiB on the Pi stand-in; csearchv3 (1.8M entries) at about 330 MiB on the Mac |
| Bandwidth limit | `--bwlimit=RATE` | Available | |
| Directory state freed as subtrees finish | | Planned (R3) | The remaining per-directory memory |
| Buffers sized by link rate | | Planned (M6) | |
| Local copies with clones | | Planned (B1) | `copy_file_range`, `FICLONE`, `clonefile`. Today's local fresh copy is slower than C++ xs's |
| A higher compression ladder for slow links | | Planned (W1) | |
| Dictionaries for small files | | Planned (W2) | |
| Deduplicate within a transfer | `--dedup=link\|clone\|copy` | Planned (F22) | |

More performance work is in [backlog.md](../backlog.md), under `OPT-`.

## 9. Remote hosts and transports

| Feature | Use | Status | Notes |
|---|---|---|---|
| ssh as the transport | `-e CMD`, `$XSYNC_RSH`, `$RSYNC_RSH` | Available | |
| Finding the remote program | default; `--rsync-path=PROG`, `$XSYNC_REMOTE_PATH` | Available | `xs-rs` on `PATH`, `~/.local/bin/xs-rs`, then the C++ `xs` |
| Install on a host | `xs-rs --install HOST`, `--force` | Available | Linux x86-64, Linux ARM64 and macOS; checked against the release's `SHA256SUMS` |
| Fall back to rsync | default; `--no-fallback`, `XSYNC_FALLBACK=0` | Available | When the remote has no xs-rs |
| Works with the C++ `xs` | | Available | Either can be client or server; feature bits decide what is used |
| Server mode | `--server` | Available | Started by the client through ssh |
| Idle timeout | `--timeout=SECONDS` | Available | |
| ssh options | `-4`, `-6`, `--port`, `--contimeout` | Yes | Given to ssh |
| Options for the other end | `-M` | Yes | `--fake-super` and `--super` only |
| Filename conversion | `--iconv` | Planned (P2-9) | |
| Serve a tree to many small requests | `xs-rs --serve-fs` | Branch (`mount/serve-fs`) | The request/response mode behind the mount (section 15) |
| iroh/QUIC transport | `iroh:KEY` | Planned (F8) | Dial by key, through NAT; designed in `mc.md` on `iroh` |
| Direct TCP with TLS, several streams | | Planned (F9) | ssh authenticates; data skips sshd |
| A long-running server with keys and exports | `xs-rs serve` | Planned (F10) | |
| Windows as a sender and receiver | | Planned (F13) | |

## 10. Output, progress and logs

| Feature | Use | Status | Notes |
|---|---|---|---|
| Progress bars | on when stderr is a terminal; `--progress`, `--no-progress` | Available | Per file and for the whole transfer, in Evangelion NERV colours; `NO_COLOR` turns colour off |
| Whole-transfer progress | `--info=progress2` | Available | |
| Machine-readable progress | `--progress=json` | Available | The suite's events (`docs/events.md`). Each failed file is an `error` event with its path, side and errno, from either end; `done` always comes last with the real exit code, after a signal or a lost connection too (XDO-02) |
| Digest of each written file | `-i --progress=json` | Available | `item` events carry `xxh3_128`, as `xxh128sum` prints it, computed from the file as written; on a push by the remote receiver (XDO-05.1) |
| Pin the remote build | `--require-same-version`, `--require-version=COMMIT` | Available | Exit 15, before anything is written, for a remote of another build; `start` names both builds (XDO-05.2, 05.3) |
| Itemized changes | `-i`, `--out-format=FORMAT` | Available | rsync's `%i` and its escapes |
| Verbose and quiet | `-v`, `-q` | Available | `-v` ends with rsync's `sent … received …` line |
| Statistics | `--stats`, `-h`, `-hh` | Available | |
| Log file | `--log-file=FILE`, `--log-file-format=FMT` | Available | rsync's format and stamps, whatever `-q` says |
| Eight-bit names | `-8` | Available | |
| A live dashboard with runtime controls | | Planned (F20) | Rate limit, worker count, pause |
| Run history and status | `xs-rs history`, `xs-rs status` | Planned (F17) | |

## 11. Configuration

| Feature | Use | Status | Notes |
|---|---|---|---|
| Environment for the remote side | `$XSYNC_RSH`, `$XSYNC_REMOTE_PATH`, `$XSYNC_FALLBACK` | Available | |
| Personal defaults | `~/.config/xsync/config`, `$XSYNC_CONFIG`, `$XSYNC_OPTS`, `--no-defaults` | Available | One option to a line, quoted as in a shell, `#` for comments. Flags win over the environment, and that over the file; filters add up, and `--filter='!'` drops the earlier ones. For copies and `xs mirror`, not `xs backup`, downloads or a program named `rsync` |
| Named jobs | `xs-rs run NAME` from `jobs.toml` | Planned (F17) | |

## 12. Platforms and packaging

| Feature | Use | Status | Notes |
|---|---|---|---|
| Linux x86-64 and ARM64 | static musl binaries | Available | Raspberry Pi included |
| macOS | universal binary, macOS 11+ | Available | The full suite on macOS is planned (P2-6) |
| Releases | GitHub releases with `SHA256SUMS` | Available | |
| Build from source | `cargo install --path rs/xs-rs` | Available | No crates.io dependencies; zstd and xxHash through FFI |
| Version names its commit | `xs-rs --version` | Available | |
| Windows | | Planned (F13) | The mount's Windows client is on `mount/serve-fs` |

## 13. Knowing what changed without walking

For repeated runs over large trees that mostly do not change. Today every run walks the source and
stats the destination in full.

| Feature | Use | Status | Notes |
|---|---|---|---|
| Change journals as the source of the walk | | Planned (F1) | |
| A persistent index of the destination | | Planned (F2) | |
| Watch mode: continuous one-way sync | `--watch` | Partial (F3) | Linux (inotify) and macOS (FSEvents); elsewhere a full run every 60 s. Each run connects anew |

## 14. Backup, history and verification

| Feature | Use | Status | Notes |
|---|---|---|---|
| Dated backups | `xs backup SRC... DST` | Available | `DST/2026-12-22T19-05-33/` holds everything; unchanged files are hard links to the backup before. A dated folder appears only once the copy is complete and on disk (UX-U10) |
| Remove old backups | `xs backup prune --keep=daily=7,weekly=4 [--yes] DST` | Available | Shows what would go; deletes with `--yes` (UX-U11) |
| Find and restore a version | `xs backup list`, `versions`, `restore` | Available | `restore` copies into a folder and replaces nothing (UX-U12) |
| Hard-link snapshots | `--link-dest`, `--compare-dest`, `--copy-dest` | Available | What `xs backup` is made of |
| Keep what a copy replaces or deletes | `--trash`, `xs trash list`, `restore`, `empty` | Available | In `DST/.xs-trash/DATE/`; an older xs or rsync with `--delete` at the other end would delete that folder (UX-U7) |
| Undo the last copy | `xs undo DST` | Available | After a copy with `--trash`; leaves files that changed since, unless `--force` (UX-U17) |
| Move with a check | `xs mv SRC... DST` | Available | Renames on one disk. Otherwise compares by content and writes to disk before the source goes (UX-U8) |
| Backups of replaced files | `-b`, `--backup-dir`, `--suffix` | Available | |
| Filesystem snapshots before or after a run | `--snapshot-source`, `--snapshot-dest` | Planned (F4) | ZFS and btrfs |
| Verify and scrub | `xs-rs verify` | Planned (F5) | |
| A deduplicating backup store | `xs-rs backup`, `xs-rs restore` | Planned (F6) | |
| Encryption at rest | | Planned (F7) | |

## 15. Access without copying

| Feature | Use | Status | Notes |
|---|---|---|---|
| A Linux tree as a read-only Windows drive | `xs-mount R: host:/path`, tray app | Branch (`mount/serve-fs`) | WinFsp, a block cache, pinned folders for offline use, reconnects. See `docs/mount.md` on that branch |
| Mounts on Linux and macOS | | Planned (F14) | FUSE and macFUSE |
| Writable mounts | | Planned (F14) | |
| Two-way sync | | Planned (F15) | |
| Media source for the media centres | | Planned (F16) | `mc.md` on `iroh` |

## 16. Running jobs day to day

| Feature | Use | Status | Notes |
|---|---|---|---|
| Named jobs, schedules, history | `xs-rs run`, `xs-rs schedule`, `xs-rs history` | Planned (F17) | Writes systemd timers or launchd plists |
| Plan, review, apply | `--plan FILE`, `--apply FILE` | Planned (F18) | |
| Know whether a copy fits | default, `--confirm` | Available | Warns as soon as the files to copy need more room than the destination has, and `-n` prints both figures. `--confirm` works them out first and asks; what does not fit is not started. Not with `-S`, or for a local copy that can share the source's blocks |
| Look at a copy before it is made | `--plan=FILE`, `--apply=FILE` | Available | Saves what would change; applying does nothing if either side changed since |
| Go on after a lost connection | `--reconnect[=N]` | Available | Connects again and resumes the cut off file, also when the receiving machine crashed; pausing a run is still planned (F19) |
| Live dashboard and runtime controls | | Planned (F20) | |
| Background mode | low CPU and IO priority | Planned (D2) | |

## 17. Not supported

These are refused with an error before anything is written. Most are rare, belong to rsync's daemon,
or are planned above.

| Option | Why |
|---|---|
| `rsync://`, `host::module`, `--daemon`, `--port`, `--password-file` | rsync's daemon protocol. xs-rs's own server (F10) is the planned answer |
| `--write-batch`, `--read-batch`, `--only-write-batch` | Batch files |
| `--stop-after`, `--stop-at`, `--max-alloc`, `--outbuf`, `--early-input`, `--copy-as`, `--trust-sender` | Rarely used |
| `--delete-missing-args`, `--ignore-missing-args` | Not implemented |
| `--debug`, `--msgs2stderr`, `--old-args`, `--no-protect-args` | rsync internals |
| `--checksum-seed`, `--address`, `--sockopts` | Not implemented |

Accepted and ignored, because xs-rs always behaves this way: `--protect-args`, `--blocking-io`,
`--no-motd`, `--atomic` and `--no-atomic`, `--clone`.

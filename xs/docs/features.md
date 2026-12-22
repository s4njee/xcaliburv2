# xsync features

What xs-rs does today, grouped by what a user wants from it, with the features that are being built
or planned shown in the same places. Brought up to date 2026-12-21 against the `xs-small-files`
branch, each row checked by running its options through xs-rs and rsync 3.5.2. The 0.1.0 release
predates much of it.

xs-rs (in `rs/`) is the maintained implementation. The C++ `xs` in `src/` is deprecated and kept as
the wire-protocol reference and interop peer; its own features are in [reference.md](reference.md).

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
17. [Where xs-rs differs from rsync](#17-where-xs-rs-differs-from-rsync)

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
| Copy a list of paths | `--files-from=FILE`, `-0` | Available | A list on the far host is `--files-from=:FILE` |
| Dry run | `-n`, `--dry-run` | Available | Ends with `would transfer N files (SIZE), delete M`. Pushing one needs a receiver that confirms it honours `-n`; xs-rs refuses to push to one that doesn't (exit 4) |
| List instead of copy | `--list-only`, or one path with no destination | Available | rsync's `ls -l` style, locally or from a server; opens no file |
| Wildcards in remote sources | `host:'dir/*.log'` | Available | |
| Remote to remote | `hostA:src/ hostB:dst/` | Available | rsync refuses two remote ends; the client relays between the two servers |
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
| Rule files | `--exclude-from`, `--include-from` | Available | |
| Prune empty directories | `-m` | Available | |
| Size limits | `--max-size`, `--min-size` | Available | |
| rsync's `-F` shorthands | `-F`, `-FF` | Available | Per-directory `.rsync-filter` files, read in the directories above the transfer too, as rsync reads them |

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
| Change journals as the source of the walk | `--journal` | Partial | ZFS only: `zfs diff` between this run's snapshot and the last clean run's. btrfs, FSEvents and NTFS USN are planned (F1) |
| A persistent index of the destination | `--dest-index` | Available | Nothing else may write into the destination between runs |

## 4. Deleting

| Feature | Use | Status | Notes |
|---|---|---|---|
| Delete extraneous files | `--delete` | Available | Skipped after a source I/O error unless `--ignore-errors` |
| Delete timings | `--delete-before`, `-during`, `-delay`, `-after` | Available | Each gives rsync's result and rsync's itemized order. The removals themselves are made once every file is in place |
| Delete excluded files | `--delete-excluded` | Available | |
| Cap deletions | `--max-delete=N` | Available | |
| Replace a non-empty directory | `--force` | Available | Without it, a non-empty directory that a file would replace is kept |
| Remove sources after copying | `--remove-source-files` | Available | A source file goes once the destination has it, sent or already up to date; directories stay |
| Deletion guard by share of the destination | | Planned (F18) | Stops a run that would delete more than N% unless confirmed |

## 5. File metadata

| Feature | Use | Status | Notes |
|---|---|---|---|
| Archive mode | `-a` (`-rlptgoD`) | Available | |
| Permissions, times, group, owner | `-p`, `-t`, `-g`, `-o` | Available | Without `-p`, new files get rsync's default modes, not 0600 |
| Symlinks | `-l`, `-L` | Available | |
| Devices and specials | `-D`, `--devices`, `--specials` | Available | Devices as root. What is left out is reported as rsync's `skipping non-regular file` |
| A device's contents as a file | `--copy-devices`, `--write-devices` | Available | |
| Hard links | `-H` | Available | |
| ACLs | `-A` | Available | POSIX ones on Linux, and a Mac's own, with their order and inheritance |
| Extended attributes | `-X`, `-XX` | Available | |
| Change incoming modes | `--chmod=RULES` | Available | Each side applies its own; never sent |
| Executability without `-p` | `-E` | Available | |
| Access times | `-U`, `-UU`, `--open-noatime` | Available | |
| Ownership mapping | `--chown=USER:GROUP`, `--numeric-ids` | Available | |
| Sparse files | `-S` | Available | Holes are skipped on write and punched out of delta and resume prefixes |
| Preallocation | `--preallocate` | Available | xs-rs-only on the wire; a C++ receiver refuses it |
| Flush each file | `--fsync` | Available | xs-rs-only on the wire |
| Omit directory or link times | `-O`, `-J` | Available | |
| User and group maps | `--usermap`, `--groupmap` | Available | Need xs-rs at both ends (exit 4 against an older peer) |
| Super and fake-super | `--super`, `--fake-super`, `-M--fake-super` | Available | `--fake-super` keeps owners, special modes and device numbers in rsync's own `user.rsync.%stat` attribute, so either program reads what the other wrote. Without `-o` or `-g` it records the file's own ids |
| Creation times | `-N` | Available | On macOS, between two Macs. Refused on Linux, as rsync refuses it |
| macOS file flags | `--fileflags` | Planned (P2-6) | Not an option of rsync 3.5 either |

## 6. Safety and integrity

| Feature | Use | Status | Notes |
|---|---|---|---|
| Unknown or unsupported options refused | | Available | Exit 1 before anything is written; nothing is silently ignored |
| Safe publication | default | Available | Replaced and large files are written under a temporary name and renamed into place. A small file the destination lacks is created under its own name; an interrupted run leaves it without its times, so the next run resends it |
| Checked blocks | default | Available | Every DATA block carries an XXH3-64 the receiver verifies |
| Interrupt cleanup | Ctrl-C, SIGTERM, SIGHUP | Available | Exit 20; temporary files are removed |
| rsync's exit codes | | Available | Argument errors included: `tests/options_test.py` puts rsync's options through both parsers |
| Unreadable and vanished sources reported | | Available | Exit 23 or 24, never a silent 0 |
| Overlapping sources | | Available | |
| A copy into its own source | `src/ src/backup/` | Available | The destination is left out of what is copied. rsync copies `backup/` into itself on the second run |
| Safe symlink handling | `--safe-links`, `--copy-unsafe-links`, `--munge-links`, `-k`, `-K` | Available | |
| Verify and scrub | `xs-rs verify` | Planned (F5) | Hash both ends with no data on the wire; optional manifest |
| Plan, review, apply | `--plan`, `--apply` | Planned (F18) | |

## 7. Resume and delta

| Feature | Use | Status | Notes |
|---|---|---|---|
| Resumable transfers | `--partial`, `-P` | Available | Verified-prefix resume: both sides hash the kept prefix with XXH3-128 and only the rest is sent |
| Delta transfer | default above 1 MiB | Available | The receiver sends block signatures; the sender sends what doesn't match. Local copies too, where rsync sends whole files |
| Write in place | `--inplace` | Available | |
| Append | `--append`, `--append-verify` | Available | |
| Partial directory, temp directory | `--partial-dir`, `-T` | Available | `$RSYNC_PARTIAL_DIR` too |
| Delayed updates | `--delay-updates` | Available | |
| Delta tuning | `-B`, `--checksum-choice` | Available | `-B` up to 128 KiB. rsync's checksum names are accepted; file and block checksums stay XXH3 (see section 17) |
| Fuzzy basis | `-y`, `-yy` | Available | rsync's choice of the nearest name; `-yy` looks in the `--link-dest` kind of directories too |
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
| ssh options | `-4`, `-6`, `-M` | Available | `-4` and `-6` go to ssh; `-M--OPTION` reaches the remote side only. `--port` and `--contimeout` belong to rsync's daemon and behave as rsync's do without one |
| Filename conversion | `--iconv=LOCAL,REMOTE`, `$RSYNC_ICONV` | Available | Names cross the wire as UTF-8; a name that cannot be converted is reported and left out, as rsync does. Needs xs-rs at both ends |
| Serve a tree to many small requests | `xs-rs --serve-fs` | Branch (`mount/serve-fs`) | The request/response mode behind the mount (section 15) |
| iroh/QUIC transport | `iroh:KEY` | Planned (F8) | Dial by key, through NAT; designed in `mc.md` on `iroh` |
| Data on TCP connections of its own | `--direct`, `--no-direct` | Available | ssh authenticates and carries control; file data goes on sealed TCP connections (design in [crypto.md](crypto.md)) |
| A long-running server with keys and exports | `xs-rs serve` | Planned (F10) | |
| Windows as a sender and receiver | | Planned (F13) | |

## 10. Output, progress and logs

| Feature | Use | Status | Notes |
|---|---|---|---|
| Progress bars | on when stderr is a terminal; `--progress`, `--no-progress` | Available | Per file and for the whole transfer, in Evangelion NERV colours; `NO_COLOR` turns colour off |
| Whole-transfer progress | `--info=progress2` | Available | |
| Machine-readable progress | `--progress=json` | Available | |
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
| Personal defaults | `~/.config/xsync/config`, `$XSYNC_CONFIG`, `$XSYNC_OPTS` | Available | Options, one or more to a line. The file comes first, then `$XSYNC_OPTS`, then the command line, and the last value wins; `--filter='!'` clears the rules given so far |
| Named jobs | `xs-rs run NAME` from `jobs.toml` | Planned (F17) | |

## 12. Platforms and packaging

| Feature | Use | Status | Notes |
|---|---|---|---|
| Linux x86-64 and ARM64 | static musl binaries | Available | Raspberry Pi included |
| macOS | universal binary, macOS 11+ | Available | The rsync comparisons and the Rust tests pass there (macOS 26, rsync 3.5.1) |
| Releases | GitHub releases with `SHA256SUMS` | Available | |
| Build from source | `cargo install --path rs/xs-rs` | Available | No crates.io dependencies; zstd and xxHash through FFI |
| Version names its commit | `xs-rs --version` | Available | |
| Windows | | Planned (F13) | The mount's Windows client is on `mount/serve-fs` |

## 13. Knowing what changed without walking

For repeated runs over large trees that mostly do not change. Today every run walks the source and
stats the destination in full.

| Feature | Use | Status | Notes |
|---|---|---|---|
| Change journals as the source of the walk | `--journal` | Partial | ZFS only (section 3) |
| A persistent index of the destination | `--dest-index` | Available | Nothing else may write into the destination between runs |
| Watch mode: continuous one-way sync | `--watch`, `--watch-delay=SECONDS` | Available | inotify on Linux; elsewhere a full run at intervals |

## 14. Backup, history and verification

| Feature | Use | Status | Notes |
|---|---|---|---|
| Hard-link snapshots | `--link-dest`, `--compare-dest`, `--copy-dest` | Available | Up to 20 directories, relative to the destination as rsync's are |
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
| Pause, resume, restart after a crash | | Planned (F19) | |
| Live dashboard and runtime controls | | Planned (F20) | |
| Background mode | low CPU and IO priority | Planned (D2) | |

## 17. Where xs-rs differs from rsync

Every option of rsync 3.5 is accepted (`-N` works on macOS and is refused on Linux, as in rsync). `tests/difftest.py`, `tests/difffuzz.py` and
`tests/options_test.py` run the same command lines through both programs and compare the trees,
the output and the exit codes.

### Left to rsync itself

xs-rs runs the installed `rsync` with the same arguments for what only rsync's own protocol can do:

| Command line | Why |
|---|---|
| `rsync://`, `host::module`, `--daemon` | rsync's daemon protocol. xs-rs's own server (F10) is the planned answer |
| `--write-batch`, `--only-write-batch`, `--read-batch` | Batch files hold rsync's wire format |
| `--copy-as`, `--old-args` with a remote end | |
| `--rsync-path` naming rsync (`sudo rsync`) | The far side speaks rsync's protocol |
| A remote host with no xs-rs | Unless `--no-fallback` or `XSYNC_FALLBACK=0` |

### Deliberate differences

| Where | rsync | xs-rs |
|---|---|---|
| `-z`, `--compress-choice` | zlib, zstd or lz4 | Always zstd, whichever name is given |
| `-c`, `--checksum-choice` | MD5, MD4, SHA-1 or XXH | Always XXH3-128 for files and XXH3 for blocks, whichever name is given |
| A local copy of a changed large file | Whole file unless `--no-W` | Delta, unless `-W` |
| A new small file | Written under a temporary name and renamed | Created under its own name, and given its times last, so an interrupted one is sent again |
| A destination inside the source | Copied into itself | Left out |
| `--fake-super` without `-o` or `-g` | Records ids it was not sent (0, or stray values) | Records the file's own |
| `--debug=FLAGS` | Internal traces | Accepted; only the filter and delta lines of `-vv` are printed |
| `--delete-delay` with per-directory rule files | A noted directory's contents are deleted by its own rule files alone | The rules of the directories above protect them too |
| Source errors under `--delete` | What was deleted before the error is gone, the rest stays | Deletion comes last, so an unreadable directory or dangling `-L` link means nothing is deleted |
| `--append` with `-S`, `--link-dest` or `-y` | Writes zeros over what is there, or makes no file | Appends |
| A read-only directory under `-O` or `-b` | Not written in (exit 23) | Opened up while it is written in |
| `-m`, or rule files with two sources | Empty directories that two sources share stay; the first source's files rule both | Pruned; each source's own rules |
| `-K` with a destination link that is absolute or leaves the destination | rsync 3.5 fails (`Too many levels of symbolic links`) | Followed, as `-K` says and older versions do |
| `--chmod` or a source mode that shuts out this user | The rest of the transfer fails | The mode is set once the directory is filled |
| `-X` with a filter for attribute names (`-x`), pushing | The receiver is not told, and removes what the rule names | Left alone, as in a local copy |
| `--delete-missing-args` for a name a rule excludes | Local: kept; push: deleted; pull: refused | Kept |
| `-H --compare-dest` when only the last names of a linked group are there | Waits for ever | The group is copied |
| A backup directory inside a read-only one | Fails, and the file is not updated | Opened up, and the file kept and updated |
| `--stats` | 3.5 adds `Number of 4 KiB logical blocks touched` | Left out, as before 3.5 |
| `--append-verify` after a failed check | Lists the file a second time | Lists it once |
| `-H` with `-u` or `--append` | A newer (or longer) file is replaced by a link when a name before it in its group was there | Left alone, as those options say |
| `-H -b --link-dest` | The first name's old file is not kept | Every replaced file is kept |
| `-A` between Linux and a Mac | A protocol error once a file has an ACL | Refused at the start: the two kinds do not translate |
| `-A` on a Mac, for a file that everyone is denied deleting | Cannot rename it into place | Copied |
| `-N` with `-L` | A followed link's own creation time | That of the file it leads to |
| Two remote ends | Refused | Relayed through the client |
| `--no-atomic`, `--clone` | Not rsync options | Refused: xs-rs always puts a file in place whole and makes no clones |

### Not there yet

| What | Status |
|---|---|
| macOS file flags (`--fileflags`) | Planned (P2-6). A patch to rsync adds them; rsync 3.5 has no such option |

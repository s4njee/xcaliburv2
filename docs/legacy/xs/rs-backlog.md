# xs-rs backlog: from fast core to rsync daily driver

Written 2026-12-06 against `main` at e1d330b8 (xs-rs 0.1.0 with `-n` and the directory-replacement guard).
The completed speed work is in [backlog-speed.md](rs-backlog-speed.md). The C++ engine's own daily-driver backlog
is the root [backlog.md](backlog.md); this one is for xs-rs, now the maintained implementation.

## The bar

`alias rsync=xs-rs` and never notice, except that it is faster. The root backlog measured how rsync is actually
used here, and that is the shape this has to cover first:

| shape | what it needs from xs-rs |
|---|---|
| `rsync -axhP DIR DEST` (most common) | `-x` honoured, `-h` sizes, `-P` resume **and** a progress display |
| `rsync -az[P] SRC DEST`, often with `--exclude` | correct filters, remote paths |
| `rsync -e "ssh -i KEY" …` | `-e` quoting (works today) |
| scripts: `-az --delete --out-format='%i %n'`, `-rlptz`, `--info=progress2` | `--delete`, `--out-format`, `--info=progress2`, permissions without `-p` |
| targets: Linux hosts on the LAN, a Raspberry Pi | xs-rs on the far end (install it, or fall back to rsync) |

**Done means:**
1. `tests/difftest.py` (228 cases, xs-rs against GNU rsync) passes in full.
2. The C++ interop suites still pass.
3. Every option rsync documents is honoured, or refused with exit 1 before anything is written, and is never
   silently ignored.

## Scoreboard (2026-12-06)

```bash
cargo build --release --manifest-path rs/Cargo.toml
python3 tests/difftest.py --rsync "$(command -v rsync)" --xsync rs/target/release/xs-rs
```

| binary | difftest (rsync 3.5.2) |
|---|---|
| C++ `xs` (deprecated) | **228 / 228** |
| `xs-rs` | **183 / 228** (118 after P0, 97 before) |

Before P0, of xs-rs's 131 failures, 79 were options it refuses (mostly `--delete` and its variants), and **52
were wrong behaviour in features it claims to have**. P0 (done 2026-12-06) fixed that second group, and the
everyday-behaviour step (P1-1 to P1-4, done 2026-12-06) the deletion and comparison options. Of the 45
failures left, most are options xs-rs refuses (`--inplace`, `--safe-links`, `-O`/`-J`, `--max-size`/`--min-size`,
`-m`, `--exclude-from`); the rest are tracked in P1-7 (`no_args`, `no_r_*`), P1-8 (remote wildcards), P1-10
(`hardlinks_H_existing_*`, `hardlinks_H_repeat_itemize`) and P1-11 (`nested_dest_*`, `a_mkpath`,
`a_dest_parent_missing`).

## How to read this

- **Size:** **S** an hour or two, **M** a day, **L** several days, **XL** a week or more.
- **Evidence:**
  - **confirmed**: reproduced on 2026-12-06, with the case or command given.
  - **code**: known from reading `rs/`, not separately run.
- **Reference:** where the C++ engine does it right (`src/…`). The wire protocol is C++'s, and C++ is the
  interop peer, so port its behaviour rather than reinventing it.
- **Interop:** most rsync flags are already on the wire, as HELLO's 32 boolean options (`BOOL_OPTIONS` in
  `rs/xs-wire/src/consts.rs`) and the config frames. A feature is finished only when it works in all of these
  directions:
  - xs-rs on both ends;
  - xs-rs client with a C++ server;
  - C++ client with an xs-rs server.
- **Tests:** each item lands with a test in `rs/xs-rs/tests/`, and a difftest case where rsync has the
  behaviour.

---

## P0: stop silently doing the wrong thing

A daily driver can lack features; it cannot lie. Everything here either loses data, skips data without saying
so, or exits 0 after a failure. Fix these before adding anything.

### P0-1 Unreadable and vanished sources exit 0. Done
Done on 2026-12-06 (22be2008).

**Problem:**
- A source file xs-rs cannot open is skipped with no message and **exit 0**, locally and on push
  (`chmod 000 src/sub/g; xs-rs -a src/ dst/`).
- C++ and rsync print `send_files failed to open …` and exit **23**.
- The same happens for a dangling symlink under `-L` (`copy_links_dangling`: rsync 23, xs-rs 0).

**Done when:**
- Every per-file read error reaches stderr and sets exit 23, on both sender paths (local and remote).
- A file that vanishes between listing and reading gives rsync's `file has vanished` and exit **24**.
- difftest passes `unreadable_source_file` and `copy_links_dangling`.

**Reference:** `src/remote.cpp` send path, `err_line(RERR_PARTIAL, …)`.

### P0-2 Short flags accepted and ignored: `-u -c -x -S -m -O -J`. Done
Done on 2026-12-06 (6025b6f2).

**Problem:** `cli.rs` maps `'u' | 'c' | 'x' | 'O' | 'J' | 's' | 'S' | 'm' => {}`, so each of these flags does
nothing:
- `-u` **overwrote a newer destination file** (`update_newer_kept`).
- `-c` kept stale content of the same size and mtime (`checksum`).
- `-x`, in the most common command here (`-axhP`), will cross into other filesystems: `/proc`, network mounts,
  a mounted backup disk.
- The long forms (`--update`, `--checksum`, `--one-file-system`…) are refused, so the short forms are
  inconsistent with them.

**Done when:**
- Until each flag is implemented (P1), the short form is refused like its long form.
- `-h` (display only) and `-s` (protect-args, which xs-rs always does) may stay accepted. Make `-h` choose
  the size units once P1-4 prints sizes.

### P0-3 An xs-rs server ignores HELLO options it does not implement. Done
Done on 2026-12-06 (42fb969c).

**Problem:** with a C++ client and an xs-rs server:
- `xs -au` overwrote the newer file.
- `xs -a --delete` deleted nothing and exited 0.
- `xs -ac` died with `protocol error: trailing DIR payload`.

`options_from_flags` (`main.rs`) reads only some of the 32 HELLO options and drops the rest.

**Done when:**
- The server refuses, with a clear message and exit 4 before any write, every HELLO option or config frame it
  does not implement: `del`, `delete_excluded`, `force`, `update`, `checksum`, `size_only`, `ignore_existing`,
  `existing`, `one_fs`, `inplace`, `omit_dir_times`, `omit_link_times`, `clone`, `direct_new`,
  `ignore_errors`, `safe_links`, and `max_delete`, `max_size`, `min_size`, `modify_window` among the integers.
- Each option leaves the list as it is implemented.
- An interop test sends each option from a C++ client.

### P0-4 Without `-p`, new files get mode 0600. Done
Done on 2026-12-06 (d6a8f2f7).

**Problem:**
- `xs-rs -r`, `-rt`, `-rlt`, `-d` and `-a --no-perms` create every new file 0600, so `exec.sh` loses its
  execute bit.
- rsync gives a new file the source mode masked by the umask (and the destination directory's default ACL),
  and leaves existing files' modes alone.
- This breaks `-rlt`-style scripts and every `-r` copy, across 11 difftest cases: `r_only`, `rt`, `rl`,
  `a_no_perms*`, `dirs_no_recursion*`, `modes_r*`, `setgid_dir_no_perms`, `symlink_modes_no_perms`,
  `copy_links_source_arg`, `hardlinks_H_no_perms`.

**Done when:** those cases pass.

**Left:** `dirs_no_recursion_no_slash` (`xs-rs -dt src dst/`) now gets its modes right but not `dst/src`'s mtime,
which is left at the time of the copy.

**Reference:** `src/fs.cpp`, the `final_mode` computation (rsync's `dest_mode()`).

### P0-5 Filters match the wrong files. Done
Done on 2026-12-06 (27621fc7).

**Problem:** filters are listed as supported, but the matcher is wrong in at least four ways:
- **Anchoring:** `--exclude=/foo` also drops `sub/foo` and `sub/deep/foo` (`exclude_anchored`,
  `exclude_anchored_no_slash_src`).
- **Character classes and `?`:** `--exclude='*.[ol]*'` and `fo?` match nothing (`exclude_wildcards`).
- **`**`:** `**/cache/**` and `docs/**.txt` don't match (`exclude_doublestar`).
- **Long rule names:** `-f 'exclude *.tmp'` is rejected as an unknown rule (`filter_rules`).

**Done when:**
- rsync's wildcard rules are ported exactly: `*`, `**`, `?`, `[…]`, a leading `/` anchors to the transfer
  root, a trailing `/` matches only directories, and a pattern with a `/` matches the full path.
- The long rule names are accepted: `include`, `exclude`, `merge`, `dir-merge`, `hide`, `show`, `protect`,
  `risk`, `clear`.
- All of `exclude_*`, `filter_rules` and `include_exclude_prune_empty` pass (the last needs `-m`, P1-9).

**Reference:** `src/filter.cpp`.

### P0-6 Overlapping sources lose files. Done
Done on 2026-12-06 (bc538513).

**Problem:** `xs-rs -a src1/ src2/ dst/` drops `dst/sub/y.txt` when both sources have `sub/`
(`multiple_sources_overlap`). rsync merges the directories.

**Done when:** that case passes.

### P0-7 Ctrl-C leaves a full-size temp file. Done
Done on 2026-12-06 (a2f002bd).

**Problem:**
- Interrupting a 1.5 GB copy left `.big.aUzAaa` (568 MB) in the destination.
- rsync removes its temp file on SIGINT, SIGTERM and SIGHUP; without `--partial`, so should xs-rs.
- With `-P`, the partial is kept on purpose, as now.

**Done when:**
- A signal handler marks the transfer as stopping; workers abandon their temp files and the client exits
  **20** (rsync's code for a signal).
- An interrupted remote transfer cleans up on the server too, when the connection drops.
- ~~Leftover `.name.XXXXXX` temp files from a crash are removed when the same name is next written.~~ Not
  done, on purpose: neither rsync nor the C++ engine does it, and removing files by that pattern could delete a
  concurrent run's live temp file. A temp file survives only a SIGKILL or crash of the receiving process
  itself (a killed client's server cleans up when the connection drops); `--delete` (P1-1) removes it as
  extraneous, as rsync's does.

### P0-8 Dry-run push needs a receiver xs-rs. Done
Done on 2026-12-06 (86731513). Listed here so P0-3 does not undo it: a pushing `-n` still requires the
`DRY_RUN` feature bit from the receiver.

---

## P1: the daily-driver feature set

In priority order. Sizes assume the C++ reference is ported, not redesigned.

### P1-1 `--delete` and its family. **L**, 79 difftest cases. Done
Done on 2026-12-06 (a1db1ba5). Every `--delete-WHEN` deletes at the end, after every file is in place, as the
C++ engine does. `tests/everyday.rs` runs each case locally, xs-rs to xs-rs, and with the C++ xs in both roles.

**Options:**
- `--delete`, `--delete-before`, `--delete-during` / `--del`, `--delete-delay`, `--delete-after`,
  `--delete-excluded`.
- `--force`, `--max-delete=N` (exit 25 when reached), `--ignore-errors`.
- Protect rules (`P`, `-f 'protect …'`) and `--existing --delete`.

**Notes:**
- Deletion must run only after the receiver has a complete, error-free listing of the source directory; on an
  I/O error it should skip deletion, as rsync does unless `--ignore-errors` is given.
- Itemized output: `*deleting   path`.
- DONE's deleted count already exists, from the dry-run work.
- With `--force` or `--delete`, a non-empty directory in the way of a file may be replaced, which lifts the
  guard added in e1d330b8.

**Wire:** HELLO `del`, `delete_excluded`, `force` and `max_delete`, the `DELETE_CONFIG` frame and
`PF_DELETE_AFTER`.

**Reference:** `src/fs.cpp` (`remove_tree`, `delete_subtrees`), `tests/deletion_test.py`.

**Done when:**
- Every `*delete*` and `max_delete_*` difftest case passes, in all three interop directions.
- `-n --delete` previews the deletions in the summary's `delete M`.

### P1-2 `-x` / `--one-file-system` (and `-xx`). **S**. Done
Done on 2026-12-06 (a1db1ba5). The test reaches a tmpfs (`/dev/shm` or `/run`) through `-L`, so it needs no
mount. `-xx` works only with xs-rs as the sender, since HELLO carries `one_fs` as a flag.

**Spec:**
- `-x` does not descend into a directory on another device. It still creates the mount-point directory, as
  rsync does.
- `-xx` skips the mount-point directory too.

**Wire:** HELLO `one_fs`.

**Done when:** a test with a bind mount or tmpfs (skipped when it can't mount) passes.

**Reference:** `src/local.cpp`.

### P1-3 Comparison modes. **M**. Done
Done on 2026-12-06 (a1db1ba5).

**Options:**
- `-u`/`--update`: skip files that are newer on the receiver.
- `-c`/`--checksum`: compare contents; C++ already has the wire form, so match its frames.
- `--size-only`.
- `--ignore-existing` and `--existing`.
- `--modify-window=N`.
- `-I` (already done).

**Wire:** HELLO `update`, `checksum`, `size_only`, `ignore_existing`, `existing` and `modify_window`.

**Done when:** these difftest cases pass:
- `update_newer_kept`, `checksum`, `size_only`, `ignore_existing`, `existing`;
- `same_second_different_nsec_checksum`, `remote_pull_checksum`;
- the `hardlinks_H_*` variants of each.

### P1-4 A progress display, `--stats`, `-h`. **M–L**. Done
Done on 2026-12-06 (889b4af6). Checked by hand in a pty (pushes and pulls, the live rows and the completion
line); `tests/progress.rs` covers the pipe forms, `--stats` against rsync's counts, `-h`/`-hh` and `--info`.
`-v` now ends with rsync's `sent … received …` summary.

**Problem:**
- `--progress`, `-P` and `--stats` are accepted and print nothing.
- `--info=progress2` is refused, though scripts here use it.

**Spec:**
- C++'s display is the model (`docs/reference.md`, "Progress display"; `src/progress.cpp`): on by default when
  stderr is a terminal, a total bar, per-file rows for files in flight, rate and ETA.
- `--info=progress2` gives rsync's single-line form.
- `--stats` prints rsync's statistics block.
- `-h` / `-hh` select decimal or binary sizes (the dry-run summary's `fmt_size` already has the base-1000 form).

**Wire:** pushes already receive `PROGRESS_ACK`; pulls count locally.

**Done when:** progress output is right on a TTY and absent when piped, unless asked for.

### P1-5 Remote program and installation. Done
Done on 2026-12-06. The lookup and `--install HOST [--force]` are in `rs/xs-rs/src/remote.rs`, tested in
`tests/reach.rs`. `--install` takes the binary from a release directory, else the running binary when it is
a static build for the host's platform, else the GitHub release of the same version (checked against
`SHA256SUMS`; a mismatch stops the install). The remote runs the upload before renaming it into place.
**Not yet checked against a real Raspberry Pi**, only against a fake host reporting `aarch64`.

**Problem:**
- With no `--rsync-path`, xs-rs starts `xs` on the remote, which is the deprecated C++ binary, or nothing.
- There is no `--install` and no fallback.

**Spec:**
- Look up the remote program in this order: `xs-rs` on the remote `PATH`, then `~/.local/bin/xs-rs`, then
  `$XSYNC_REMOTE_PATH`, then `xs` (C++, which interoperates).
- `xs-rs --install HOST`: probe `uname`, upload the matching release to `~/.local/bin/xs-rs` atomically, and
  refuse to downgrade without `--force`. C++'s `--install` and `--deploy` are the model (`docs/reference.md`,
  "Release binaries and explicit remote install").
- Needs release binaries (P1-14).

**Done when:**
- `xs-rs -a dir/ pi:backup/` works against a Raspberry Pi after one `xs-rs --install pi`.
- The remote-not-found error says how to install.

### P1-6 rsync fallback. Done
Done on 2026-12-06 (`rs/xs-rs/src/fallback.rs`). It is also off when `--rsync-path` is given: the user named
the remote program, and rsync would run that same program. The C++ engine also falls back when the command
line has an option it does not support; xs-rs does not (see P1-1).

**Problem:** a remote without xs-rs or xs fails with `/bin/sh: …: No such file or directory`, exit 127.

**Spec:**
- When the remote program cannot be found (exit 127 before HELLO), re-run the same command line with
  `rsync`, stripping xs-only options and printing one line saying so.
- `--no-fallback` and `XSYNC_FALLBACK=0` give the current strict behaviour.
- A remote that runs but refuses the protocol is an error, not a fallback.

**Reference:** `src/fallback.cpp`.

### P1-7 Exit codes and argument errors. **S**
**Problem:** xs-rs's codes differ from rsync's:
- No arguments gives 12; rsync gives 1.
- Done in a1db1ba5: a missing or unreadable source is reported, skipped and gives 23 (`missing_source`,
  `missing_source_partial`, `remote_pull_missing_source`, `remote_pull_wildcard_no_match`).

**Spec:**
- Map errors to rsync's table: 1 (syntax), 2 (protocol), 3 (selection), 4 (unsupported), 5 (start), 10
  (socket), 11 (file I/O), 12 (stream), 20 (signal), 23 (partial), 24 (vanished), 25 (max-delete),
  30 (timeout), 35 (connect timeout).
- `xs-rs -a src/ no/such/dst/` fails with 11. The receiver creates only the final directory unless
  `--mkpath` is given (`a_dest_parent_missing`, `a_mkpath`).
- `xs-rs src dst/` without `-r` or `-d` should print `skipping directory src` and create nothing
  (`no_r_dir_skipped`, `no_r_files_and_dir`).

### P1-8 Remote sources: wildcards and several sources. **S–M**, confirmed
**Problem:** `host:src/*.txt` and `host:a host:b` fail with `No such file or directory`, exit 12
(`remote_pull_wildcard*`). rsync lets the remote shell expand them.

**Done when:**
- The server expands globs in its arguments as rsync's does.
- The client accepts `host:first :second` for several paths on one host.
- Those difftest cases pass.

### P1-9 Remaining selection options. **M**
**Options:**
- `-m`/`--prune-empty-dirs` implemented. The receiving side resolves empty chains before sending
  file requests. Sender and receiver bound the staged directory metadata.
- `--exclude-from`/`--include-from` implemented, including `--from0` and filter input from stdin.
- `-F`/`-FF`.
- `-C`/`--cvs-exclude`: done (2026-12-06). `-C` had never worked: every copy with it failed with "malformed
  filter configuration" (the CVS byte went out without the merge-filter feature it needs), and the rule
  carried no patterns. It now holds rsync's built-in list (perishable), `~/.cvsignore` and `$CVSIGNORE`,
  adds each directory's `.cvsignore`, goes after every other rule, and is asked of a sending server with the
  CVS byte, as the C++ engine does. Matches rsync in 42 local, push and pull cases with either engine,
  `--delete` and `--delete-excluded` included (`tests/filters.rs`).
- `--max-size`/`--min-size` implemented with decimal and binary units. The receiver leaves skipped
  filenames in the directory list so `--delete` retains matching destination files.
- `--files-from` from a remote file (`host:list`).

**Wire:** `PRUNE_CONFIG`, HELLO `max_size` and `min_size`.

**Done when:** `include_exclude_prune_empty`, `exclude_from_file`, `include_from_file`, `max_size`, `min_size`
and `max_min_size_units` pass.

### P1-10 Times. **S**
**Options:** `-O`/`--omit-dir-times` and `-J`/`--omit-link-times` now omit the selected timestamps
while preserving regular-file times with `-t`.

**Hard links:** the receiver restores directory timestamps after linking aliases. A repeated `-Hii`
copy reports already-linked symlinks with their `-> target` suffix.

**Done when:** `omit_dir_times*`, `omit_link_times` and the `hardlinks_H_existing_*` cases pass.

### P1-11 Destination-side safety and layout. **M**
**Options:**
- `--mkpath` implemented for missing filesystem destination ancestors.
- `--partial-dir=DIR`.
- `--delay-updates`: put every file in place at the end, for a destination that is always consistent.
- `-T`/`--temp-dir`.
- `--inplace`: implemented for regular files, including sparse and delta updates. Existing hardlinks
  retain their inode. A destination symlink is replaced at its own name. An interruption can leave
  an existing file partly updated. See the difftest `inplace*` cases and `tests/layout.rs`.
- `--append` and `--append-verify`.

**Nested destination:** `xs-rs -a src/ src/backup/` copies `backup/` into itself on the second run
(`nested_dest_*`). rsync never lists the destination as part of the source.

### P1-12 Symlink safety. **M**
**Options:**
- `--safe-links`, `--copy-unsafe-links`, `--munge-links`.
- `-k`/`--copy-dirlinks` and `-K`/`--keep-dirlinks`.

**Done when:** all 12 `safe_links_*` cases pass.

**Itemize fix:** a symlink whose target changed should itemize as `cLc........`, as C++ does, not
`cL+++++++++`.

### P1-13 Snapshots and backups. **M–L**
**Options:**
- `--link-dest`, `--compare-dest`, `--copy-dest` (up to 20 of each, as rsync allows). These are the basis
  of every hard-link snapshot scheme.
- `-b`/`--backup`, `--backup-dir`, `--suffix`.
- `--remove-source-files`.

**Wire:** `LINKDEST_CONFIG`, `PF_LINK_DEST`.

**Reference:** `src/link_dest.cpp`.

### P1-14 Releases and packaging. Done
Done on 2026-12-06. The release workflow (`.github/workflows/xs-rs-release.yml`) and 0.1.0 already existed;
`--version` now names the git commit (`-dirty` for edited Rust sources, `XS_RS_GIT_HASH` for a tree without
git), the workflow checks it, and the README documents `cargo install --path rs/xs-rs`. The next release
tag is what puts the P0 fixes and this into a downloadable binary: `--install` fetches the release of its
own version, so a 0.1.0 build installs the old 0.1.0 release on a host of another platform.

**Deliverables:**
- Static musl binaries for Linux x86-64 and arm64 (Raspberry Pi), and a macOS universal binary.
- A tagged GitHub release with SHA-256 sums, built by CI.
- `cargo install --path rs/xs-rs` documented.
- `xs-rs --version` gives the git revision.

This is a prerequisite for P1-5.

**Reference:** the C++ release presets (`docs/reference.md`, "Release binaries").

**Left:** `cargo fmt --manifest-path rs/Cargo.toml --check`, as CI runs it, checks only `rs/src/lib.rs`
(the root package), never the `xs-rs` and `xs-wire` members; `cargo fmt --all` run in `rs/` would reformat
54 files. Format the workspace once, in a commit of its own, and make CI check `--all`.

### P1-15 Personal defaults. **S–M**
**Spec:**
- `~/.config/xsync/config`, `$XSYNC_CONFIG` and `$XSYNC_OPTS`, with the precedence C++ documents: flags, then
  environment, then config.
- `--filter='!'` clears earlier rules.

**Why:** with this, `alias rsync=xs-rs` can carry `--jobs` and `--no-fallback` without wrapper scripts.

**Reference:** `docs/reference.md`, "Personal defaults".

---

## P2: completeness

Real but less common uses, roughly in order:

- **P2-1 Attributes.** Done (2026-12-06): `--chmod`, `-E`, `-U`/`-UU` and `--open-noatime`, in every direction
  and with the C++ peer (`tests/attributes.rs`); `-N` is refused, as on the C++ engine off macOS. `--chmod` is
  never sent: each side applies its own, so a server's rules come from its own command line. rsync's `a+s`
  sets setuid and setgid (the C++ engine sets only setuid), and xs-rs follows rsync. On the way: an existing
  FIFO or device now gets its new mode (it was reported but not set), a second hard link to an inode
  fixed earlier is not reported again, and a `-R` root without attributes is no longer itemized as `./`.
  Then the `a` and `x` itemize columns, which xs-rs never printed: ACLs and xattrs are compared before
  anything is written (xattrs for the whole directory first, as rsync does, so a second hard-link name
  still reports `x`), a metadata-only ACL change reports the mode as `a`, a receiving `--chmod` rewrites
  the owning-group ACL entry, and `-A --no-perms` keeps `-p` as rsync does. That fixed 169 cases of
  `xattrs_test`/`acls_test` and broke none; the `chmod_test`/`executability_test`/`times_test` cases left
  use `--inplace`, `-O`, `-J`, listing mode or the skip message below. Left:
  - `--usermap`/`--groupmap` and `--super`/`--fake-super`: still refused. They need an xs-rs-only wire
    extension (a feature bit at 41+ and a config frame), because a local copy's receiver is a server child.
  - `skipping non-regular file "NAME"` is not printed for a link without `-l` or a special without `-D`
    (`executability_test`, `-rU` in `times_test`); see P2-5.
- **P2-2 Sparse and allocation.** Done (2026-12-06): `-S`/`--sparse` is negotiated with `PF_SPARSE` and
  `F_SPARSE_CONFIG`, as the C++ engine does, so it works with either engine receiving. The receiver skips
  zero blocks as it writes and punches out the zeros a delta or resume prefix copied (`sparse_compact`).
  `--preallocate` and `--fsync` are xs-rs-only feature bits (41 and 42): a receiving C++ xs refuses them
  with exit 4; a pull needs nothing of the sender (`tests/layout.rs`). On the way: `--no-W` and `--no-S`
  are accepted, and the umask is read before any thread starts (reading it sets it for a moment, which
  could leave a file written meanwhile at 0600).
- **P2-3 Listing.** Done (2026-12-06): `--list-only`, and rsync's "one path, no destination lists it" form
  (`src/listing.rs`, `tests/listing.rs`). The side holding the sources walks them as a sender would (filters,
  `-x`, `-R`, `--files-from`) and opens no file: locally in-process, remotely as `PF_LIST` with `LIST_ENTRY`
  frames and `LIST_END`, so either engine can serve or ask. Every type is listed whatever `-l`/`-D` say;
  each side applies its own `--chmod`; a pulling client checks names against its `--files-from` and its own
  excludes before printing any. `list_test` matches rsync but for options xs-rs lacks (`--log-file`,
  `--min-size`, `--safe-links`, `--inplace`) and rsync 3.5's `-hh` spelling (`1.92Mi`; xs prints `1.92M`).
  On the way: `skipping directory NAME` without `-r`/`-d`. xs-rs used to copy such a directory as an empty
  one; now it skips it with rsync's line, which a server sends to the client (difftest `no_r_*`). HELLO's
  `dirs` slot is now sent and read, as the C++ engine does. Left: with an explicit `--rsync-path`, a
  server without `PF_LIST` is an error rather than a fallback to rsync (`list_wire_test`), as for a missing
  program.
- **P2-4 Logging.** Done (2026-12-06): `--log-file` and `--log-file-format` write rsync's log, not the C++
  mirror of stdout (`src/logfile.rs`, `tests/logfile.rs`). Lines are stamped `YYYY/MM/DD HH:MM:SS [pid] `:
  "building file list" or "receiving file list", each changed item in the log's format, every diagnostic,
  and rsync's one-line totals (or `-v`/`--stats`'s summary, even under `-q`). As rsync: a dry run logs no
  regular file and no deletion; a deletion on the far side is logged only with `-v`/`-i`; a log that cannot
  be opened is reported and ignored. `--out-format` gains `%p %M %B %U %G %C %c`, and keeps daemon-only and
  unknown escapes as written. `-v` (or itemized output) prints and logs rsync's "created directory DEST",
  and `-q` now wins over `-v` in either order. A comparison of the logs against rsync's matches locally,
  pushing and pulling (new, unchanged, `--delete`, `-n`, `-q`, `-avq`, `-i`, every escape).
  Approximations: `%b` is the file's size, not the bytes on the wire; `%c` is 16 for a pushed file, else 0;
  on a pull `%M %B %U %G` read the destination copy, so a dry run leaves them empty (rsync takes them from
  the file list). Left: deletions print and log in path order after the items, where rsync's delete-during
  lists each directory's first; `-vv`'s debug lines; `--mkpath`'s "created N directories for PATH", and
  without `--mkpath` a missing parent should fail (rsync exits 11; xs-rs creates it). The C++ oracle's
  `output_test`/`error_test` still expect the C++ log and error summary, as before this change.
- **P2-5 Devices.** Done (2026-12-06, `tests/devices.rs`). As rsync's, the sender lists every type and the
  receiver makes a symlink only with `-l`, a FIFO or socket only with `--specials`, a device only with
  `--devices` as root, and reports the rest as `skipping non-regular file "NAME"` (sorted, on stdout,
  silenced by `-q`). Those names stay in `--delete`'s comparison, which fixes `-r --delete` deleting
  destination symlinks and FIFOs (6 `xattrs_test` cases). Sockets are made (they were dropped), and
  device nodes as root (`mknod`; a failure is that name's, exit 23). `--copy-devices` sends a device as a
  regular file of what it holds; `--write-devices` writes a file into an existing device without
  replacing it, itemized as an update, never truncated, renamed or removed. A destination that cannot
  be removed to make way is now that name's error (exit 23), not the transfer's. `o` is itemized only
  as root, as rsync does. New xs-rs-only bits: `ALL_TYPES` (a pre-0.2 receiver would make every type
  it is sent, so without it the sender filters as before), `COPY_DEVICES`, `WRITE_DEVICES` (refused
  against a peer without them). The C++ sender already lists every type and its receiver skips, but it
  cannot be told from xs-rs 0.1.0, so a push to it still filters (and `--delete` there removes skipped
  names). Left: a device number travels as the raw 32-bit `dev_t`, so a device made on another OS (Linux
  and macOS encode major and minor differently) or with a major above 4095 gets the wrong number; xs-rs
  does not report a failed chown or chgrp (rsync does, exit 23), here or anywhere.
- **P2-6 macOS as a first-class platform.**
  - Run the full suite on macOS.
  - Darwin ACLs and file flags (`--fileflags`, wire `PF_FILEFLAGS`).
  - APFS clones for local copies (C++ has them).
  - `-N` creation times.
- **P2-7 Delta tuning.** `-B`/`--block-size`, `--checksum-choice`/`--cc` (accept rsync's names, using the ones
  xs supports).
- **P2-8 ssh pass-through.** `-4`/`-6`, `--port` and `--contimeout`, passed to ssh. `-M`/`--remote-option`.
- **P2-9 `--iconv`.**
- **P2-10 Fuzzy basis** (`-y`/`--fuzzy`): delta against a similarly named file, which helps renamed logs and
  rotated archives.

## P3: probably never

Each of these should give a clear refusal that suggests rsync:

- **Daemon mode:** `rsync://`, `host::module`, `--daemon`, `--port`, `--password-file`.
- **Batch files:** `--write-batch`, `--read-batch`, `--only-write-batch`.
- **Rarely needed:** `--stop-after`, `--stop-at`, `--max-alloc`, `--outbuf`, `--early-input`, `--copy-as`,
  `--trust-sender`.
- **The C++ engine's non-rsync extras:** disk images, HTTP downloads, archive packing and the GUI `--app`
  bridge. These are separate products: port them only if the GUI moves to xs-rs.

---

## Suggested order

1. **P0-1, P0-2, P0-3, P0-7** (about a week; done 2026-12-06): stop lying. After this, xs-rs is safe to use for what it supports.
2. **P0-4, P0-5, P0-6**: what it supports now works. Done: the difftest score went from 97 to 118/228. The
   estimate of about 150 was high, because most remaining cases use `--delete`.
3. **P1-14, P1-5, P1-6** (done 2026-12-06): xs-rs gets onto (or around) every remote.
4. **P1-1, P1-2, P1-3, P1-4** (done 2026-12-06; difftest 118 → 183/228): `-axhP`, `-az --delete` and
   `--info=progress2` all work. This is the `alias rsync=xs-rs` milestone.
5. The rest of P1, which should bring difftest to 228/228; then P2 as needed.

Keep the difftest score and the interop suites in CI from step 1 onward, so no step quietly loses ground.

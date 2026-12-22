# Plan: xs-rs as the transport for xdo

## Product boundary

[xdo](../tools/xdis/plan.md) is a distributed batch runner written in Rust. One coordinator runs on the host that owns
the data (the ZFS box, `tank` at `/mnt/raid6`). Workers run on that host and on `apollo` (192.168.1.115). The first
job converts CBZ pages to AVIF. Later jobs run ffmpeg. The coordinator splits each archive into chunks of pages,
pushes chunks to workers, pulls encoded results back, and publishes the finished archive.

xdo uses **xs-rs** (`rs/` in this repository, the maintained implementation) for every byte that crosses the
network. It does not use NFS, HTTP or scp for data. It does not use the deprecated C++ `xs` or its `--app`
protocol. The control plane (task assignment, heartbeats, cancellation) is xdo's own NDJSON stream over a plain
`ssh host xdo worker --stdio` channel. xs-rs never runs remote commands for xdo.

| xs-rs owns | xdo owns |
| --- | --- |
| Moving listed files coordinator → worker and worker → coordinator over ssh | Deciding what to move, when, and to which worker |
| Safe publication of each file, block checksums, cleanup of temporary files on a signal, exit codes | Scratch layout on workers, deleting scratch after receipt, retries, verifying task manifests |
| Reporting its own version, and which files it sent (`--progress=json`) | Comparing versions across hosts and prompting the operator on a mismatch |
| ssh transport through `-e`, reusing the caller's `ControlMaster` | Owning that master's lifetime, never answering prompts (`BatchMode=yes`) |

All transfers start on the coordinator host. Inputs are pushed (local → `apollo:`) and results are pulled
(`apollo:` → local). `apollo` never needs ssh access back to the coordinator. The local worker does not use
xs-rs: it reads and writes the coordinator's staging directory directly.

## Where xs-rs lives (observed 2026-12-08)

| Fact | Consequence |
| --- | --- |
| xs-rs is `rs/` in this repo: workspace crates `xs-wire`, `xs-rs` (binary only, no `[lib]`), plus `xs-helper` and `xs-blast`. | xdo uses it as a **subprocess CLI** in v1. Linking it as a library is XDO-06. |
| The integration line is `main`. The local `main` is behind `origin/main` (35 commits, including F2, F3, F8 iroh, F9 `--direct`, F11 and F12). The `rs/p2 → rs/ssh-cipher → rs/ssh-transport → rs/require-pq` stack and `rs/usb-progress` hold unmerged work. | xdo pins an xs-rs **commit**, not a branch (XDO-01). |
| `~/Projects/xsyncv4-rs` and `~/Projects/xsyncv4-rs-iroh` are Oct 31 copies of `rs/` and not git repositories. | They are stale. Nothing should build from them. |
| The current checkout of `~/Projects/xsyncv4` is `docs/readme-overhaul`, which has no `rs/`. | Build xs-rs from a worktree on the pinned commit. |
| The coordinator has `~/.local/bin/xs-rs` reporting `xs-rs 0.1.0 (protocol 4, git f8759509e268)`, the `xs-rs-xdo-1` tag (installed 2026-12-08). `apollo` has no xs-rs. | Install one pinned build on both hosts with `xs-rs --install apollo` (XDO-01). |
| Already available: push and pull over ssh, `--files-from` (local list), `-0`, `--progress=json` (with per-file `file` records), `--no-fallback`, `--rsync-path`, `-e`, ControlMaster reuse through ssh config, SIGINT/SIGTERM/SIGHUP → exit 20 with temporary files removed, XXH3-64 per data block, `--install HOST`, and `--version` with the git commit. | **xdo v1 can ship on the current CLI.** Each story below makes it safer or faster. Only XDO-01 and XDO-02 must land first. |

## How xdo calls xs-rs in v1

One batch is one process. Each batch holds the files of 4–32 task directories for one worker.

```sh
# push: coordinator staging → worker scratch
xs-rs -a --no-fallback --rsync-path=/home/sanjee/.local/bin/xs-rs \
      -e "ssh -F <xdo-private-ssh-config>" --progress=json -0 --files-from=<list> \
      <staging-root>/ apollo:<scratch>/in/

# pull: worker scratch → coordinator staging
xs-rs -a --no-fallback --rsync-path=/home/sanjee/.local/bin/xs-rs \
      -e "ssh -F <xdo-private-ssh-config>" --progress=json -0 --files-from=<list> \
      apollo:<scratch>/out/ <staging-root>/incoming/
```

- `<list>` names **every file** individually, relative to the source root, NUL-separated. It never names a
  directory, so recursion rules for `--files-from` do not matter.
- The private ssh config sets `ControlPath` to xdo's master socket, `BatchMode yes`,
  `StrictHostKeyChecking yes` and `ServerAliveInterval 5`.
- The process runs in its own process group. xdo cancels it with SIGTERM, expecting exit 20 and no temporary files
  on either host.
- Success means exit 0. xdo then checks every file against the worker's manifest (size and xxh3-128). On exit 23
  or 24, xdo checks each task in the batch and retries only the tasks that are incomplete.

## Traffic shape xdo will generate

The traffic is many small, independent transfers. Latency matters more than throughput.

- A task is one chunk of about 12 pages, 0.2–3 MB each. Expect 60k–120k tasks for a large library, with one push
  and one pull per remote task, batched as above.
- 1–2 pushes and 1–2 pulls run concurrently per remote worker, into **different subdirectories of the same
  destination root** (`in/units/<u>/tasks/<t>/`).
- The link from the coordinator is 1 GbE. Encoding is the bottleneck, and each process's fixed cost (process
  start, ssh channel over the master, remote xs-rs start, HELLO, file-list exchange) is the overhead that adds up.
- Per-file ffmpeg jobs (xdo v1) push single files of 1–50 GB, where throughput matters again, and `--direct` may help.
- `xd` (xdo's distributed `fd -x`) pushes one input file per command into a mirror directory on the worker. It
  then pulls back an **arbitrary** list of new or changed files, whatever the command wrote. The lists are
  computed on the worker, so XDO-04.4 (a pull with a local `--files-from` list) and XDO-02's per-file `error`
  records matter here too.

## Release cuts

- **Needed before xdo v1:** XDO-01 (one pinned build on both hosts) and XDO-02 (machine-readable failures).
- **Needed before xdo runs over the whole library:** XDO-03 (overhead measured) and XDO-04 (signal and
  concurrency tests).
- **Makes xdo better:** XDO-05 (digest in file records, remote version in the stream).
- **Larger, for xdo v2:** XDO-06 (library and session), which builds on `--serve-fs` and F10.

Each story has an acceptance check. Story IDs are referenced from xdo's plan.

## XDO-01: One pinned xs-rs build on both hosts (before xdo v1)

- [x] **XDO-01.1: Pick and record the commit.** *Done 2026-12-08:* `main` = `f8759509`, tagged `xs-rs-xdo-1`
      (origin/main `f3344065` + `rs/p2`, K1, K3, K4 and `rs/usb-progress`; 313 workspace tests pass). Built with zig
      for glibc 2.31 and static zstd/xxhash rather than musl (no musl target installed); it needs only libc. Merge or rebase the `rs/*` work that should ship into `main`,
      then tag the commit xdo pins (for example `xs-rs-xdo-1`). A static build (`x86_64-unknown-linux-musl`)
      avoids glibc differences between CachyOS and Arch.
      *Acceptance:* `xs-rs --version` prints the tagged commit on both hosts, and the commit is not `-dirty`.
- [x] **XDO-01.2: Install on apollo.** *Done 2026-12-08:* apollo runs `xs-rs 0.1.0 (protocol 4, git
      f8759509e268)`, the same as freya. A push and a pull of a test tree (3 random files, a subdirectory, a
      symlink) with `--no-fallback` exited 0 and came back byte-identical. Both used post-quantum mlkem768x25519;
      the pull used aes128-gcm, because K1 learned from the push that both ends have AES.
      **The link:** apollo is **192.168.2.3**, on freya's onboard port `enp18s0` (NetworkManager profile
      "apollo direct": 192.168.2.2/24, no gateway). Its ed25519 key matches the known key for 192.168.1.115, but
      freya's `known_hosts` holds a different, stale key for 192.168.2.3. Until that entry is replaced, use
      `ssh -o HostKeyAlias=192.168.1.115 192.168.2.3` (also in `XSYNC_RSH`). "Wired connection 3" on the USB
      adapter also claims 192.168.2.2/24; that will clash when the adapter is back.
      **`--install` now keeps the exact build** (fixed on `xdo/v1`). The pin was installed through
      `XSYNC_RELEASE_DIR` with `--force`, because `--install` never sent a dynamically linked binary. It
      downloaded the GitHub `0.1.0` release instead, a different build, and its version check passed because
      the check ignored the git hash. Now `--install`:
      - sends the running binary when it needs only glibc's libraries and no symbol version newer than the
        remote's `getconf GNU_LIBC_VERSION`;
      - refuses, without `--force`, an upload whose `--version` line differs from the installer's;
      - does nothing when the remote already has this exact (clean) build.
      This was checked live on apollo: the zig build sent itself, and a build with zstd linked dynamically
      refused the GitHub release (exit 4) and left no temporary file.
      *Original note:* apollo was unreachable because freya's wired port had no IPv4 address. Run
      `xs-rs --install apollo` from the pinned build.
      *Acceptance:* `ssh apollo ~/.local/bin/xs-rs --version` matches the coordinator's. A push and a pull with
      `--no-fallback` succeed.
- [x] **XDO-01.3: Retire the stale copies.** *Done 2026-12-08:* both are read-only (`chmod -R a-w`), and each
      has a `STALE.md` saying where to build from and how to delete it (`chmod -R u+w DIR && rm -rf DIR`).
      No file in either is newer than its 2026-10-31 `SOURCE` note, and every file is already in git.
      Deleting them is left to the operator. Delete `~/Projects/xsyncv4-rs` and `~/Projects/xsyncv4-rs-iroh`,
      or mark them read-only with a note, after checking they hold nothing unmerged.

## XDO-02: Machine-readable failures in `--progress=json` (before xdo v1)

Today the JSON stream has `progress`, `complete` and a `file` record for each regular file sent. Failures go to
stderr as text, and the exit code is the worst one seen. xdo needs to know **which** files failed without parsing
stderr.

- [x] **XDO-02.1: Add an `error` record.** *Done 2026-12-08:* for each file or directory that fails on either side,
      `{"type":"error","path":…,"path_bytes_hex":…,"side":"sender"|"receiver","code":<rsync exit code>,"errno":<n|null>,"message":…}`.
      `path` is relative to the transfer's root, as `file` records give it. A remote end sends its records to
      the client as a new `F_MSG` kind (`RECORD`, 3), behind HELLO bit 53 (`ERROR_RECORDS`), which a client asks
      for only with `--progress=json`. With the same flag the client now also asks a pushing receiver for its
      events, so **pushes get `file` records too** (before, only pulls did).
      *Acceptance:* `tests/json_records.rs`, push and pull each: a file deleted after listing (24, errno 2), an
      unreadable file and a listed name that does not exist (23, errno 13 and 2). Each has an `error` record
      with the right path, and `complete`'s `exit_code` agrees. **Changed from the plan:** a read-only
      destination does not fail. The receiver makes a read-only directory writable while it writes (as rsync
      does). A write that fails is fatal (code 11, as rsync's "error in file IO"), so the test uses a write past
      `ulimit -f`: a `receiver` record for the file with code 11 and errno 27 (EFBIG).
- [x] **XDO-02.2: Make `complete` authoritative.** *Done 2026-12-08:* the `complete` record is written at the
      process's real exit, with the code it exits with. Before, it was written when the display stopped, with
      12 for any error, and never after a signal. It is now also written by the signal thread (`exit_code`
      20), after a lost connection, and when the connection never opened.
      *Acceptance:* `tests/json_records.rs`: SIGTERM during a push and during a pull (20), the "ssh" process
      killed during each (the client's own code, here 12), and `-e /bin/false`.
- [x] **XDO-02.3: Write the schema down.** *Done 2026-12-08:* [`docs/json.md`](docs/json.md) lists every record
      type and field. `tests/json_schema.rs` fails when a record has a field the page does not list, or lacks
      one it does. A unit test in `transport.rs` does the same for the `transport` object.

*Seen from xdo (2026-12-08):* `~/.local/bin/xs-rs` is still `xs-rs-xdo-1` (f8759509), which predates the
XDO-02 commit (745b6211): pushes there emit no `file` records, and failures no `error` records. xdo reads the
records from stderr, as `docs/json.md` says, and needs neither record kind (it checks every pulled file against
its manifest), so installing a build with XDO-02 is an improvement, not a blocker.

*Installed builds (2026-12-09):* apollo's `~/.local/bin/xs-rs` was replaced twice while benchmarking, with
`6bf4060f` at 03:20 and `53a2668f` at 03:40. Each time, the Dekai xdis run, which fingerprints that binary
against its baseline `f8759509` (`xs-rs-xdo-1`), stopped giving apollo tasks until the operator answered a
prompt. freya, the coordinator, still has `f8759509`. **The operator decides** which build both hosts run, and
when. Until then, nothing replaces `~/.local/bin/xs-rs` on apollo: test builds go under another name (such as
`~/.local/bin/xs-rs-dev`) passed with `--rsync-path`. Over the current pair `--require-same-version` would
refuse, and an `f8759509` client writes no `start` record and asks for no digests.

*Ported to xcalibur (2026-12-20):* the records are now the suite's events ([`docs/events.md`](../docs/events.md)):
`file` is `item` (with `-i`), `complete` is `done`, and `error` keeps its fields, with `exit_code` for the code. The
request is a bit in the protocol extension word (`ERROR_RECORDS`), not HELLO bit 53, which is now
`DIRECT_KEYS_V2`. A remote that forwards a record no longer prints it as well. A pulling client's own failed
write is said by the client, which can name the file. The tests are `xs/rs/xs-rs/tests/json_events.rs` and
`json_schema.rs`, which checks the events against the xs table of `docs/events.md`.

## XDO-03: Measure the cost of many small transfers (before full-library runs)

- [x] **XDO-03.1: Add a benchmark.** *Done 2026-12-09:* `benchmarks/xdo03/bench.py` runs 1,000 transfers of one
      12-file, 10 MB task in each direction, freya ↔ apollo, in configurations a–d. It stamps each
      `--progress=json` record as it arrives, which splits a transfer into connect (process start, ssh channel,
      remote start, HELLO), list, data and exit. Probes split connect further. Results and method:
      [`benchmarks.md`](benchmarks.md#2026-12-09-xdo-03-the-cost-of-many-small-transfers), with raw rows in
      `benchmarks/results/xdo03/`.
      **Result:** configuration (b) has a p50 of 81–82 ms per transfer (p95 142 ms), within the budget. A new
      ssh login adds about 135 ms. Four at once doubles throughput, to 22–25 transfers/s. The fixed cost over
      the master is about 35 ms; the rest is the data. Both hosts were busy (loads of 20–60), and the link was
      10G rather than xdo's 1 GbE.
      **Found:** every run with progress on waited for the progress thread's next 60 ms tick before exiting.
      Fixed in `53a2668f`: a local task copy went from 67 to 30 ms at p50.
- **Budget:** xdo needs p50 below 150 ms per transfer in configuration (b), which keeps overhead under 1% of a
  20–40 s task. If (b) misses that budget, XDO-06 moves into xdo's v1 scope, or xdo raises its batch size and
  accepts the added latency.
- **Outcome (2026-12-09):** (b) is within budget, so XDO-06 stays in xdo v2.

## XDO-04: Signal and concurrency behavior xdo relies on (tests, before full-library runs)

All four are in `rs/xs-rs/tests/supervised.rs`. Each "remote" is this machine through `fakessh`, so both hosts'
files and processes are visible to the test. *Done 2026-12-09*, with no change to xs-rs needed.

- [x] **XDO-04.1: SIGTERM under a supervisor.** The test starts xs-rs with `setsid` and no terminal, during a push
      and during a pull of 32 directories (1 MB and a small file each, at `--bwlimit=4000`). It sends SIGTERM
      once at least 3 files have arrived and checks: exit 20 within 3 s, the remote xs-rs gone within 3 s, no
      temporary files at the destination, and every completed file intact.
- [x] **XDO-04.2: SIGKILL of the client.** The test kills the client with SIGKILL during a pull. The remote
      sender exits within 10 s, and rerunning the same pull exits 0 with a correct tree.
      **Finding:** a killed receiver cannot remove its temporary files, so the files it was writing stay as
      `.NAME.XXXXXX`. The rerun neither needs nor removes them. xs-rs does not sweep them on the next run,
      because that pattern can match a user's own dotfiles. xdo should delete `.*.??????` files in its own
      staging and scratch trees after a killed transfer. The test allows only such names.
- [x] **XDO-04.3: Concurrent transfers into one root.** Four pushes run at once into `in/units/<u>/tasks/<t>/`
      of one destination root, so all four create `in/units/<u>/`. Over 200 repetitions: no failures (no
      `EEXIST`) and every tree is correct.
- [x] **XDO-04.4: Pull with a local list file.** `-0 --files-from=<local file>` with a remote source works.
      The test's names contain spaces, a newline and a non-UTF-8 byte. Where the file system refuses
      non-UTF-8 names (ZFS with `utf8only`, `EILSEQ`), the test drops that name.
      **Found while benchmarking (2026-12-08):** such a pull was quadratic in the list's length (names ×
      directories). 198,202 names did not finish in 8.5 hours. Fixed in `3415c0be`; the same pull now takes 71 s.
      See [`benchmarks.md`](benchmarks.md).

## XDO-05: Small additions that save xdo work

- [x] **XDO-05.1: Whole-file digest in `file` records.** *Done 2026-12-09:* each `file` record has
      `"xxh3_128"`, 32 hex digits as `xxh128sum` prints them. The receiver computes it over the file it
      wrote, before the rename that publishes it: a small file from memory, and a larger one by reading the
      finished temporary file back. A delta reuses the sum the receiver already checks it against. A remote
      receiver sends it in its OUTPUT events, behind HELLO bit 54 (`FILE_DIGESTS`), which a client asks for
      only with `--progress=json`. It is null in a dry run and from an older remote.
      *Acceptance:* `tests/json_records.rs`, push and pull: an empty, a 1 KB, a 300 KB and a 40 MB file
      (sent in ranges with `-j4`) each match `xxh128sum`, then a delta of the 40 MB file, then null in a dry run.
      **Found:** a `file` record's `bytes` is the whole size for a delta too. `docs/json.md` now says so;
      the saving shows in `complete`'s `wire_bytes`.
- [x] **XDO-05.2: The remote's version in the stream.** *Done 2026-12-09:* once the far end has answered, a
      `--progress=json` run writes
      `{"type":"start","host":…,"local_version":…,"remote_version":…,"protocol":4,"features":[…]}` before any
      other record. The server's HELLO answer ends with its `--version` line behind HELLO bit 55
      (`BUILD_VERSION`), which every client asks for. `remote_version` is null from an older remote. Feature
      names come from a table in xs-wire that a test keeps in step with the bits.
      *Acceptance:* `tests/remote_build.rs`, push and pull, against another build. The other build is this
      binary with its git hash patched to other hex digits, so its `--version` really differs. Both lines show.
- [x] **XDO-05.3: Refuse a different remote build.** *Done 2026-12-09:* `--require-same-version` (the remote's
      `--version` line equals this one's) and `--require-version=COMMIT` (7 or more hex digits of a clean
      build's hash, or the whole `git` field, such as `745b6211719b-dirty`). Either is checked right after
      HELLO. On a mismatch, or a remote too old to say, xs-rs exits 15, which rsync does not use. Either option
      turns off the rsync fallback.
      *Acceptance:* `tests/remote_build.rs`: both options against the other build exit 15 and leave no
      destination, push and pull. Against the same build both pass. Unit tests cover the matching rules.

*Ported to xcalibur (2026-12-20):* bits 53 to 55 are taken there, so XDO-05 uses one protocol extension bit
(62, `EXTENDED`). The server's HELLO answer ends with its extension word and its `--version` line, and the client
sends the extensions it wants (`ERROR_RECORDS`, `FILE_DIGESTS`) in an `EXTENDED_CONFIG` frame (74); each side
uses the intersection, and later extensions take more bits of the word. The digest is the suite's `item` event's
`xxh3_128`. A delta's digest is read back from the finished file: the block sums are seeded per transfer
(`DELTA_SEED`), so they cannot be reused. The `start` event has `local_version`, `remote_version` and
`protocol`, with no `host` or `features`. The tests are `json_events.rs` and `remote_build.rs`; XDO-04's are
`supervised.rs`, all in `xs/rs/xs-rs/tests`.

## XDO-06: xs-rs as a library with a long-lived session (xdo v2, or v1 if XDO-03 misses its budget)

Many small transfers over one ssh connection and one remote server is the same need as `--serve-fs`
(`mount/serve-fs`) and F10 (a long-running server). Design them together.

- [ ] **XDO-06.1: Expose a library crate.** Add a `[lib]` to `xs-rs`, or a new `xs-client` crate, with
      `Session::connect(remote)` and `session.push(files, dst)` / `session.pull(files, dst)`. Each call returns a
      stream of typed events (the same records as XDO-02 and XDO-05) and a result. This needs process-global state
      removed or made per-session: the signal thread that calls `_exit`, the global error code, the temp-file
      registry and the progress UI. Embedding apps install their own signal handling.
      *Acceptance:* a library test runs 1,000 transfers in one session with p50 at least 5× lower than
      XDO-03 (b). The CLI is rebuilt on the library with no behavior change (the existing tests pass).
- [ ] **XDO-06.2: Cancel per transfer.** Cancelling one transfer (dropping its handle, or calling `cancel()`)
      removes its temporary files on both sides and leaves the session and other transfers running. A lost
      connection fails every active transfer and ends the session.
      *Acceptance:* fault tests for each.

## Non-goals

- xs-rs does not schedule, queue or retry xdo's work.
- xs-rs does not run remote commands. xdo starts its own workers over ssh.
- No new daemon for xdo's sake. XDO-06 reuses whatever `--serve-fs` and F10 settle on.
- The C++ `xs` and its `--app` protocol are not used.

## Implementation order

1. XDO-01: nothing can be tested without one pinned build on both hosts.
2. XDO-02: xdo's transport needs per-file failure records.
3. XDO-03.1: measures the cost and decides whether XDO-06 moves earlier.
4. XDO-04: tests that pin down the behavior xdo depends on.
5. XDO-05, in any order.
6. XDO-06, with the `--serve-fs` and F10 design.

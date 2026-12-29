# xcalibur — plan

xcalibur is a suite of system utilities in the spirit of coreutils: many small, sharp programs that
build to separate binaries, share one set of engines, and behave the same way. Each keeps a familiar
command line (rsync's, tar's, `fd -x`'s) in front of a new engine that is parallel, safe by default
and honest about its progress.

> **For agents.** This file is the single source of truth for the suite: what belongs in it, how the
> repository is organized, the conventions every tool follows, and the order of work. Each project
> keeps its own `plan.md` for its internals; this file links to them and never repeats them. Work
> the milestone marked current in §8. Stories use the form *As a user, I want …, so that …*,
> followed by acceptance criteria (AC). Sizes: **S** (days), **M** (a few weeks), **L** (a month or
> more). Priorities: **P0** (blocks other work), **P1** (next), **P2** (after that), **P3** (someday).

---

## 0. Map

| What | Where |
|---|---|
| This plan | `plan.md` |
| Front page | `README.md` |
| Suite logo | `assets/xcalibur-logo-light.png`, `assets/xcalibur-logo-dark.png`, source `assets/xcalibur-logo.jpg` |
| xs (rsync work-alike) | `xs/` — `README.md`, [`backlog.md`](xs/backlog.md), `plan-xdo.md`; the Rust engine in `xs/rs/` (`README.md`, `HANDOFF.md`); old backlogs in `docs/legacy/xs/` |
| xc, xct (archiver, GNU tar port) | `xc/` — [`backlog.md`](xc/backlog.md), `plan.md`, `plan-library.md`; old backlogs in `docs/legacy/xc/` |
| xdis, xd (distributed batch runner) | `tools/xdis/` — `plan.md`, `backlog-parallel.md`, `backlog-ffmpeg.md`, `plan-windows.md` |
| xv (remote desktop) | `tools/xv/` — `plan.md`, `backlog*.md` |
| xsh (per-machine daemon, ssh-free transport and remote shell) | `tools/xsh/` — `backlog-daemon.md` |
| xdu (disk usage in the terminal) | `tools/xdu/` — `README.md`; stories in E5 below |
| xon (fleet command runner) | `tools/xon/` — `README.md`; stories in E6.3 below |
| xsum (tree checksums and signatures) | `tools/xsum/` — `README.md`; stories in E6.4 below |
| xt (timer and watcher) | `tools/xt/` — `README.md`; stories in E4 below |
| xtop (resource monitor) | `tools/xtop/` — `plan.md`, `backlog.md` |
| xdisk, xxdisk (drive and pool health: a command and a desktop app; planned) | `tools/xdisk/` — `plan.md` |
| xnet (network monitor and link diagnostics) | `tools/xnet/` — [plan.md](tools/xnet/plan.md), E14 in `backlog-utilities.md` |
| xlog, xwho (proposed system utilities) and xtop's disk drilldown | `backlog-utilities.md` |
| xxplorer (file manager) | `xxplorer/` — [`backlog.md`](xxplorer/backlog.md), `plan.md`, `plan-ncdu.md` (xxdu), `plan-extract.md`, `plan-imager.md`, `docs/` |
| xxtract (archive manager) | `apps/xxtract/` — `plan.md` |
| xxbackup (backup system) | `apps/xxbackup/` — `plan.md`, `design/` |
| xxv (desktop app for xv; planned) | `apps/xxv/` — [`plan.md`](apps/xxv/plan.md), `design/`; earlier reasoning in [backlog-xv.md](backlog-xv.md) |
| Pre-monorepo repositories, with full history, branches and worktrees | `~/Projects/.pre-xcalibur/<name>` on the owner's machine (§3.2) |

---

## 1. What xcalibur is

### 1.1 Principles

1. **A familiar front, a new engine.** Where a classic tool exists, accept its command line: `xs`
   takes rsync's options, `xct` takes GNU tar's, `xd` takes `fd -x`'s. Unsupported options fall back
   to the real tool or fail clearly; they are never silently ignored.
2. **Safe by default.** Nothing is half-written under its real name. Extraction stays inside its
   destination. Destructive operations are undoable (trash) or confirmed. Device writes refuse
   system disks.
3. **Honest progress.** Progress counts real payload bytes, never reaches 100% early, and is
   available as a live display or as machine-readable JSON.
4. **Engines are libraries.** Every engine is a headless, tested library crate. Command-line tools
   and desktop apps are thin layers over it. No engine depends on a UI.
5. **Your machines, ssh or xsh.** Multi-machine features reach other hosts over ssh, or over
   [xsh](tools/xsh/backlog-daemon.md), the suite's own daemon and post-quantum transport. Every tool
   keeps working over plain ssh with no daemon, no open port and no cloud account. xsh is
   recommended but never required, and peer-to-peer (iroh) stays an option, not a requirement.
6. **Linux first, macOS second.** Linux x86-64 is the reference platform. macOS is supported where
   a project already supports it (xs, xdis, xv, xtop). Windows is per-project and optional.

### 1.2 Non-goals

- Replacing every coreutil. A tool joins the suite only if it brings a real engine advantage
  (parallelism, safety, multi-machine, a live view), not a renamed `ls`.
- A plugin system. Tools compose through the command line and the JSON event stream (§5.2).
- A hosted service. Nothing in the suite requires a server the owner does not run.

---

## 2. Naming

### 2.1 Rules

| Prefix | Means | Examples |
|---|---|---|
| `x` + 1–4 letters | A command-line or terminal tool | `xs`, `xc`, `xct`, `xd`, `xt`, `xq`, `xdu`, `xtop` |
| `xx` + word | A desktop (GPUI) app | `xxplorer`, `xxtract`, `xxbackup`, `xxdu`, `xxv` |
| `x-` + word | A shared library crate, never a binary | `x-term`, `x-hosts`, `x-time` |
| `<tool>-core`, `<tool>-<part>` | An engine crate owned by one tool | `xc-core`, `xs-wire`, `xdis-ledger`, `xx-du` |

A new name is checked against the Arch and Debian package indexes and Homebrew before it is used.
A name that collides with a binary installed by default on a major distribution is rejected.

### 2.2 Decisions and open renames

| Today | Decision | Why | Story |
|---|---|---|---|
| Folder `xdo`, binary `xdis`, helper `xd` | Folder becomes `xdis/`. The name `xdo` is retired. | Arch ships `extra/xdo` (an X11 window tool). One name per project. | MONO-6 |
| Folder `xsyncv4`, binaries `xs` (C++) and `xs-rs` (Rust) | Folder becomes `xs/`. The Rust port becomes the only `xs`. | The C++ `xs` is deprecated; the version suffix leaks into paths. | MONO-6, MONO-7 |
| GitHub repo `xc` / product name "xcompress" | Keep `xc` as the binary and folder; "xcompress" survives only as the long name. | — | — |
| `xv` | Keep. | The 1990s XV image viewer is obscure and not packaged by default. | — |
| Proposed `xw` (watch) | Not a separate binary: it is part of `xt` (§6, E4). | Owner's decision, 2026-12-09. | — |
| Proposed `xget`, `xdd` | Not separate binaries: they are part of `xs` (§6, E3). | Owner's decision, 2026-12-09. | — |

---

## 3. Repository

### 3.1 Today (2026-12-09)

Each project was imported as a **snapshot of its working tree**, uncommitted work included, one
commit per project. Since E0, every Rust crate is a member of **one Cargo workspace** at the root,
with one `Cargo.lock`, one `target/` and one toolchain (Rust 1.100.1, `rust-toolchain.toml`). The
C++ `xs` is still a CMake project in `xs/`.

```
xcalibur/
  Cargo.toml   the workspace: members, [workspace.dependencies], profiles, [patch]
  Cargo.lock
  rust-toolchain.toml
  deny.toml    cargo-deny: licenses, advisories, sources
  .github/     CI (ci.yml) and xs's C++ workflows (xs-*.yml)
  assets/      suite logo
  docs/        migration.md (MONO-9)
  plan.md      this file
  README.md
  xs/          xs: docs, benchmarks and the rsync comparison (tests/difftest.py)
    rs/        the Rust engine: xs-wire, xs-engine, xs (the program, in xs-rs/), xs-browse,
               xs-helper, xs-blast (from xsyncv4 origin/main at f8759509, MONO-1)
  legacy/
    xs-cpp/    the retired C++ xs, its tests, tools and site (MONO-7), deleted after one release
  xc/          xc, xct, xc-core
  xdis/        xdis, xd and the xdis-* crates
  xv/          xv and its crates
  xon/         xon, run a command on many hosts
  xsum/        xsum, tree checksums and signatures
  xt/          xt, the timer and watcher
  xtop/        xtop
  xxplorer/    xxplorer and its 15 headless xx-* crates
  xxtract/     xxtract
  xxbackup/    engine, CLI, daemon and desktop app
```

On the owner's machine, `~/Projects/<name>` is a symlink to `~/Projects/xcalibur/<name>`, so every
absolute path in the per-project plans keeps working, and sibling paths such as `../xc` resolve the
same from either side.

### 3.2 What the snapshot left behind

The exception is `xs/rs/`: xsyncv4's checked-out branch (`docs/readme-overhaul`, 219
commits behind `main`) had no `rs/`, so it was added afterward from `origin/main` at `f8759509`,
the commit the installed `xs-rs` on the coordinator was built from (MONO-1).

The originals were moved, not deleted, to `~/Projects/.pre-xcalibur/<name>`. Their git worktrees
were repaired to point at the new location. They hold:

- **All history.** The snapshot commits carry no history. The public histories of xc, xdis, xv and
  xsyncv4 also remain on GitHub (`s4njee/xc`, `s4njee/xdis`, `s4njee/xv`, `s4njee/xsyncv4`).
  xxplorer's history is in the private `s4njee/xxplorer`.
- **Unmerged branches and their worktrees**, among them xsyncv4's `rs/p2 → rs/ssh-cipher →
  rs/ssh-transport → rs/require-pq` stack, `rs/usb-progress`, `xdo/v1`, `features/f1-zfs-journal`,
  `mount/serve-fs` and the `codex/*` branches; xc's `seekable-tar-zst` (the snapshot is of this
  branch); xxplorer's `codex/windows-port`.
- **One untracked file too large for GitHub:**
  `.pre-xcalibur/xsyncv4/benchmarks/results/lab/E3g-output/20261014T220728Z-E3g-output/samples.jsonl` (142 MB).

MONO-9 decides, branch by branch, what is ported and when `.pre-xcalibur` can be archived.

### 3.3 Layout (since 2026-12-22)

The three main apps sit at the top; everything else is grouped by kind.

```
xcalibur/
  Cargo.toml            one workspace, one Cargo.lock, one target/
  rust-toolchain.toml   one pinned toolchain; each crate keeps its own rust-version (MSRV)
  xs/  xc/  xxplorer/   the main apps, each with its crates, docs, backlogs and plans
  apps/                 the other desktop apps: xxtract, xxbackup, xview, xxv (plan only)
  tools/                the other tools: xdis, xdis2, xdisk, xdu, xnet, xon, xq, xsend, xsh, xsum,
                        xt, xtop, xv
  crates/
    common/   x-term, x-hosts, x-time, x-config, x-docs, x-link, x-process, x-sockets,
              x-block
    gui/      blackbird (theme, client-side decorations, shared widgets)
    xcalibur/ the optional binary that holds the command-line tools
  legacy/xs-cpp/        the retired C++ xs, deleted one release after MONO-7
  docs/  man/  completions/
```

This replaces the earlier target of `crates/engine`, `crates/common`, `crates/cli` and
`crates/gui`. Text written before 2026-12-22 names the folders without `apps/` or `tools/`. Below,
an engine is a project's headless crate, and a GUI is `crates/gui/` or a desktop app.

**Dependency rule.** Engines depend only on engines and `crates/common/`. `crates/common/`
depends on nothing else in the suite. Command-line tools may not depend on GPUI or mkit. Only GUIs do.
CI enforces this with `cargo deny` bans or a small check of `cargo metadata`.

---

## 4. The suite at a glance

### 4.1 Tools that exist

| Tool | Folder | Works like | Language | State |
|---|---|---|---|---|
| `xs` | `xs/` | rsync | Rust, in `xs/rs/`; the C++ engine is retired (MONO-7) | 374/374 rsync parity cases (2026-12-20); carries xdis's and xsh's transfers |
| `xc` | `xc/` | tar + zip + 7z + unrar, one command | Rust | 0.1.0, 333 tests |
| `xct` | `xc/` | GNU tar 1.35 | Rust | preview, tested against GNU tar |
| `xdis` | `tools/xdis/` | GNU parallel across machines | Rust | in production (28,858-archive AVIF conversion) |
| `xd` | `tools/xdis/` | `fd -x`, distributed | Rust | working |
| `xv` | `tools/xv/` | remote desktop (Parsec, RustDesk) | Rust | early development |
| `xdu` | `tools/xdu/` | ncdu | Rust | E5 implemented |
| `xon` | `tools/xon/` | pssh, pdsh | Rust | XON-1 to XON-3 implemented |
| `xsum` | `tools/xsum/` | b3sum, hashdeep, tree comparison | Rust | XSUM-1 to XSUM-4 implemented |
| `xt` | `tools/xt/` | at, sleep, timeout, watch, entr | Rust | E4 implemented |
| `xtop` | `tools/xtop/` | btop | Rust | M1–M3 done |
| `xxplorer` | `xxplorer/` | Dolphin with a Finder look | Rust, GPUI | M6 current |
| `xxtract` | `apps/xxtract/` | Ark, 7-Zip, WinRAR | Rust, GPUI | M4 (desktop and polish) |
| `xxbackup` | `apps/xxbackup/` | restic, borg | Rust, GPUI | M3 (daemon and desktop) |
| `xxv` | `apps/xxv/` | Remote desktop apps, as the window to `xv` | Rust, GPUI | plan and design |

### 4.2 Tools this plan adds

| Tool | Works like | Epic | Priority |
|---|---|---|---|
| `xs https://…` | aria2, wget (was `xget`) | E3 | P1 |
| `xs --write-devices` | dd, Etcher (was `xdd`) | E3 | P1 |
| `xq` | pueue, a job queue | E6.1 | P2 (first multi-machine tool) |
| `xsend`, `xrecv` | LocalSend, magic-wormhole | E6.2 | P2 (second) |
| `xrm` | trash-cli | E7 | P3 |
| `xdisk` | smartctl, `zpool status` | E11 | P1 |
| `xwho` | lsof, ss, fuser | E13 | P1 |
| `xnet` | nethogs, iperf3, mtr | E14 | P2 |
| `xlog` | journalctl, lnav | E15 | P2 |
| `xxdu` | Filelight, WinDirStat | E8 | per `xxplorer/plan-ncdu.md` |

---

## 5. The suite contract

These rules are what make separate binaries feel like one suite. Every tool meets them before it
reaches 1.0. They are implemented once, in `common/`, and adopted by each tool (E2).

### 5.1 Command line

- `--help` is short and grouped; `man <tool>` is complete. Help text follows one template.
- `--version` prints `<tool> <semver> (<git short sha>[, protocol N])`, as xs-rs does today.
- `-q`/`--quiet`, `-v`/`--verbose`, `-n`/`--dry-run` mean the same thing everywhere.
- `--` ends options. Filenames are bytes, never assumed UTF-8.
- Shell completions for bash, zsh and fish ship with every tool, generated from the same clap
  definitions as `--help`.

### 5.2 Progress and events

- `--progress=auto|always|never|json`. `auto` draws a live display on a TTY and nothing otherwise.
- `json` writes NDJSON events to stderr (stdout when `--progress=json` is the only output) using one
  schema shared by the whole suite: `start`, `item`, `progress`, `warning`, `error`, `question`,
  `done`, each with `tool`, `version`, `ts`, and a stable `job` id. xs's and xc's existing JSON
  events are the two inputs to this schema.
- The live display uses one look: crimson (`#DC143C`) bar while running, green when done, the same
  rate and ETA formatting, and the same narrow-terminal fallbacks.
- `NO_COLOR` and `--color=auto|always|never` are respected everywhere.

### 5.3 Exit codes

| Code | Meaning |
|---|---|
| 0 | Success |
| 1 | Completed with some items failed (details in the error events) |
| 2 | Usage error |
| 3 | Refused for safety (would overwrite, outside destination, system disk) |
| 20 | Interrupted by a signal; temporary files removed |
| 64–78 | sysexits.h meanings where they apply |

Tools with an established compatible front (`xs`, `xct`) keep their classic tool's exit codes in
compatible mode and document the mapping.

Other departures (LLM-G9, 2026-12-26). They are documented, and scripts read them, so they stay:

- `xc` has its own stable codes 3 to 10, and exits with 130 when interrupted (`xc/docs/errors.md`).
- `xq`, `xt`, `xon`, `xsh` and `xcalibur` pass on the code of the command that they ran. `xsh` uses 255 for its own
  failures, as ssh does, and `xt` 124 for a time limit, as `timeout` does.
- `xdis` uses 3 for "no usable worker", and `xxbackup` 3 for "some files could not be read", as restic does.
- `xv` has codes 2 to 10 for the ways in which a session can fail. `xtop` uses 1 for a wrong option.
- `xsum` uses 1 for "differs" as `diff` does, and the table's codes for errors.

`docs/llm/results.md` lists the codes of every tool, and `scripts/llm-docs.py` checks it against the man pages.

### 5.4 Configuration

- One directory: `$XDG_CONFIG_HOME/xcalibur/` (`~/.config/xcalibur/`). State goes to
  `$XDG_STATE_HOME/xcalibur/<tool>/`, caches to `$XDG_CACHE_HOME/xcalibur/<tool>/`.
- `hosts.toml` is the one list of the owner's machines, with groups, ssh options, slots and roles.
  xdis, xs, xv, xq, xon, xsend and xtop all read it (E1, `x-hosts`).
- Each tool's own settings live in `<tool>.toml` beside it. Environment variables are named
  `XCAL_<TOOL>_<SETTING>`; existing ones (`XS_XC`, `XS_XCT`) keep working.

---

## 6. Epics and stories

### E0 — Monorepo foundation · P0 · L

**Goal.** One repository that builds every tool with one command, with nothing fetched from a
sibling checkout.

**MONO-1 — Bring the Rust xs into xcalibur.** S · **Done 2026-12-09 11:15:28 CST**
*As a user, I want the maintained Rust `xs` in the monorepo, so that the suite's sync engine is not
missing from it.*
- AC: `xs/rs/` (crates `xs-wire`, `xs-rs`, `xs-helper`, `xs-blast`) is imported from xsyncv4's
  `origin/main` at a named commit, recorded in the commit message. ✔ `f8759509`.
- AC: `cargo build --release --locked` in `xs/rs/` succeeds. ✔ (22 s on the owner's machine).
- AC: the unmerged `rs/*` branches listed in §3.2 are tracked in MONO-9, not lost. ✔ they stay in
  `.pre-xcalibur/xsyncv4`.
- Finding: `xs-rs --version` stamps the git commit of the repository it is built in, so a build
  from xcalibur reports an xcalibur commit (`git f029a8f…`), not `f8759509`. xdis compares versions
  across hosts and would flag the difference. Do not reinstall xs-rs from xcalibur on one host
  during an xdis run; install it on every host together. MONO-10 fixes the stamp.
- Finding: the test suite is flaky under full parallel load. In three runs inside xcalibur, one
  passed completely and two each failed a different single test
  (`the_log_reads_as_rsyncs_in_every_direction`, `a_write_error_on_the_receiving_host_ends_the_copy`),
  each of which passes when run alone. MONO-11 tracks it.

**MONO-10 — A version stamp that survives the move.** S · **Done 2026-12-09 12:31:47 CST**
*As a user, I want `xs-rs --version` to name the xs source it was built from, so that xdis's
cross-host version check means the same thing inside and outside the monorepo.*
- AC: the stamp is the latest commit that touched `xs/rs/` (`git log -1 --format=%h -- .`),
  plus `-dirty` when that folder has uncommitted changes.
- AC: xdis compares the protocol version and this stamp, and documents both.
- Done: `xs/rs/xs-rs/build.rs` stamps `git log -1 -- xs/rs` (`XS_RS_GIT_HASH` still overrides it);
  `xdis/docs/hosts.md` says what the check compares and that an xsyncv4 build stamps differently.

**MONO-11 — Deflake the xs-rs tests.** S · **Done 2026-12-09 12:31:47 CST**
*As a user, I want the xs-rs suite to pass every time, so that CI failures mean real bugs.*
- AC: 20 consecutive full runs pass on the owner's machine with default test parallelism.
- AC: tests that need exclusive resources (ports, timing, fixed paths) say so and are serialized.
- Done: 20 consecutive release-mode runs of the whole suite passed, under competing build load,
  and left no fixtures in `/tmp`. The causes were:
  - A `--direct` push printed the sender's own "Connection reset by peer" after the receiver's
    error. The sender now holds a reset or broken data stream, as it already held a stopped control
    writer, and prints it only if the receiver says nothing (`transfer/sender.rs`).
  - The log-file test failed whenever it crossed a second boundary, because writing a file moved
    the destination folder's mtime. The test now restores that mtime.
  - The I/O-error test leaked a mode-0 `locked` directory, copied to the destination, on every run
    (506 left in `/tmp`). A drop guard now restores the permissions and removes the fixture, even
    when an assertion fails.
- Also found: run on a ZFS `TMPDIR` (non-UTF-8 names refused) or with the fixtures and a full
  build in one tmpfs, the suites fail for reasons that are not bugs. Keep `TMPDIR` on a tmpfs
  with room to spare.

**MONO-2 — One Cargo workspace.** L · **Done 2026-12-09 12:31:41 CST**
*As a user, I want `cargo build` at the root to build every tool, so that dependencies are compiled
once and versions cannot drift between projects.*
- AC: the root `Cargo.toml` lists every crate; per-project `[workspace]` tables are gone.
- AC: one `[workspace.dependencies]` table. Where projects pinned different versions of the same
  crate, the newer one wins unless a test fails; exceptions are commented.
- AC: the GPUI family (`gpui-pre`, `gpui-pre-platform`) and mkit are pinned once.
- AC: projects are moved in this order, each a separate commit that builds and passes its tests:
  xc → xs-rs → xdis → xtop → xv → xxtract → xxplorer.
- AC: each project folder gains a `justfile` whose `build`, `test` and `run` recipes pass `-p` for
  that project's crates, so `cd ~/Projects/xc && just build` builds only xc.
- Done, with these differences from the ACs:
  - All projects moved in one commit, not one per project: a crate cannot leave its project's
    workspace without the root workspace existing, so the intermediate states did not build.
  - The owner asked on the same day for Rust 1.100 and one version of every dependency. The
    toolchain is pinned to 1.100.1 at the root, every crate says `rust-version = "1.100"`, and each
    dependency has one version (the newest any project used, so ratatui 0.30, toml 1, zip 9).
    Exact pins were relaxed except where a crate needs an exact
    version (GPUI, iroh, noq, rustls, aws-lc-rs, raptorq, socket2, ring).
  - mkit is pinned to its `main` (`7843ec5`), which merged the PRs xxplorer had stacked locally.
  - xxplorer's patched `gpui-pre-linux` and `gpui-pre-windows` are committed in `xxplorer/vendor/` and
    patched in from the root `Cargo.toml`, as xs-rs's `netwatch` is, so CI builds what runs here.
  - Not in a plain `cargo build` (`default-members`): `xs-helper` (iroh), the spikes, `xsv5-noop`,
    and `xv`/`xv-server`, which cannot build in the same graph as GPUI yet (MONO-12).
  - Lints stay per crate (`[lints]` copied from each project), so xc and xv still deny warnings and
    the projects that had no CI do not.
  - `just` is not installed on the owner's machine; the justfiles are untested.

**MONO-3 — Retire the fetch scripts.** M · **Done 2026-12-09 12:31:41 CST**
*As a user, I want sibling crates referenced by path, so that no build depends on a snapshot
checked out into `third_party/`.*
- AC: `xxtract/scripts/fetch-xc.sh` and `fetch-xxplorer.sh` are removed; `xc-core` and the ported
  xxplorer code come from the workspace.
- AC: xxbackup's planned `fetch-xc.sh`, `fetch-xs.sh` and `fetch-xxplorer.sh` are never written;
  its plan is updated to use workspace paths.
- AC: `fetch-mkit.sh` stays (mkit is an external repository) and is shared at the root.
- Done: the fetch-xc and fetch-xxplorer scripts are gone, and xxtract and xxbackup's plans use
  `../xc`, `../xs` and `../xxplorer`. The builds need no `fetch-mkit.sh` any more (mkit comes from its
  git pin), so its two copies stay in xxplorer and xxtract only for working on mkit locally.

**MONO-4 — One CI.** M · **Done 2026-12-09 16:25:02 CST**
*As a user, I want CI at the root that builds and tests only what changed, so that the monorepo is
not slower to work in than the separate repositories were.*
- AC: the per-project `.github/workflows` move to the root with path filters.
- AC: a change to an `engine/` or `common/` crate runs the tests of everything that depends on it.
- AC: xs's nightly build and performance gate keep working.
- AC: the README's CI badge points at the root workflow.
- Done:
  - `.github/workflows/ci.yml`: a `changes` job runs `.github/scripts/changed-projects.py`, which picks
    the projects a push touches plus their path dependents (xc → xxtract) and everything on a
    change to `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml` or `.github/`. Each project then runs
    fmt (not for xdis and xs-rs, never rustfmt-clean: formatting them waits until their open
    branches land), clippy (denying warnings for xc and xxtract, as their own CI did), build, test and a
    `--version` smoke test. One `cargo deny` job covers the workspace with the root `deny.toml`.
  - xs's nightly, performance gate and app-helper workflows are `xs-*.yml` at the root, running in
    `xs/`. The nightly now builds `main` (the newest commit touching `xs/`) and publishes the
    `xs-nightly` prerelease. The gate fetches its pinned reference commit from xsyncv4, whose history
    xcalibur does not carry.
  - Tools pinned where the runner's differ from the developers': libarchive 3.8 (archive and GUI
    jobs), 7-Zip 26 (GUI job), and plain GNU tar 1.35 (xc job), the oracle `xct` is checked
    against: Ubuntu's 1.35 carries security patches (CVE-2025-45582, CVE-2026-5704) that change
    absolute names, `--one-top-level` and directory entries. `xct` gives the safe result for both
    faults and otherwise keeps to plain 1.35 (2026-12-24, XC-N4; `xc/docs/restore-policies.md`).
  - Not carried over: xs's `experimental.yml` (the lab's auto-merge branch, MONO-9 decides it), xc's
    semver check (it needs `v*` release tags), xv's macOS and Windows matrix (xv is out of CI until
    MONO-12).

**MONO-5 — One license.** S · **Done 2026-12-09 11:20:08 CST**
*As a user, I want one license for the suite, so that contributors and packagers know the terms.*
- AC: a decision in §9 between MIT and MIT OR Apache-2.0 (today: xc, xdis and xs-rs MIT, xv MIT
  OR Apache-2.0, xxplorer Apache-2.0; the C++ xs, xtop and xxtract unstated).
- AC: `LICENSE` files at the root; every crate's `license` field matches.
- Done: MIT OR Apache-2.0 (owner's choice); `LICENSE-MIT` and `LICENSE-APACHE` at the root, every
  crate's `license` says so, and the project READMEs point at them.

**MONO-6 — Renames.** S · **Done 2026-12-09 11:18:29 CST**
*As a user, I want folders and binaries to share one name, so that I never have to remember which
repo builds which program.*
- AC: `xdo/` → `xdis/` and `xsyncv4/` → `xs/`, with `~/Projects/xdo` and `~/Projects/xsyncv4` kept
  as symlinks during a transition.
- AC: no code, script, systemd unit or doc refers to the old folder names, except changelogs.
- Done: folders renamed, references updated (xdis's systemd unit included), and
  `~/Projects/xdo` and `~/Projects/xsyncv4` point at the new folders.

**MONO-7 — Retire the C++ xs.** M · **Done 2026-12-20, but for deleting `legacy/`; not committed**
*As a user, I want one `xs`, so that there is one engine to maintain and benchmark.*
- AC: the C++ sources move to `legacy/xs-cpp/` once xs-rs passes the same 231 parity scenarios.
- AC: the benchmark harness compares xs-rs against rsync and the last C++ release.
- AC: after one release with both, `legacy/` is deleted; it remains in history.
- Done: the parity gate holds: all 374 difftest cases (the 231, grown) pass against rsync 3.5.2.
  The C++ sources, CMake files, tests, tools, site, zsh completion, reference manual and app
  protocol are in `legacy/xs-cpp/`, which still builds (`third_party` links to `xs/third_party`).
  Its three workflows (nightly, performance gate, app helper) are in `legacy/xs-cpp/workflows/` and
  no longer run. `xs/README.md` now describes the Rust engine.
- Done: one `xs`. The package and binary are `xs` (folder `xs/rs/xs-rs/` unchanged), as are its
  messages, `--version`, man page, completions, JSON `tool` name, CI, the justfile, `xsh cp`,
  xxplorer's copies and the multicall tool. Kept for compatibility: the release assets
  (`xs-rs-linux-amd64` …) and their `SHA256SUMS` header, the `XS_RS_*` variables and
  `~/.cache/xs-rs/`; the multicall binary still answers to `xs-rs`. The remote lookup tries `xs-rs`
  before `xs` (an `xs` alone may be the C++ one), and `xs --install` writes `~/.local/bin/xs`, links
  `~/.local/bin/xs-rs` to it, and replaces a C++ `xs` there without `--force`. Version parsers
  accept `xs` and `xs-rs`. xdis's and xdis2's `xs_rs_path` setting, `--xs-rs` flag and
  `~/.local/bin/xs-rs` default are unchanged: the link keeps them working.
- Done: the lab builds the Rust engine by default and whichever package name a commit has; its C++
  arm is the last C++ release, commit `7a8a0ff6`, and later commits are refused for it.
- Decided by the owner (2026-12-20): the file manager contract (`xs --app`) and the SFTP plan built on
  it (SF-*) are retired, not ported: xxplorer browses through its own SFTP client and `xs --browse`.
  C++ performance and feature work stops.
- Left: delete `legacy/` after the next release, with `icu4c` from `xs/third_party`.

**MONO-8 — Repository hygiene.** S · **Done 2026-12-09 12:31:21 CST**
*As a user, I want a lean checkout, so that cloning the suite is fast.*
- AC: generated output (`xs/sites/xsync/dist/`, 3,784 benchmark result files) moves to a
  `benchmarks` branch, GitHub Releases or Git LFS; the decision is recorded in §9.
- AC: no file over 10 MB in the main tree.
- Done: the results (3,434 files) and the built site (84 files) are on the orphan `bench-data`
  branch at the same paths, and ignored on `main`. To get them back in a checkout:
  `git restore --source=bench-data --worktree -- xs/benchmarks/results xs/sites/xsync/dist`.
  They remain in `main`'s first commits, so a clone is no smaller until history is rewritten,
  which needs a force push and is the owner's call.

**MONO-9 — Land or close in-flight work.** M · **table written, decisions open**
*As a user, I want every branch left in `.pre-xcalibur` either ported or closed, so that no work is
stranded in an archive I will forget about.*
- AC: a table in `docs/migration.md` lists each branch and worktree from §3.2 with a decision:
  port (as a patch series onto xcalibur), keep in the old repo, or drop.
- AC: once every row is decided and ported branches are merged, `.pre-xcalibur` is archived
  (tarred to backup storage) and the old GitHub repositories are archived with a pointer to
  xcalibur.
- Progress: `docs/migration.md` lists 24 open branches with a proposed decision each, plus 37
  merged branches to delete. Each row waits on the owner's decision.

**MONO-12 — xv in the workspace graph.** M
*As a user, I want xv to build with everything else, so that `cargo build` at the root covers it.*
- Status (2026-12-23): the pin is Streetlight `master` commit 957b4a4, and CI checks xv on Linux
  and macOS. The commits after it need Streetlight to move from rusqlite 0.37 to this workspace's
  0.41 first: Cargo links one SQLite. The ashpd and spake2 criteria below are open.
- Today xv builds only with `-p xv`:
  - `streetlight-host` turns on ashpd's `tokio` backend and GPUI its `async-io` backend; ashpd
    refuses both in one build, which feature unification makes the case whenever xv and a GUI
    crate are built together.
- AC: the Streetlight changes are on its `master`, and the root pin moves to that commit.
- AC: Streetlight uses ashpd's `async-io` backend (or none), so xv is back in `default-members` and in CI.
- AC: Streetlight's spake2 moves to curve25519-dalek 5.1 (RUSTSEC-2026-0620), and its ignore
  in `deny.toml` is removed.
- AC: the chrono advisory (RUSTSEC-2026-0543, through GPUI) is ignored in `deny.toml` until
  `gpui-pre` drops chrono.

**MONO-13 — mkit's exact serde_json pin.** S
*As a user, I want serde_json free to update, so that security fixes reach every tool.*
- Today mkit pins `serde_json = "=1.0.151"`, which holds the whole workspace there, below the fixes
  for RUSTSEC-2026-0649, -0650 and -0659 (in 1.0.156 and 1.0.157).
- AC: mkit relaxes the pin to `"1"`, xcalibur moves to that mkit commit, and serde_json resolves to
  1.0.157 or newer.
- AC: the three ignores in `deny.toml` are removed.

### E1 — Shared crates · P0 · M

**XC-TERM — `x-term`.** M · **Done 2026-12-09 13:19:27 CST**
*As a user, I want every tool's progress, errors and colors to look the same, so that the suite
feels like one product.*
- AC: implements §5.2 (live display and NDJSON events) and §5.3 (exit codes, error format).
- AC: xs's live display and xc's progress view are the reference; both are re-implemented on
  `x-term` without visible change beyond the shared style.
- AC: snapshot tests render the display at 80, 100 and 160 columns.
- Done: `crates/common/x-term` has the colour depth and choice (`--color`, `NO_COLOR`,
  `CLICOLOR`, `CLICOLOR_FORCE`, `TERM`, `COLORTERM`), the theme (roles, a dark and a light palette,
  crimson `#DC143C` bar, green when done), widths and fitting, the formats, coloured rows with bar
  and pulse, the live region (synchronized frames, print above, cursor restored), the NDJSON
  event writer and the exit codes. Colours are configurable: `XCAL_COLORS` for the whole suite,
  then the tool's own (`XC_COLORS`, `XS_COLORS`), as `role=#rrggbb` or `role=<0-255>`;
  `XCAL_THEME=light|dark` overrides `COLORFGBG`.
- Done: xc's theme, formats and live rows (indicatif is gone) and xs-rs's live display (its NERV
  palette is gone) are on `x-term`. The shared style changed what they show: xc's running bar is
  `#DC143C` rather than its accent pink, and its light accent is `#B01030`; xs-rs's bars, sizes,
  speeds and times take the suite's colours, and its track is a thin grey line. A plain `TERM`
  (`xterm`) without `COLORTERM` now gets the 16 basic colours in xc, as it did in xs.
- Done: snapshots at 80, 100 and 160 columns in `crates/common/x-term/tests/snapshots/look.txt`
  and `xc/crates/xc-cli/tests/snapshots/progress-rows.txt` (`XCAL_BLESS=1`, `XC_BLESS=1`).
- Done in CONTRACT-1: the tools' JSON is `x_term::event`'s (`docs/events.md`).

**XC-HOSTS — `x-hosts`.** M · **Done 2026-12-09 14:34:56 CST**
*As a user, I want to describe my machines once, so that xdis, xs, xq, xon, xsend, xv and xtop
all know them.*
- AC: reads `~/.config/xcalibur/hosts.toml` (§5.4) and migrates `~/.config/xdis/xdis.toml`'s worker
  list on first run, keeping the original file.
- AC: owns ssh ControlMaster setup and `BatchMode=yes` (today in xdis), so every tool reuses one
  connection per host.
- AC: host selectors: a name, a group (`@lan`), `all`, and exclusions (`all,-apollo`).
- Done: `crates/common/x-hosts` reads `hosts.toml` (or `$XCAL_HOSTS`): `[[host]]` entries with a
  name, an `ssh` destination (none for this machine), groups, roles, slots, `ssh_options`, and a
  table per tool (`[host.xdis]`). Parsing is strict and reports every problem with its field.
  Selectors read left to right; one that starts with an exclusion starts from every host, and an
  unknown name or group is an error. `docs/hosts.example.toml` is the documented example, parsed by
  a test.
- Done: `x_hosts::ssh` owns the private ssh config (`BatchMode`, strict host keys, keepalives,
  `ControlMaster auto`, `ControlPersist 60`); the sockets are in one folder for the suite
  (`$XDG_RUNTIME_DIR/xcalibur-ssh`, private), so every tool shares one master per destination. The
  hosts' `ssh_options` are written there as `Host` blocks that each config includes before
  `~/.ssh/config`.
- Done: xdis's workers are the hosts with role `xdis`. Its first run without a hosts.toml copies
  xdis.toml's `[[worker]]` list there (created, never replaced) and leaves xdis.toml as it was; it
  says so, and says again only if the two lists later differ. `--config`/`XDIS_CONFIG` keeps
  reading its own list and never touches hosts.toml, so the tests stay off the owner's files.
  xdis's ssh is `x_hosts::ssh`; its control sockets moved from its state folder to the suite's.
- Left: no other tool reads hosts.toml yet (xs, xv and xtop do in XQ-7, XSEND-2, XON-1, XDU-4,
  XTOP-H1), and xdis has no selector option yet: `--worker NAME` still names one worker at a time.

**XC-TIME — `x-time`.** S · **Done 2026-12-09 15:23:38 CST**
*As a user, I want every tool to read times and durations the same way, so that `25m`, `1h30m`,
`00:00` and `tomorrow 09:00` mean the same in xt, xq and xc.*
- AC: parses durations, clock times (next occurrence), dates, and `every <duration>`.
- AC: formats durations and ETAs for `x-term`.
- AC: property tests round-trip every format; DST transitions in `Europe/London` and
  `America/New_York` are tested.
- Done: `crates/common/x-time`, on jiff. Durations are numbers with units (`ms s m h d w` or
  words), together or apart (`1h30m`, `1h 30m`, `1.5h`); a bare number is refused, so `12` never
  silently means seconds. Times are read in the zone of a given `now`: a clock time (`00:00`,
  `9:30pm`, `noon`) or a weekday means the next occurrence; `today`, `tomorrow` and ISO dates can
  name the past, and the caller decides. `every <duration>` and `in <duration>` make a `When`.
- Done: across DST, a skipped wall-clock time moves forward by the gap (RFC 5545), a repeated one
  is the first of the two unless a clock time alone falls between them, and durations are elapsed
  time. `format_time` writes `14:05`, `tomorrow 09:00`, `Fri 17:00` or a date, and adds the UTC
  offset (`2026-10-25 01:30:00+00:00`) only when a short form would name the other instant.
  `format_short` and `eta` (`14:05 (in 25m)`) are the strings a progress line shows; x-term keeps
  its own pip-style clock for bars.
- Done: property tests (proptest) round-trip durations to the nanosecond, times to the second in
  seven zones (also around each 2026 change in London, New York and Lord Howe), and every `When`.
  Named tests cover both London and New York changes. xdis's `timeout_per_gb` reads through it.
- xt and xq use `x-time`. xc keeps GNU `date` syntax for `touch -d` (`parse_datetime`).

**XC-CONFIG — `x-config`.** S · **Done 2026-12-09 15:34:36 CST**
*As a user, I want config, state and cache paths to follow XDG, so that the suite is tidy.*
- AC: implements §5.4 paths and the `XCAL_<TOOL>_<SETTING>` environment convention.
- Done: `crates/common/x-config` resolves the XDG folders (an unset, empty or relative `XDG_*`
  falls back to `$HOME`, as the spec says) and names the suite's places: `~/.config/xcalibur/`
  with `<tool>.toml` and `hosts.toml`, `~/.local/state/xcalibur/<tool>/`,
  `~/.cache/xcalibur/<tool>/`. `var_name` and `var` read `XCAL_<TOOL>_<SETTING>` first and a
  tool's older names after it; suite-wide settings are `XCAL_<SETTING>` (`XCAL_COLORS`,
  `XCAL_HOSTS`, `XCAL_SSH`).
- Done: nothing is moved. A file that had another home is found with `prefer_existing`: the old
  one is read while it is the only one, the new place once anything is there or nothing was.
  So xdis's ledger stays where a running job has it open, until the owner moves the folder.
- Done: on it: x-hosts (`hosts.toml`, `XCAL_HOSTS`, `XCAL_SSH`); xdis (`xdis.toml`, the ledger
  and its state folder, `XCAL_XDIS_CONFIG`, `_DB`, `_SSH`, `_SOURCE_DIR`, `_DEPLOY`, `_DISPLAY`,
  `_STATUS_INTERVAL`, `_FINGERPRINT_INTERVAL`, each with its `XDIS_` name still read); xtop
  (`xtop.yaml`, and `xtop.preferences.yaml` beside it; the old folder stays in use while it holds
  either file); xc (`xc.toml`, every `XCAL_XC_*` setting before its `XC_*` name, which `xc config`
  reports by the name it was read from; the archive index cache moved to
  `~/.cache/xcalibur/xc/index` and the old one is simply rebuilt).
- Left: xs-rs keeps `~/.cache/xs-rs/` (its destination records are read on other hosts by older
  builds) and its `XS_*` names; xv keeps its per-OS folder, which holds pairing identities; the
  desktop apps (xxplorer, xxtract) keep theirs until BLACKBIRD. Test hooks (`XDIS_TEST_*`,
  `XC_BLESS`) are not settings and keep their names.

**BLACKBIRD — the shared GUI kit.** L
*As a user, I want xxplorer, xxtract, xxbackup and xxdu to share one theme and one widget set, so
that fixing a widget fixes it everywhere.*
- AC: the Blackbird theme, client-side decorations, list view and job UI move from `xx-ui` into
  `gui/blackbird`; xxtract's copied code is deleted in favor of it.
- AC: the accent is a per-app parameter (xxbackup uses the indigo variant).
- AC: no app keeps a private copy of a component that exists in Blackbird.
- Done (2026-12-09): `crates/gui/blackbird` holds one token set (`theme::Palette`) painted five
  ways: Blackbird dark (the design's, checked against `xxtract/design/theme/blackbird-*.css`),
  a new Blackbird light, mkit dark (shadcn dark), mkit light (xxplorer's Metal Light) and high
  contrast. Every theme and accent keeps WCAG AA on its surfaces (a test). The accent is
  `theme::Accent`: amber (xxplorer), red (xxtract), indigo (xxbackup). The kit also holds the
  fonts (Geist, IBM Plex), the UI scale, the client-side decorations (xxtract's later fixes:
  capture-phase edge resize, tiling) and Blackbird's widgets and components (`widgets`, `bb`).
  xxtract's copies of the theme, decorations, scale, widgets, components and fonts are deleted;
  xxplorer's palette is now a view of the kit's. Both apps offer the five themes plus System:
  xxplorer in Settings (`dark-chrome` reads as dark, `shadcn-*` and `metal-light` as dark and
  light), xxtract with `XCAL_XXTRACT_THEME`. `xxplorer/scripts/e2e/blackbird-themes.sh`
  captures both apps in each theme.
- Left: the list view and the job UI. xxplorer's listing and xxtract's member table, and
  xxplorer's job rows and xxtract's progress views, were written apart rather than copied, so
  moving them means merging two designs first. xxplorer's mkit-style sidebar rows, section
  labels and icon buttons stay its own (Blackbird's are in the kit). xxbackup and xxdu adopt
  the kit when they get windows (GUI-1).

### E2 — Adopt the contract · P1 · M

**CONTRACT-1 — Every tool on `x-term`.** M · **Done 2026-12-09 18:16:18 CST**
*As a user, I want `--progress=json` from every tool, so that I can script and monitor any of them
the same way.*
- AC: xs, xc, xct, xdis, xd and xtop (where it applies) emit the §5.2 schema.
- AC: a `docs/events.md` documents the schema with one example per event.
- Done: `--progress=json` writes `x_term::event`'s envelope (`type`, `tool`, `version`, `ts`,
  `job`) from xs-rs, xc, xct, `xdis run` and xd; `docs/events.md` has one example per event and
  each tool's fields. xs-rs's `file` and `complete` records became `item` and `done` (same
  counters), and its failures `error` events named after rsync's exit codes; xdis reads both, so
  a host with an older xs-rs still works. xc's events come from the engine's observer (every
  warning, where the terminal shows three of a kind; `XC_PROGRESS=json` too). xct keeps GNU tar's
  command line: `--progress=json` is its one extra option, kept out of `xct-options.tsv`, and
  its GNU diagnostics become `warning` events. xdis and xd: a `progress` event a second from the
  display's snapshot, an `item` per unit, a command's stderr as `warning`s, and `question` for a
  fingerprint mismatch. xtop runs no job, so it has no events (said in the doc and its man page).
  x-term refuses (debug builds) a field that reuses an envelope name.
- Left: exit codes stay each tool's own (xc's 130 for an interrupt, xdis's 3 for no workers);
  §5.3's table is XC-TERM's, and moving to it changes scripts that read them.

**CONTRACT-2 — Man pages and completions.** S · **Done 2026-12-09 18:16:18 CST**
*As a user, I want `man xs` and tab completion for every tool, so that I never need the README to
remember an option.*
- AC: `man/` and `completions/` are generated in CI from clap definitions and checked in.
- Done: `crates/common/x-docs` renders `man/<tool>.1` (and `man/<tool>-<command>.1` for each
  subcommand) and `completions/{bash,zsh,fish}/` for xc, xct, xdis, xd, xs-rs and xtop. clap
  tools give their `Cli::command()`; xs-rs, xd and xtop keep their own parsers and describe their
  `--help` options in a table whose test checks that the parser takes each one and `--help`
  lists it; xct's page comes from `xct-options.tsv`, the table its parser reads. Each tool's
  tests compare the checked-in files with what its options give now, so CI fails on drift;
  `scripts/gen-docs.sh` (or `XCAL_BLESS=1`) rewrites them. A tool's own sections (DESCRIPTION,
  ENVIRONMENT, EXIT STATUS, EXAMPLES…) are roff beside it (`xc/man/xc.roff`), and xc's
  hand-written pages became those, their option notes kept as OPTIONS IN DETAIL. xc's Linux
  package installs the generated pages and the completions.
- Left: xv, once it is back in CI (MONO-12); it has `xv man` and `xv completions` meanwhile.

**CONTRACT-3 — Optional multi-call binary.** S · P3 · **Done 2026-12-09 18:30:21 CST**
*As a user, I want an optional single `xcalibur` binary, so that I can drop the command-line tools on
a machine as one file.*
- AC: a `multicall` feature builds one binary that dispatches on `argv[0]`;
  `xcalibur --install-links DIR` creates the symlinks. GUI apps are never included.
- Done: `crates/xcalibur`. With `--features multicall` it builds xc, xct, xd, xdis, xs-rs and
  xtop into one binary (25 MB stripped, against 40.9 MB for the six). It runs the tool named by
  `argv[0]` (or by a deployed `xdis-VERSION-HASH` copy's name), by its first word under its own
  name (`xcalibur xc list a.tar`), or by `XCALIBUR_TOOL`, which a tool that runs its own executable
  again (xs-rs's local peer, xdis's local worker) inherits. `--install-links DIR [--force]` keeps
  links that already point at it and replaces anything else only with `--force`. Each tool's
  `main` is now a library function (`xc_cli::main`, `xc_cli::xct_main`, `xs_rs::main`,
  `xtop::run::main`). CI builds and runs it whenever a tool in it changes. Usage:
  [docs/portable.md](docs/portable.md).
- Left: xv, once it is back in CI (MONO-12); xs-helper stays separate. The binary is dynamically
  linked (libarchive for xc, xxhash and zstd for xs-rs), so a static build is the next step if it
  must run on any Linux.

### E3 — xs grows: library, downloads and device images · P1 · L

**XS-LIB — xs as a library.** M · **Done 2026-12-09 20:59:51 CST**
*As a user, I want xdis and xxbackup to call the sync engine directly, so that they do not have to
spawn and parse a subprocess (xdis's XDO-06).*
- AC: `xs-engine` (library) holds what `xs-rs` does today; the `xs` binary is a thin CLI over it.
- AC: xdis uses `xs-engine` in-process for push and pull; the subprocess path is removed.
- AC: the wire protocol version is unchanged, so a library build talks to an installed `xs-rs`.
- Done: `xs/rs/xs-engine` holds the engine; `xs-rs` is `xs_engine::main()`. `xs_engine::Transfer` is one
  `xs-rs` command line run in the caller's process, with a `Cancel` token and a `Report` (exit code, files,
  bytes, wire bytes, diagnostics), its messages to a callback. The program's process-wide state (exit
  code, counters, progress, output settings, log file, data streams, ssh log) is now a per-run context
  that the engine's threads inherit, so runs can overlap; the program itself uses one default context.
  A library run's ssh gets its own process group, its stderr goes to the messages, and cancel sends it
  SIGTERM. The umask is read from `/proc/self/status` instead of being set for a moment. xdis's
  `XsRsTransport` runs it in-process, and its xs-rs subprocess, file lists and JSON parsing are gone. The
  worker side is still the installed `xs-rs --server`; xdis's tests run against the installed build,
  older than this change.
- Left: xxbackup has no transfers yet. (MONO-7 renamed the binary to `xs` on 2026-12-20.)
  A library run's local copy needs the `xs-rs` program as its peer (`Transfer::program`), and
  `XS_DATA_STREAMS` (iroh's extra pipes) is for the program, whose descriptors a concurrent run could
  inherit.

**XS-GET — Downloads (was `xget`).** M · **Done 2026-12-10 09:15:06 CST**
*As a user, I want `xs https://example.org/big.iso ~/Downloads/` to download in parallel, resume
after an interruption and verify the file, so that I do not need a separate downloader.*
- AC: `http://` and `https://` sources are recognized; `rsync://` keeps its rsync meaning.
- AC: segmented ranges over several connections (`-jN`), falling back to one stream when the server
  does not support ranges.
- AC: interrupted downloads resume with xs's verified-prefix resume, so a corrupted partial file is
  detected, not extended.
- AC: `--checksum=sha256:<hex>` (also `blake3:`, `sha512:`) verifies before the file is published
  under its real name.
- AC: several URLs in one command are fetched concurrently with one live display.
- AC: ports what `xs/src/http_download.cpp` does today.
- Done: Rust `xs-rs` defaults to four range connections per file and four concurrent files.
  It supports aria2-style split controls, URL lists, retries, headers and output names, with
  a single-stream fallback. Resume checks stored XXH3-128 prefixes and requires a strong ETag
  or a whole-file checksum. This is HTTP(S) download mode, not a BitTorrent or Metalink client.

**XS-DD — Device images (was `xdd`).** M · **Done 2026-12-10 09:15:06 CST**
*As a user, I want `xs --write-devices image.iso.xz /dev/sdX` to write a disk image safely, so that
I can flash a USB stick without fearing I picked the wrong disk.*
- AC: uses rsync's own `--write-devices` option name, so the command line stays rsync-compatible.
- AC: refuses, unless `--force-device`, any device that is mounted, holds the root, boot or swap
  filesystem, or is not removable; prints the model, size and partitions of the target before
  writing.
- AC: decompresses `.xz`, `.zst`, `.gz` and `.bz2` images on the fly through `xc-core`.
- AC: reads back and verifies after writing, unless `--no-verify`.
- AC: the reverse, `xs /dev/sdX backup.img.zst`, images a device into a compressed file.
- AC: built on `xx-image` (xxplorer's Disk Imager engine) and what `xs/src/dd.cpp` does; the
  xxplorer Disk Imager and `xs` share one engine.
- Done: Linux `xs-rs` uses `xc-core` streaming codecs and the Disk Imager's `xx-image` write,
  sync and readback pipeline. It checks partitions, holders, mounts and active swap before
  writing, and publishes compressed backups only when complete. File-backed tests cover all
  four compressed formats, and a dry run refused the mounted boot disk. No physical disk was
  written in verification.

### E4 — xt, the timer and watcher · P1 · M

`xt` runs a command at a time, after a duration, on a schedule, or when files change. It replaces
`at`, `sleep`, `timeout`, `watch`, `entr` and a stopwatch. `xw` is folded in as the `on` and
`every` triggers.

```
xt 00:00 -x make release         # next midnight; prints "fires in 3h12m (Thu 00:00)"
xt 25m -x notify-send tea        # after a duration
xt +1h30m -- cmd args            # -- instead of -x
xt -k 2h -- long-job             # stop it after 2h (timeout)
xt every 15m -x ./poll.sh        # repeat
xt every 2s --diff -- df -h      # watch(1), with changes highlighted
xt on src/ -x cargo test         # rerun when files under src/ change (entr, watchexec)
xt                               # stopwatch
xt 10m                           # countdown, no command
xt --detach 02:00 -x backup      # survives logout and reboot
xt ls                            # pending detached timers
xt cancel ID
```

**XT-1 — Run at a time.** S · **Implemented 2026-12-11**
*As a user, I want `xt 00:00 -x cmd` to run a command at the next midnight, so that I can schedule
one-off jobs without `at`.*
- AC: clock times mean the next occurrence; xt prints the absolute time and the time remaining
  before it waits, and asks for confirmation if that is more than 24 hours away.
- AC: waits on `CLOCK_REALTIME` with `TFD_TIMER_CANCEL_ON_SET`, so a clock change (NTP, DST,
  manual) re-arms the timer instead of firing early or late.
- AC: if the machine was asleep at the target time, xt runs the command on wake and says it is late,
  unless `--skip-missed`.

**XT-2 — Run after a duration.** S · **Implemented 2026-12-11**
*As a user, I want `xt 25m -x cmd`, so that I can delay a command without doing arithmetic.*
- AC: durations count on `CLOCK_BOOTTIME`, so time asleep counts; `--awake` uses
  `CLOCK_MONOTONIC` instead.
- AC: a countdown shows on a TTY; nothing is drawn when not on a TTY.

**XT-3 — Time limits.** S · **Implemented 2026-12-11**
*As a user, I want `xt -k 2h -- cmd`, so that a runaway command stops on its own.*
- AC: sends SIGTERM at the limit and SIGKILL after `--grace` (default 10 s); exit code 124 as GNU
  `timeout`.
- AC: combines with a start time: `xt 02:00 -k 1h -x job`.

**XT-4 — Repeat.** S · **Implemented 2026-12-11**
*As a user, I want `xt every 15m -x cmd`, so that I can poll something without writing a loop.*
- AC: the next run is scheduled from the previous start, not its end; overlapping runs are skipped
  unless `--overlap`.
- AC: `--count N` and `--until TIME` end the repetition.

**XT-5 — Watch output (was `xw`).** S · **Implemented 2026-12-11**
*As a user, I want `xt every 2s --diff -- cmd` to redraw a command's output and highlight what
changed, so that I can replace `watch`.*
- AC: full-screen redraw on a TTY, with the changed characters highlighted, and the exit status and
  time in a header line.
- AC: `--exit-on-change` and `--exit-on-success` end the watch.

**XT-6 — Run on file changes (was `xw`).** M · **Implemented 2026-12-11**
*As a user, I want `xt on src/ -x cargo test` to rerun a command when files change, so that I can
replace `entr` and `watchexec`.*
- AC: uses `xx-watch` (inotify, coalesced batches) on Linux and FSEvents on macOS.
- AC: respects `.gitignore` by default; `--all` disables that.
- AC: a change during a run restarts it with `--restart`, or queues one more run otherwise.
- AC: `{}` in the command expands to the changed paths.

**XT-7 — Survive logout and reboot.** M · **Implemented 2026-12-11**
*As a user, I want `xt --detach 02:00 -x backup`, so that a scheduled job runs even if I close the
terminal or reboot.*
- AC: creates an enabled, persistent systemd user timer on Linux and a LaunchAgent on macOS.
  The service manager starts xt only when it checks or executes a timer.
- Linux uses installed units with `Persistent=true` so the schedule survives a reboot.
  With user lingering enabled they can run before login. Otherwise systemd catches up when
  the user manager starts. macOS catches up when the user logs in.
- AC: `xt ls` lists detached timers with ID, next run and command; `xt cancel ID` removes one.
- AC: output goes to the journal on Linux; `xt log ID` shows it.

**XT-8 — Notify.** S · **Implemented 2026-12-11**
*As a user, I want `xt -n …` to notify me when the command ends, so that I can walk away.*
- AC: a desktop notification with the exit status and duration; `--notify=ntfy:<topic>` sends to an
  ntfy server for a phone.

**XT-9 — Stopwatch and countdown.** S · **Implemented 2026-12-11**
*As a user, I want `xt` alone to be a stopwatch and `xt 10m` a countdown, so that I do not need
another app.*
- AC: Space marks a lap; `q` quits and prints the laps; a countdown rings the terminal bell and
  notifies at zero.

**E4 status (2026-12-12).** `xt` is part of the Cargo workspace, the optional multicall binary,
and the suite CI matrix. The man page and bash, fish, and zsh completions come from its CLI.
Linux testing covered terminal redraws and character highlighting, stopwatch laps, the countdown
bell, desktop notifications on an isolated D-Bus session, and ntfy delivery to a local HTTP
endpoint. A Linux guest verified systemd activation, journal output, cancellation and one-shot
catch-up after reboot. It also verified clock steps in both directions, including while
confirmation is pending, and ACPI S3 suspend and resume with
`--skip-missed` and `--awake`. Regression tests check that output watches stop commands at the
capture limit and that `xt ls` excludes timers whose installation rolls back. Cross-target checks
passed for Apple Silicon and Intel macOS. The macOS CI job runs the CLI suite, including the
FSEvents watcher tests, and checks that a LaunchAgent fires at its deadline, preserves the command
environment, writes a readable log, and can be cancelled. The first native macOS CI run, macOS
login catch-up, and physical suspend and resume remain unverified.

### E5 — xdu, disk usage in the terminal · P1 · M

`xdu` is an ncdu-style tool on `xx-du`, which already has the parallel scanner, node arena and ncdu
JSON format. It is the terminal sibling of `xxdu` (`xxplorer/plan-ncdu.md`).

**XDU-1 — Scan and browse.** M · **Implemented 2026-12-14**
*As a user, I want `xdu /` to scan in parallel and let me browse the tree by size, so that I can find
what is eating a disk.*
- AC: ratatui tree list sorted by size, with apparent and disk usage, item counts and a bar.
- AC: scans on all cores; stays on one filesystem unless `--cross-filesystems`.
- AC: faster than ncdu on a 1-million-file tree; the benchmark is checked in.

**XDU-2 — Export and import.** S · **Implemented 2026-12-14**
*As a user, I want `xdu -o scan.json` and `xdu -f scan.json`, so that I can scan a server and browse
the result later or elsewhere.*
- AC: reads and writes ncdu's JSON format, compatible with ncdu 1.x and 2.x imports.

**XDU-3 — Delete safely.** S · **Implemented 2026-12-14**
*As a user, I want to delete from inside xdu, so that I can clean up as I browse.*
- AC: `d` moves to the freedesktop trash through `xx-ops`; permanent delete asks for confirmation
  and is disabled with `--read-only`.

**XDU-4 — Remote scans.** S · P2 · **Implemented 2026-12-14**
*As a user, I want `xdu apollo:/mnt`, so that I can see another machine's disk from here.*
- AC: runs `xdu -o -` over ssh through `x-hosts` and browses the stream locally.

**XDU-5 — Treemap in the terminal.** S · P3 · **Implemented 2026-12-14**
*As a user, I want a treemap view, so that I can spot big files at a glance.*
- AC: uses `xx-du`'s treemap maths and draws with block characters.

**E5 status (2026-12-14).** `xdu` is in the Cargo workspace, the multicall binary, CI, the man pages and the completions.
[xdu/README.md](tools/xdu/README.md) has its keys and what it counts.

- **Speed.** A million files on ext4, cache warm, on a machine busy encoding: 0.64 s, against 2.75 s for ncdu 2.9.2 as it
  comes. ncdu with `-t32` is about as fast as xdu (0.55 s). Both count the same items and bytes. The benchmark is
  `xdu/bench/compare.py`.
- **Browsing works while the scan runs.** `r` scans one folder again, also one on another filesystem.
- **Removing.** `d` uses the Trash and `u` puts it back. `D` asks first. An item that changed since the scan is left alone.
  Saved and remote scans cannot be changed.
- **Remote.** Tested against apollo: `/usr`, 367,575 items, in one second, with the same total as `du`.
- **Found on the way.** In `xx-du`, a folder scanned again kept its old modified time, so it could not be trashed
  afterwards, in xxplorer either. It also kept its old "not read" marks and errors. Both are fixed there.
- **Left.** Not run on macOS yet. No ncdu binary exports (`ncdu -O`), only JSON.

### E6 — Multi-machine tools · P2

Ordered by priority. Every tool here reads `hosts.toml` (XC-HOSTS) and uses ssh unless stated.

#### E6.1 — xq, the job queue · first · L

`xq` queues long commands and runs them in the background, surviving logout, reboot and crashes.
It starts as a local queue (pueue) on `xdis-ledger`, then dispatches to other machines through the
xdis worker model, so that it becomes "xdis for arbitrary commands, one at a time".

**XQ-1 — Queue a command.** M · **Done 2026-12-09 21:19:21 CST**
*As a user, I want `xq add -- ffmpeg -i in.mkv out.mp4`, so that long jobs run one after another
without me babysitting a terminal.*
- AC: a per-user daemon (systemd user service, socket-activated) runs jobs; the queue is a SQLite
  ledger (WAL) built on `xdis-ledger`.
- AC: jobs keep their working directory and environment from the moment they were added.
- AC: `xq` alone shows the queue: ID, state, command, start, duration.

**XQ-2 — Follow and inspect.** S · **Done 2026-12-09 21:19:21 CST**
*As a user, I want `xq log ID -f`, so that I can see a job's output live or after it finished.*
- AC: stdout and stderr are kept per job, capped by size with the tail preserved.

**XQ-3 — Control.** S · **Done 2026-12-09 21:19:21 CST**
*As a user, I want `xq pause`, `resume`, `kill`, `restart ID`, `remove ID`, so that I can steer the
queue.*
- AC: pause stops starting new jobs; `pause ID` sends SIGSTOP to a running one.

**XQ-4 — Parallel slots and groups.** S · **Done 2026-12-09 21:19:21 CST**
*As a user, I want `xq -j 4` and named groups (`xq add -g encode …`), so that unrelated jobs do not
wait behind each other.*
- AC: each group has its own slot count.

**XQ-5 — Dependencies.** S · **Done 2026-12-09 21:19:21 CST**
*As a user, I want `xq add --after 12 -- cmd`, so that a job waits for another to succeed.*
- AC: a failed dependency marks dependents as `blocked`; `--after-any` runs regardless.

**XQ-6 — Crash and reboot safety.** S · **Done 2026-12-09 21:19:21 CST**
*As a user, I want jobs to survive a reboot, so that a power cut does not lose the queue.*
- AC: on restart, jobs that were running are marked `interrupted` and requeued only with
  `--retry-interrupted` set on the job.

**XQ-7 — Run on other machines.** M
*As a user, I want `xq add --on apollo -- cmd` and `--on any`, so that the queue uses every machine
I own.*
- AC: uses xdis's worker protocol over ssh; inputs and outputs move with `xs-engine`.
- AC: `--on any` picks the least loaded host with a free slot.

**XQ-8 — Scheduled jobs.** S · **Done 2026-12-09 21:19:21 CST**
*As a user, I want `xq add --at 02:00 -- cmd`, so that queueing and timing work together.*
- AC: uses `x-time`; equivalent to `xt --detach 02:00 -x xq add -- cmd`.

**E6.1 status (2026-12-09).** `xq/` (README.md explains the design and use; xq/plan.md is the plan
to grow it into a full process manager: resources, scheduling, pm2-style services, views, and xdis).
- Done: XQ-1 to XQ-6 and XQ-8. A per-user daemon on `$XDG_RUNTIME_DIR/xcalibur/xq.sock` starts
  when a client finds none, or by socket activation (`xq service install` writes the systemd user
  units). The queue is SQLite in `~/.local/state/xcalibur/xq/xq.db`, opened by the new
  `xdis_ledger::open_database` (the ledger's WAL, `synchronous=FULL` and migration rules for
  another tool's tables). Jobs keep argv, folder and environment as bytes. `xq` shows ID, state,
  start, duration and command. Logs are capped per job (16 MiB, `XCAL_XQ_LOG_MAX`) with the tail
  kept by rotating two halves, and `log -f` follows across rotations. Pause/resume (all, a group,
  or SIGSTOP/SIGCONT to a job's process group), kill (TERM, KILL after 10 s), restart, remove,
  clean, wait. `-j N` / `-j GROUP=N` and `add -g`. `--after` blocks dependents (down the chain)
  on failure; `--after-any` runs regardless. On start, running jobs become `interrupted` (an old
  process still alive is killed, checked by its start time) or are queued again with
  `--retry-interrupted`. `--at` reads x-time (`02:00`, `in 2h`); repeats stay xt's.
- Done, XQ-7 first version: `--on HOST`, `--on any` (the remote host with the most free slots,
  from hosts.toml `slots`) and x-hosts selectors (`@gpu`) run the job over x-hosts' shared ssh, in
  the same folder, with `-e` variables; kill and pause reach the remote process group.
- Hosts with `transport = "xsh"` can receive direct submissions or attempts delegated by the
  local scheduler's `--on any` and group selectors. Delegated attempts keep a local job ID,
  stream output from the peer queue, and settle the old remote attempt before a crash retry.
  A two-worker Linux namespace test verified scheduling, process control and recovery over xsh.
- Done: xq is in the multicall binary, CI (`changed-projects.py`), man pages and completions.
  Tests: 9 unit, 10 end to end (a real daemon each; remote jobs through an ssh stand-in).
- Left (XQ-7): inputs and outputs with `xs-engine`, and xdis's worker protocol in place of a plain
  ssh command, including recovery for SSH attempts. Not tried on a real second host
  yet (apollo is busy with xdis), so milestone X3 is not met.
- Left: macOS recovery (the pid check and `PR_SET_PDEATHSIG` are Linux only).
- Done, xq/plan.md phase 1 (the daily driver): names and references (`last`, `3-7`, `@group`),
  `xq show`, `-w`/`-f`/`--now`, a folded default view with filters and `-W`, priorities and
  `first`/`move`/`bump`, `--timeout`, retries with backoff and `--retry-on`, `xq events` and
  `--progress=json` on `wait` and `log -f`, hooks, notifications, a private ledger with
  `[env] exclude`, the socket's uid check, and indexes (`xq` in about 20 ms with 100,000 jobs).
  Tests: 19 unit, 21 end to end.

#### E6.2 — xsend and xrecv, file transfer between your machines · second · M

**XSEND-1 — Pair once.** S
*As a user, I want to pair two machines with a four-digit PIN, so that later transfers need no
confirmation and no account.*
- AC: reuses xv's pairing (key exchange, PIN, stored peer keys); a machine paired for xv is paired
  for xsend.

**XSEND-2 — Send.** M
*As a user, I want `xsend file.mkv studio` and `xsend -r folder/ studio`, so that I can move files to
another machine without setting up ssh paths.*
- AC: discovers peers on the LAN with mDNS (as `xv list` does) and by name in `hosts.toml`.
- AC: transport is xs-rs's iroh path (direct on a LAN, hole-punched otherwise), with xs's blocks,
  compression and verified-prefix resume.
- AC: the receiver writes to `~/Downloads/xsend/` by default and publishes files only when
  complete and verified.

**XSEND-3 — Receive.** S
*As a user, I want `xrecv` to accept a transfer explicitly from an unpaired machine, so that I can
receive from a friend's laptop.*
- AC: `xrecv` shows a one-time code; `xsend --code CODE file` uses it (magic-wormhole style).

**XSEND-4 — Clipboard and text.** S · P3
*As a user, I want `xsend --clip studio`, so that I can move a clipboard between machines.*
- AC: text and images; on Wayland through `wl-clipboard-rs`, as xxplorer does.

**Implemented.** [xsend and xrecv](tools/xsend/README.md) use xv's PIN exchange and recognize existing
xv viewer-to-server pairings. The receiver uses xs's compressed blocks and verified-prefix resume
in a private staging directory, then checks the complete item's BLAKE3 digest before publishing it.
Both commands ship with man pages and shell completions and run through the multicall binary.
Verified paired transfer over mDNS, paired and one-time-code transfers through public iroh routing,
and text and PNG clipboard transfers between isolated Wayland sessions. The network checks used two
local processes on one workstation.

#### E6.3 — xon, run a command on many hosts · M

**XON-1 — Run everywhere.** S · **Implemented 2026-12-11**
*As a user, I want `xon all -- uptime`, so that I can check or change every machine at once.*
- AC: runs in parallel over the shared ControlMaster connections; host selectors as XC-HOSTS.
- AC: default output groups each host's output under a header; `--prefix` interleaves lines
  prefixed by host; `--progress=json` emits events.
- AC: a summary of exit codes per host; the exit code is the worst host's.

**XON-2 — Copy and run.** S · **Implemented 2026-12-11**
*As a user, I want `xon @lan --put script.sh -- ./script.sh`, so that I can run a local script on
every host.*
- AC: files move with `xs-engine` to a per-run scratch directory that is removed afterward.

**XON-3 — Fingerprint check.** S · **Implemented 2026-12-11**
*As a user, I want `xon all --check tool1 tool2`, so that I can see which hosts have which versions.*
- AC: reuses xdis's fingerprint and doctor code.

**E6.3 status (2026-12-11).** Added the standalone and multicall commands, CI,
a man page, and generated completions. Grouped, prefixed, and JSON output use the
shared host selector and SSH connections. Staging uses xs-engine and a private
directory per host. The version probe uses xdis's exec fingerprint fields and
doctor display. Authenticated IPv4 and IPv6 loopback checks covered command
execution, transfers, fingerprints, and scratch cleanup, including interruption.

#### E6.4 — xsum, hash and compare trees · M

**XSUM-1 — Hash a tree.** S · **Implemented 2026-12-11**
*As a user, I want `xsum -r dir/ > MANIFEST`, so that I can record exactly what a tree contains.*
- AC: hashes on all cores with BLAKE3 by default (`--algo xxh3|sha256|sha512|sha3-512|shake256-512` too).
- AC: the manifest format is the one xxbackup uses (`b3sum`-compatible lines), so either tool
  verifies the other's manifests.

**XSUM-2 — Verify.** S · **Implemented 2026-12-11**
*As a user, I want `xsum -c MANIFEST`, so that I can prove a copy or a backup is intact.*
- AC: reports missing, extra and changed files; exit code 1 on any difference.

**XSUM-3 — Compare two trees, local or remote.** M · **Implemented 2026-12-11**
*As a user, I want `xsum diff src/ apollo:/backup/src/`, so that I can know a copy succeeded
without trusting the tool that made it.*
- AC: the remote side hashes locally and returns digests and inventory metadata over xs-wire.
  The SSH peer uses its own versioned, read-only xsum session without transferring file contents.
- AC: `--quick` compares size and mtime first and hashes only candidates.

**XSUM-4 — Post-quantum manifest signatures.** S · **Implemented 2026-12-11**
*As a user, I want to authenticate a saved checksum list with a trusted public key.*
- AC: key generation, detached signing, and verification support ML-DSA-44, ML-DSA-65,
  ML-DSA-87, and SLH-DSA-SHA2-192f.
- AC: `xsum -c` can require the signature before checking files. Signed lists can use SHA3-512,
  SHAKE256-512, or SHA-512 for a wider file digest.

**E6.4 status (2026-12-11).** Added the standalone and multicall commands with CI,
a man page, and generated completions. Verified two-way manifest compatibility with
stock b3sum, two-way signature compatibility with OpenSSL, and remote comparisons
over authenticated loopback SSH.

#### E6.5 — xtop on other machines · M

**XTOP-H1 — One remote host.** M · **Implemented 2026-12-14**
*As a user, I want `xtop --host apollo`, so that I can watch another machine without ssh-ing into
a terminal there.*
- AC: a small sampler runs on the host over ssh and streams samples; xtop draws them locally.
- AC: reuses xdis's per-machine sampling (per-core load, clocks, temperatures, memory, network,
  disk).

**XTOP-H2 — Overview of all hosts.** M · **Implemented 2026-12-14**
*As a user, I want `xtop --hosts all`, so that I can see every machine at once.*
- AC: one compact panel per host, as xdis's live view draws them; Enter opens a host full screen.

**E6.5 status (2026-12-14).** `xtop --host`, `xtop --hosts` and the sampler `xtop --sample`.
[xtop/README.md](tools/xtop/README.md) says how they work.

- **One machine** uses xtop's own screen, processes included. Process actions are off for other machines, since a process id
  means something else here. A lost connection is retried.
- **The overview** has every reading the sampler sends, as dense as xdis's fleet view, and the busiest processes. It samples with
  `x-hosts`' `HostSampler`, as the xdis agents and `xsh stats` do.
- **Wall power** from powermon where it runs, for the whole machine, in the overview and on the full screen.
- **ssh or xsh**, as `hosts.toml` says. A paired machine without xtop falls back to `xsh stats`.
- **Cost.** About 60 KB a second from a machine with 2,500 processes, 24 KB from one with 550, and under 10 KB for a panel. The panel's
  sampler takes 5 % of a core at 7,000 tasks.
- **Tested** against apollo over ssh and over xsh, and from its `xsh stats` alone.
- **Left.** It compiles for macOS but has not run there.

### E7 — xrm, delete to the trash · P3 · S

**XRM-1 — Trash instead of delete.** S
*As a user, I want `xrm file` to move files to the trash, so that a mistyped `rm` is undoable.*
- AC: uses the freedesktop trash through `xx-ops`, shared with xxplorer and Dolphin.
- AC: accepts `rm`'s common options (`-r`, `-f`, `-i`, `-v`); `-r` is implied for directories.

**XRM-2 — Undo and empty.** S
*As a user, I want `xrm --undo` and `xrm --list`, so that I can restore what I just deleted.*
- AC: `--undo` restores the last `xrm` invocation's files to their original paths, refusing to
  overwrite.
- AC: `xrm --empty --older-than 30d` empties the trash, after confirmation.

### E8 — Desktop apps · ongoing

The desktop apps keep their own plans. The suite-level work is:

| Story | What |
|---|---|
| GUI-1 | Adopt BLACKBIRD (E1) in xxplorer, xxtract, then xxbackup. |
| GUI-2 | The standalone `xxdu` desktop app uses `dev.xxplorer.DiskUsage` and the `xx-du` engine. Its Plasma launch and scan were verified on 2026-12-11. See `xxplorer/plan-ncdu.md` D5. The terminal sibling `xdu` is tracked in E5. |
| GUI-3 · **Done 2026-12-09 12:31:41 CST** | xxtract's archive engine is `xc-core` from the workspace (MONO-3). |
| GUI-4 | xxbackup builds on `xc-core`, `xs-engine` and `xsum`'s manifest format. |
| GUI-5 · **Done 2026-12-10 09:15:06 CST** | xxplorer's Disk Imager uses the same engine as `xs --write-devices` (XS-DD). |
| GUI-6 | xxplorer's "Send to…" menu uses `xsend` to send files to paired machines. |

### E9 — Per-project roadmaps

Existing tools keep their roadmaps where they are: `xs/backlog.md`, `xc/backlog.md` and plans, `tools/xdis/plan.md`,
`backlog-parallel.md` and `backlog-ffmpeg.md`, `tools/xv/plan.md`, `tools/xtop/plan.md`,
`xxplorer/backlog.md` and plans, `apps/xxtract/plan.md` (M4), `apps/xxbackup/plan.md`. When one of them needs
something from another project, it is written here as a story, not in both plans.

### E10–E15 — System utilities · proposed

The stories are in [backlog-utilities.md](backlog-utilities.md): shared readers for drives, sockets and
open files (E10), `xdisk` (E11), disk drilldown in `xtop` (E12), `xwho` (E13), `xnet` (E14) and `xlog`
(E15).

---

## 7. Dependencies between epics

```
MONO-1 ─► XS-LIB ─► XQ-7, XSEND-2, XON-2, XSUM-3, GUI-4
MONO-2 ─► MONO-3 ─► GUI-3, GUI-4
XC-TERM ─► CONTRACT-1 ─► every new tool's 1.0
XC-HOSTS ─► XQ-7, XSEND-2, XON-1, XDU-4, XTOP-H1
XC-TIME ─► XT-*, XQ-8
xx-watch (exists) ─► XT-6
xx-du (exists) ─► XDU-*, GUI-2
xx-image (exists) ─► XS-DD, GUI-5
xdis-ledger (exists) ─► XQ-1
xv pairing (exists) ─► XSEND-1
```

---

## 8. Milestones

| Milestone | Contents | Exit criteria |
|---|---|---|
| **X0 — Foundation** ← current | MONO-1..6, MONO-8, MONO-10, MONO-11, XC-CONFIG (done); MONO-12, MONO-13 | `cargo build` at the root builds every Rust tool; xs-rs is in the tree; no `fetch-xc.sh` remains. |
| X1 — Contract and first new tools | XC-TERM, XC-TIME, XC-HOSTS, XT-1..9, XDU-1..3, CONTRACT-2 | `xt` and `xdu` released; xs and xc on `x-term`. |
| X2 — xs grows | XS-LIB, XS-GET, XS-DD | `xs https://…` and `xs --write-devices` released; xdis uses the library. |
| X3 — xq | XQ-1..8 | Local queue in daily use; jobs dispatched to a second machine. |
| X4 — xsend | XSEND-1..3 | A paired transfer and a code transfer both work across the LAN and over the internet. |
| X5 — Fleet | XON-1..3, XSUM-1..3, XTOP-H1..2, XDU-4 | Every tool that reaches other machines reads one `hosts.toml`. |
| X6 — Clean-up | MONO-7, MONO-9, XRM-1..2, CONTRACT-1, CONTRACT-3, BLACKBIRD (themes, decorations and widgets done) | One `xs`; `.pre-xcalibur` archived; every tool emits the shared events. |

The desktop apps follow their own milestones in parallel; E8's stories land when their
dependencies do.

---

## 9. Decision log

| Date | Decision |
|---|---|
| 2026-12-29 | The `xs-browse` client uses the same byte paths and refusal codes on Unix and Windows. A Linux or macOS server can serve either client. The local server uses Unix filesystem operations, and its Windows port is tracked with XS FEAT-F13. |
| 2026-12-29 | On Windows, `x-hosts` uses a separate OpenSSH connection for each invocation and stores generated host options in an owner-only directory under `%LOCALAPPDATA%`. Strict host-key checking and noninteractive mode still apply. Unix keeps its shared control connections. |
| 2026-12-09 | One monorepo, `xcalibur`, published as `s4njee/xcaliburv2`. |
| 2026-12-09 | Projects imported as snapshots of their working trees, uncommitted work included, without history. Originals kept in `~/Projects/.pre-xcalibur/`. |
| 2026-12-09 | `~/Projects/<name>` become symlinks into `xcalibur/`. |
| 2026-12-09 | xxplorer, previously private, is published with the suite. |
| 2026-12-09 | `xw` becomes part of `xt`; `xget` and `xdd` become part of `xs`. |
| 2026-12-09 | New tools: `xdu` (P1), then multi-machine tools in the order xq, xsend, xon, xsum, xtop hosts. |
| 2026-12-09 | Naming rules of §2.1; `xdo` retired as a name. |
| 2026-12-09 | Official logo: `assets/xcalibur-logo.jpg` ("xc" with a crimson sword). |
| 2026-12-09 | `xs/rs/` (xs-rs) added from xsyncv4 `origin/main` at `f8759509` (MONO-1). |
| 2026-12-09 | License: MIT OR Apache-2.0 for the whole suite (MONO-5). |
| 2026-12-09 | Benchmark results and the built xs site move to the orphan `bench-data` branch (MONO-8). |
| 2026-12-09 | One toolchain, Rust 1.100.1, and one version of every dependency across the suite (MONO-2). |
| 2026-12-09 | xxplorer's GPUI patches ship as a committed vendored crate, not a local override (MONO-2). |
| 2026-12-09 | mkit follows its `main`; its exact serde_json pin is a follow-up (MONO-13). |
| 2026-12-09 | Known advisories are ignored in `deny.toml` only with the story that removes them (MONO-12, MONO-13). |
| 2026-12-09 | One CI workflow picks the projects a change touches, plus their path dependents (MONO-4). |
| 2026-12-09 | The multicall binary is a separate crate behind a feature, not a mode of each tool: the tools' own builds and tests do not change (CONTRACT-3). |
| 2026-12-11 | New project `xsh`: a per-machine daemon (a systemd service) with a post-quantum transport that carries the suite's traffic without ssh. Principle 5 becomes "ssh or xsh"; ssh stays supported everywhere ([xsh/backlog-daemon.md](tools/xsh/backlog-daemon.md)). xsh is also an interactive shell for people (`xsh HOST`). |
| 2026-12-15 | xc's limits against archive bombs (EXT-4) live in the engine and are on for every extraction, not only the CLI's: 1,000× past 1 GiB, the destination's free space, 1,000,000 members, 256 levels, 256 MiB per decoder. Fixed-size totals stay off by default, since the ratio stops bombs and a fixed size would stop big restores. A job asks before going past one only when its request says so (`Limits.ask`), so a job nobody watches fails instead of waiting. |
| 2026-12-15 | xc encrypts with stock age (owner's choice), through the upstream `age` crate 0.13.0 with its `legacy` feature for X25519. Post-quantum recipients (`age1pq1…`) are the ones to use. X25519 works with a warning; a mix is refused, because the classical key would undo the post-quantum one. The whole tar goes inside the age file, so names and sizes are hidden; other formats inside age, manifests, signing and splitting wait. Keys reach the engine through a thread-local scope, like ZIP passwords, so engine jobs such as xxtract can't take one yet (API-6). Encryption is a preview until CR1.5's outside review. | Stock recovery with `age -d \| tar -x`, and xxbackup already chose age. The thread-local keeps keys out of serialized job requests. See [xc/docs/encryption.md](xc/docs/encryption.md). |
| 2026-12-20 | MONO-7: the C++ xs is retired to `legacy/xs-cpp/`, its file manager contract (`xs --app`) and the SFTP plan (SF-*) with it, and C++ work stops. The Rust engine is the only `xs`; `xs-rs` remains as a link and a release-asset name for compatibility. |
| 2026-12-22 | xs, xc and xxplorer are the main apps and stay at the top of the repository. The other desktop apps move to `apps/`, the other tools to `tools/` (§3.3). This replaces the `crates/engine`, `cli`, `gui` target. |
| 2026-12-22 | xs and xxplorer binaries come from one release: a `v*` tag builds both for Linux (x86-64, ARM64) and macOS (universal) in `.github/workflows/release.yml` and publishes them on GitHub. They are unsigned until xs K20's keys and an Apple certificate exist. |
| 2026-12-23 | QH-5: tools share a machine's cores through a lease table (`x_hosts::leases`, SQLite in the runtime folder), not through one process. xdis's workers yield to jobs of the same or a higher priority. An interrupted xdis or xd run exits with the suite's 20, not 130. |
| 2026-12-23 | New desktop app `xxv`, a GPUI app for xv with xxplorer's design, in `apps/xxv/`. Its plan takes over from `backlog-xv.md` under the same story IDs. |
| 2026-12-23 | `blackbird-tokens` supplies the suite's palettes, tint and bundled fonts to Blackbird and the xv viewer without pulling GPUI into xv. See [xxv G0](apps/xxv/plan.md#g0--groundwork). |
| 2026-12-24 | `x-block` is the suite's one reader of drives: what lies on what, and how busy each is. `HostSampler` and xtop use it, and `xdisk` will. |
| 2026-12-24 | Pages for language models (backlog-LLM.md, D1 to D5): hand-written once, in `docs/llm/`, one short file per tool; `llms.txt` and the combined file are made from them; each tool will print its own page with `--help-llm`. |
| 2026-12-26 | `xsum` separates "differs" (1) from "could not check" (3, 65 to 77). `xt` refuses to wait more than 24 hours without `-y` also for a duration, and its stopwatch needs a terminal. `xdis run` still exits 0 when only files that failed earlier are left (LLM-G1, G2, G12). |
| 2026-12-27 | zbus 5.19 is built from a patched copy in `xxplorer/vendor/` (`xxplorer/scripts/patch-gpui.sh`): it carries the fix for RUSTSEC-2026-0724 over from zbus 6.9, as zbus 5 has no release with it and ashpd, accesskit, ksni and oo7 need zbus 5. The advisory isn't ignored in `deny.toml`; cargo-deny doesn't look at copies. The copy goes once nothing needs zbus 5. |

### Open questions

1. Does the multi-call binary (CONTRACT-3) earn its keep, given the tools' different dependencies?
   Built: it is 25 MB where the six tools are 40.9 MB, and one copy keeps them at one version. Its
   cost is that every machine needs xc's and xs-rs's libraries, and an xdis worker over ssh gets
   the whole file. It stays optional.
2. Should `xq`'s daemon and xdis's coordinator become one process once XQ-7 lands?

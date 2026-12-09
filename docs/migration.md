# Migration: work left in the pre-monorepo repositories

Written 2026-12-09 for MONO-9 (`plan.md`). The projects were imported into xcalibur as snapshots of
their working trees. Their histories, branches and worktrees stay in
`~/Projects/.pre-xcalibur/<name>` on the owner's machine until every row below has a decision.

**The decisions below are proposals.** The owner confirms or changes each one; this file records
the answer. When every row is decided and the ports are merged, `.pre-xcalibur` is tarred to backup
storage and the old GitHub repositories are archived with a pointer to xcalibur.

Legend:
- **In xcalibur**: already in the snapshot. Nothing to do.
- **Port**: replay the branch's commits onto xcalibur as a patch series
  (`git format-patch main..BRANCH` in the old repository, then `git am --directory=<folder>` here)
  once the work on it is finished.
- **Archive**: keep the commits but do not port them. Local-only branches are pushed to the old
  GitHub repository under `archive/<branch>` first, so they survive this machine.
- **Drop**: already merged into the snapshot's branch, or superseded. Nothing is lost.

37 of the 61 branches are fully merged into their repository's default branch: **drop**. The 24
that are not are listed here.

## Active work (December): port

| Repository | Branch | Ahead / behind default | Pushed | Worktree | What it holds | Proposed |
|---|---|---|---|---|---|---|
| xsyncv4 | `xdo/v1` | 12 / 0 | no | `.pre-xcalibur/xsyncv4/.claude/worktrees/xdo-pin` | XDO-nn stories for xdis's xs-rs pin (XDO-03 small-transfer cost, plan-xdo notes); last commit 2026-12-09 | Port to `xs/` when the xdis pin work settles |
| xsyncv4 | `features/f1-zfs-journal` | 7 / 37 | yes | `.pre-xcalibur/xsyncv4/.claude/worktrees/f1-zfs` | F21 `--pack`/`--unpack` through xc, crypto measurements K8/K25/K37/K38/K40 | Port to `xs/`; rebase on 37 newer commits first |
| xsyncv4 | `mount/serve-fs` | 5 / 72 | yes | `.pre-xcalibur/xsyncv4/.claude/worktrees/mount` | xs-mount E3–E5: block cache, reconnect, tray app, installer | Port to `xs/`; rebase on 72 newer commits first |
| xsyncv4 | `rs/p2` | 3 / 43 | yes | `/tmp/claude-1000/…/wt-dry` (scratch) | Hardware probe in the handshake (H1), `backlog-hardware.md`, `backlog-usability.md` | Port to `xs/`; the scratch worktree will not survive a reboot |
| xsyncv4 | `codex/sftp-helper-platform-verify` | 1 / 221 | yes | `~/.codex/worktrees/sftp-helper-platform-verify/xsyncv4` | Verifies managed helper installs on ARM64 Linux and macOS | Port to `xs/` if still wanted |
| xxplorer | `main` | 2 / 0 vs `m6-devices-network-archives` | yes | — | xxplorer 0.2.0 release with Linux and Windows preview builds; Windows smoke target | Port to `xxplorer/` (the snapshot is of `m6`, which lacks these two commits) |
| xxplorer | `codex/windows-port` | 2 / 0 | yes | `~/.codex/worktrees/xxplorer-windows/xxplorer` | Same two commits as `main` | Drop once `main` is ported |
| xv | `publish` | 1 / 0 | no | — | Viewer, Linux and macOS servers, pairing, M2 milestone; 2026-12-09 | Compare with the snapshot (which includes xv's uncommitted work), then port what is missing |

## Snapshotted: already in xcalibur

| Repository | Branch | Note |
|---|---|---|
| xsyncv4 | `docs/readme-overhaul` | The snapshot's source, with its uncommitted changes. `rs/` came from `main` at `f8759509`. |
| xc | `seekable-tar-zst` | The snapshot's source (11 commits ahead of `main`, plus uncommitted work). |
| xxplorer | `m6-devices-network-archives` | The snapshot's source. |
| xdis, xv, xtop | `main` | The snapshot's source. |
| xxtract | — | Had no commits; everything is in the snapshot. |

## October lab and research branches (xsyncv4): archive

These are experiments and lab loops from October, most with worktrees on another machine
(`/Users/sanjee/…`). Their results are summarized in `xs/experiment-results.md`,
`xs/analysis-20261022T1418Z.md` and the backlogs.

| Branch | Ahead / behind | Pushed | Last commit | Proposed |
|---|---|---|---|---|
| `lab3/compress-study` | 189 / 232 | no | 2026-10-23 | Archive (push to `archive/`) |
| `vps-lab` | 172 / 232 | no | 2026-10-22 | Archive (push to `archive/`) |
| `lab/auto-engineer` | 105 / 232 | no | 2026-10-23 | Archive (push to `archive/`) |
| `dev-view` | 79 / 232 | no | 2026-10-19 | Archive (push to `archive/`) |
| `dash/exploration-tree` | 69 / 232 | no | 2026-10-21 | Archive (push to `archive/`) |
| `lab/nightly-loop` | 56 / 232 | no | 2026-10-21 | Archive (push to `archive/`) |
| `engineer-github` | 53 / 232 | no | 2026-10-19 | Archive (push to `archive/`) |
| `claude/compress-study-7c9ca6` | 17 / 232 | no | 2026-10-23 | Archive (push to `archive/`) |
| `auto-cpp` | 12 / 233 | yes | 2026-10-21 | Archive |
| `cpp/competitive` | 8 / 233 | yes | 2026-10-22 | Archive (C++ engine; see MONO-7) |
| `docs/rs-readme` | 3 / 233 | yes | 2026-10-19 | Archive |
| `auto-rs` | 2 / 156 | yes | 2026-10-22 | Archive |
| `claude/p2p-prototype` | 2 / 232 | no | 2026-10-22 | Archive (push to `archive/`) |
| `experimental` | 2 / 233 | yes | 2026-10-19 | Archive |
| `tunables` | 2 / 273 | no | 2026-10-14 | Archive (push to `archive/`) |

## Other things in `.pre-xcalibur`

| What | Where | Proposed |
|---|---|---|
| 142 MB benchmark samples, too large for GitHub | `.pre-xcalibur/xsyncv4/benchmarks/results/lab/E3g-output/20261014T220728Z-E3g-output/samples.jsonl` | Attach to a GitHub Release of the `bench-data` branch, or keep only in the backup tarball |
| Built artifacts (`target/`, `build*/`) | every project | Drop with the tarball |
| `third_party/gpui-pre-linux`, `third_party/mkit` | xxplorer, xxtract | Regenerated by the scripts; drop |

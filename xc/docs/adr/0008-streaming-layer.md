# 0008 — A streaming layer under the jobs

Accepted 2026-12-24. Backlog: LIB-1 to LIB-18, in the [library plan](../../plan-library.md).

## Context

A job writes or reads a whole archive. A backup program such as xxbackup decides about each member
instead: where a part ends, what to leave out because an earlier backup has it, and where in a part a
file is, so that it can be restored alone. The code for that existed in `tarball` and `entry`, which
follow the options of GNU tar and are hidden, because they change with `xct`.

## Decision

- **`xc_core::stream` and `xc_core::restore` are public and supported.** They write a tar member by
  member (`tar`), in parts (`part`) and independent frames (`frame`), find files (`walk`), describe them
  (`meta`), hash them on the way (`tap`), check a part (`verify`) and put members back (`restore`).
- **There is one implementation.** The hidden modules hold the code for headers, attributes and
  extraction, and jobs, `xct` and the streaming layer all use it. `tarball`, `entry` and
  `codec::Encoder` stay hidden: a program that needs something of them asks for it here.
- **xc knows nothing of backups.** The layer has members, parts, frames and digests. Snapshots, chains,
  retention, catalogs and what a digest is compared with belong to the program. Its own data goes in
  records of its own (`MemberMeta::add_record`) or in the last members of a part
  (`PartWriter::trailer`).
- **What it writes is standard.** A part is a PAX tar in frames that `zstd` or `xz` decompresses, and a
  file in several parts is a GNU multi-volume tar. The tests read them with those programs.
- **It keeps the contracts of jobs.** It blocks, reports through values and callbacks, checks for
  cancellation and pause, prints nothing, returns typed errors and holds a bounded part of an archive in
  memory.
- **It doesn't need libarchive.** `--no-default-features` leaves libarchive and `rar` out. CI tests that
  build, with `examples/mini_backup.rs` as the contract with programs that use the layer.

## Consequences

- Changes to these modules follow the [stability policy](../api-stability.md). Structs that may grow are
  `#[non_exhaustive]`, and so are made with a constructor.
- A fix in the shared code reaches `xc`, `xct` and backups at once, and so does a mistake. The
  interoperability tests of all three run for every change.
- Something that only backups need is weighed against the third point before it comes in.

## Alternatives considered

- **Supporting `tarball` and `entry` as they are.** Every option of GNU tar would be part of the promise.
- **A crate of its own.** It would share nearly all of `xc-core`, and the crates would have to be released
  together.
- **An asynchronous API.** [ADR 0004](0004-threads-not-async.md) covers it. A program that is
  asynchronous runs the layer on a thread.

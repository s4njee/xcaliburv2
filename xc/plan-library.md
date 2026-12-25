# xc-core as a library for xb — plan

Plan date: 2026-12-06. Based on the current source (`crates/xc-core`), the
[backlog](backlog.md), the [integration guide](docs/integration.md) and the
[API stability policy](docs/api-stability.md). The consumer is **xb**
(`~/Projects/xb`), a backup program whose own plan is
[`apps/xxbackup/plan.md`](../apps/xxbackup/plan.md). xb stores backups as standard `.tar.zst`
and `.tar.xz` parts with a BLAKE3 manifest, and uses xc for everything that
touches tar, codecs, walking and restoring.

The question this plan answers:

> Can xb build a streaming, multi-threaded, bit-rot-resilient backup
> writer and a random-access, salvaging restorer entirely from supported
> `xc-core` APIs, without copying engine code and without xc gaining any
> backup concepts (snapshots, retention, catalogs)?

## Short answer: no rewrite, but a new supported layer

xc does **not** need to be turned from a CLI into a library. That happened
in E0 and E1 of the backlog. `xc-core` is already an embeddable engine with
no terminal I/O, per-job cancellation, typed events, errors and results,
questions, capabilities, browsing, and an out-of-process worker. The
`xc` and `xct` binaries are frontends on top of it.

The gap is **altitude**. The supported API works on whole archives
(`Request::Create { sources, … }`, `Request::Extract { … }`). xb needs to
drive the layer underneath:

- write one member at a time and learn where it landed;
- hash the bytes as they go in;
- cut compression frames and parts where it chooses;
- read a single member from the middle of a compressed part;
- resynchronize after damage;
- restore one member, with full metadata, to a path it chooses.

Most of that code already exists, in modules marked `#[doc(hidden)]`
(`tarball`, `entry`, `entry::extract`, `codec::Encoder`,
`tarball::volume`). They are shaped around GNU tar options and are free to
change in any release.

So the plan is to **promote, generalize and stabilize a streaming layer**
under a new supported module family, `xc_core::stream`. The rules:

1. **One implementation.** The `Create`, `Extract` and `Test` jobs, and
   `xct`, are re-based on the new layer over time. xc does not keep two tar
   writers.
2. **No backup concepts in xc.** Snapshots, manifests, dedup, retention,
   encryption key management and parity stay in xb. xc provides mechanisms
   (offsets, frames, taps, resync, restore). It sets no policy. This keeps
   the backlog's non-goal ("Backup management … belongs to a backup
   product") intact.
3. **Standard output only.** Everything the layer writes is readable by
   GNU tar, bsdtar, `zstd` and `xz`, as today.
4. **Same contracts as the job API.** Cancellation through `cancel`,
   warnings through `diagnostics`, typed `Error`s, no terminal output,
   `Send` types, bounded memory.

---

## Starting point

| Needed by xb | Exists today | Gap |
|---|---|---|
| Write tar members one at a time from an iterator | `tarball::create_streaming` (hidden) takes an iterator of `Source` with `CreateSettings`, `completed_source` callback, `HeaderVisitor` | Hidden; reports a source index, not member offsets; only filesystem `Source`s, not caller-supplied bytes; no custom PAX records |
| Compression with levels | `codec::Filter::encoder` → `Encoder` (hidden) | One continuous stream per archive, single-threaded; no frame cutting, seek table or frame offsets |
| Multi-threaded compression | — | Backlog CRT-3, not started |
| Splitting into parts | `tarball::volume` (hidden) handles GNU/PAX multi-volume for `xct -M` on uncompressed media | Uncompressed tar only; part rollover is driven by media size and prompts, not by a caller |
| Random access into `.tar.zst` / `.tar.xz` | `browse::ArchiveIndex` and `MemberReader` | A compressed tar is decoded in full to open it; no seek tables or xz index use |
| Salvage after damage | `Request::Salvage` and `xc extract --salvage` (VER-3) for tar, seekable zstd, ZIP; 7z and RAR as far as libarchive goes | Whole archives in files only; no damage map for a caller, and xz blocks are not resynchronized |
| Verify | `Request::Test` job | Whole archive, pass or fail; no per-frame or per-member damage map; no BLAKE3 (VER-4) |
| Walk with exclusions and full metadata | `entry::source_walk`, `WalkSettings`, `WalkDecision` (hidden) | Hidden; `Entry` carries only path, kind, size, mode, mtime; xattrs, ACLs, owners and times are gathered inside the tar writer instead of in the walked item |
| Restore members with metadata, confined | `entry::extract::Extractor`, `ExtractPolicy`, `Restore` (hidden) | Hidden; policy is GNU tar flags; takes `Entry` (thin), so restoring from xb's manifest needs the tar header |
| Detect source changes while reading | `SourceFailure::{Shrunk, Changed}`, `read_failure` reporter | Works, but reported through a callback in the writer, not in a per-member result |
| Atomic publication | `write_output` / `Sink` (hidden) | Per archive; xb needs it per part |
| Build without libarchive | `default-features = false` | Not covered by a CI job |

Relevant existing backlog items that this plan completes or depends on:
CRT-3 (multi-threaded compression), CRT-6 (reproducible archives), CRT-7
(size estimate), VER-1 (test), VER-3 (salvage), VER-4 (member checksums),
PLT-1 (macOS), PLT-2 (vendored codecs), SEC-1 (fuzzing).

---

## Target shape

New supported modules, all `pub` and documented, listed in the API
stability table by LIB-18:

| Module | Holds |
|---|---|
| `stream::meta` | `MemberMeta`: the complete, format-neutral description of a member (LIB-8) |
| `stream::walk` | `Walker`: a streaming, sorted, filtered walk that yields `MemberMeta` (LIB-9) |
| `stream::tar` | `TarWriter` (LIB-1, LIB-5, LIB-10) and `TarReader` / `MemberReader` (LIB-11, LIB-13) |
| `stream::frame` | `FramedEncoder`, `FrameTable`, `SeekableDecoder` (LIB-2, LIB-3, LIB-6, LIB-13) |
| `stream::part` | `PartWriter`: tar + framed codec + atomic publication, rolling over at member boundaries (LIB-4) |
| `stream::tap` | `Tap` trait and a BLAKE3 tap for written and read member data (LIB-7) |
| `stream::verify` | Frame, header and member verification with a damage map (LIB-14) |
| `restore` | `Restorer`: confined, metadata-faithful restoration of individual members (LIB-12) |

A sketch of how xb would use it (illustrative, not final):

```rust
use xc_core::stream::{part::{PartWriter, PartSettings}, walk::Walker, tap::Blake3};
use xc_core::codec::Filter;

let mut parts = PartWriter::new(PartSettings {
    filter: Filter::Zstd,
    level: Level::Adaptive(..),          // or Level::Fixed(3); may change per frame
    frame_size: 4 << 20,                 // independent frames every 4 MiB of input
    target_part_size: 256 << 20,         // roll over at the next member boundary
    threads: 7,
    open_part: &mut |seq| repo.create_part_temp(seq), // xb chooses names and storage
})?;
for item in Walker::new(roots, walk_settings).sorted_by_name() {
    let item = item?;                                   // MemberMeta + disk path
    if parent.unchanged(&item.meta) { manifest.reuse(&item); continue; }
    let mut hash = Blake3::new();
    let record = parts.append_file(&item, &mut [&mut hash])?; // MemberRecord: part, offsets, frames, change status
    manifest.store(&item, record, hash.finish());
}
parts.append_bytes(".xb/part.json", &part_catalog, |seq| ...)?; // per-part trailer, via hook
let finished: Vec<FinishedPart> = parts.finish()?;     // each: path, size, frame table
```

---

## How to read this plan

The format matches the [engine backlog](../docs/legacy/xc/backlog.md): **Why**, **Scope**, **Done
when**, a priority and a size. **P0** is needed for xb's first milestone
(M1). **P1** is needed for xb v1.0. **P2** is depth. Sizes: **S** days,
**M** one to two weeks, **L** several weeks. "xb:" names the xb stories that
wait on each item.

---

## E-LIB1 — Writing

### LIB-1 — Streaming tar writer with member records · P0 · L

**Why:** xb decides file by file what to store, needs to know exactly where
each member landed (part, header offset, data offset, frames) to write its
manifest, and must add its own members (`.xb/part.json`). The hidden
`create_streaming` takes a whole iterator, reports only a source index, and
takes only filesystem sources.

**Scope:** `stream::tar::TarWriter<W: Write>` with:

- `append_file(&WalkItem, taps) -> MemberRecord` for a filesystem source,
  using the existing open/read/`Complete` logic, sparse detection, and
  O_NOATIME handling;
- `append_reader(&MemberMeta, &mut dyn Read, taps) -> MemberRecord` for
  caller-supplied content of known size;
- `append_bytes(name, &[u8], meta)` for small generated members;
- `append_link(&MemberMeta, target)` to write a hardlink member to a path
  earlier in the same stream (xb's in-part dedup);
- `extra_pax: Vec<(String, Vec<u8>)>` on any member, for vendor records
  such as `XB.blake3`. Names are validated (no reserved keys);
- `finish()` writes the end-of-archive blocks and returns the inner writer.

`MemberRecord` holds the header offset, data offset, end offset (all in
uncompressed stream bytes), the member size as stored, the PAX records
written, and the change status from LIB-10.

The default dialect is PAX with nanosecond times. GNU and ustar stay
available. `tarball::create_streaming` and the `Create` job become thin
wrappers over `TarWriter`, so xc keeps one writer.

**Done when:** offsets in `MemberRecord` match an independent parse of the
output for the fixture trees; GNU tar 1.35 and bsdtar extract the output
identically to today's `xc create`; the existing CLI and `xct` tests pass
unchanged on top of the new writer; memory stays bounded for 10M
members (no per-member state kept beyond the hardlink map).

### LIB-2 — Framed encoder with a seek table · P0 · M

**Why:** independent compression frames are what make a backup survive bit
rot and allow single-file restore from the middle of a 1 GiB part. Today
an `Encoder` is one continuous stream.

**Scope:** `stream::frame::FramedEncoder<W>`:

- **zstd:** a new frame (with the content checksum enabled) every
  `frame_size` bytes of input, and on demand with `cut()` (for example
  before a large member). On `finish()`, append a seek table in the
  [zstd seekable format](https://github.com/facebook/zstd/blob/dev/contrib/seekable_format/zstd_seekable_compression_format.md)
  as a skippable frame. Standard `zstd -d` ignores it.
- **xz:** independent blocks of `frame_size` (`lzma_block_encoder` or the
  multi-threaded encoder's `block_size`), whose offsets the xz index already
  records, with CRC64 or SHA-256 checks.
- **gzip and bzip2:** concatenated members and streams, giving
  frame boundaries without a seek table (P2, for completeness).
- **Per-frame level:** `set_level(n)` applies from the next frame.
- **Reporting:** every frame produces a `FrameRecord { compressed_offset,
  compressed_size, uncompressed_offset, uncompressed_size }`, delivered
  through a callback and collected in a `FrameTable` returned by `finish()`.
  `FrameTable` serializes (serde) so xb can store it in its manifest.

`Filter::encoder` stays for single-stream use, and a frame size of
"unbounded" makes `FramedEncoder` equivalent to it.

**Done when:** `zstd -t`, `zstd -dc`, `xz -t` and `xz -dc` (current
Debian and Arch versions) accept every output; the seek table round-trips
with the reference `contrib/seekable_format` reader; frame boundaries
in the reported table match an independent frame walk; the size overhead
at 4 MiB frames on the benchmark corpus is measured and documented in
`docs/performance.md`.

### LIB-3 — Multi-threaded framed compression · P0 · M

**Why:** xb's backups must be limited by disks, not by one core. Since
frames are independent, they compress in parallel with no loss of
compatibility. This delivers backlog **CRT-3** for zstd and xz.

**Scope:** `FramedEncoder` takes a thread budget. Input is cut into frames,
compressed on a pool of worker threads, and written in order, with bounded
in-flight memory (`threads × frame_size × 2`). Cancellation is checked per
frame. The `Create` and `Compress` jobs gain a `threads` field, defaulting
to 1 so that output stays unchanged until a caller opts in. For xz
single-stream output (no frames), use `xz2::stream::MtStreamBuilder`. The
`Bytes` progress events stay truthful (input counted when consumed,
output counted when written).

**Done when:** zstd and xz at default levels scale at least 6× on 8 cores
(CRT-3's target) on the benchmark corpus; output is byte-identical
regardless of the thread count, for a given frame size and level; cancel
latency stays under 250 ms (the `cancel_latency` test gains threaded cases).

### LIB-4 — Part writer: roll over at member boundaries · P0 · M

**Why:** xb's parts must each be a complete, standalone `.tar.zst`. The
writer has to end the tar stream, finish the codec, write the seek table and
publish atomically, then start a fresh part. It should do this at a member
boundary once a size target is reached, at the caller's request.

**Scope:** `stream::part::PartWriter` composes `TarWriter` over
`FramedEncoder` over a caller-provided sink:

- `open_part(seq) -> Box<dyn PartSink>` is a callback, so xb owns names,
  directories, encryption wrappers (an age writer is just another `Write`)
  and remote storage. A `PartSink` has `write`, `commit` (fsync and
  atomic rename for files) and `abort`. A file-backed implementation
  generalizes today's `write_output`/`Sink::File` temp-file-and-persist
  logic, including fsync of the file and its directory.
- **Rollover:** checked before each member against a target compressed or
  uncompressed size (the caller chooses which). It can also be forced
  with `roll()`.
- **Trailer hook:** `before_close(&mut TarWriter, &PartSummary)`, so xb can
  append `.xb/part.json` as the last member of each part with the part's
  final member list.
- **Results:** every `MemberRecord` carries its part sequence number.
  `finish()` returns the `FinishedPart`s: sequence, sink result, sizes,
  `FrameTable`, member count.

**Done when:** each part produced from the fixture trees extracts alone
with `zstd -dc part | tar -x`; a fault injected at every write and commit
leaves no published partial part; an abort or cancel removes the
temporary part.

### LIB-5 — Members that span parts · P0 · M

**Why:** a 50 GiB VM image must not force a 50 GiB part. xc already writes
and reads GNU and PAX multi-volume continuations for `xct -M`, but only on
uncompressed media driven by media size and prompts.

**Scope:** generalize `tarball::volume::Tracking` so that `PartWriter` can
split a member's data across parts with a continuation header (`GNU.volume.*`
PAX records, and the GNU `M` type for the GNU dialect). The split point is
frame-aligned. Each segment gets its own `MemberRecord` with its byte range
in the file and its taps (so xb can hash per segment and per file). On the
read side, `MemberReader::spanning(segments)` (LIB-11) reassembles them.
`xct -M` moves onto the generalized code.

**Done when:** a 20 GiB file at 256 MiB parts round-trips through
`PartWriter` and LIB-11; GNU tar `-xM` reassembles it from the
decompressed parts; `xct`'s multi-volume tests still pass.

### LIB-6 — Seekable decoder for framed parts · P0 · M

**Why:** restore, `xb cat` and FUSE reads need a byte range of a member
from the middle of a part without decoding everything before it. Today
`browse` decodes a compressed tar in full to open it.

**Scope:** `stream::frame::SeekableDecoder<R: Read + Seek>`:

- built from the seek table at the end of a zstd part, from the xz index,
  or from a caller-supplied `FrameTable` (xb has one in its manifest even
  if the part's tail is damaged);
- implements `Read + Seek` over the uncompressed stream, decoding only the
  frames it touches, with an optional small LRU cache of decoded frames
  (the size is the caller's choice; FUSE needs it, restore does not);
- falls back to sequential decoding for parts without a table.

`browse::ArchiveIndex` uses it, so a `.tar.zst` with a seek table opens by
reading headers only, like an uncompressed tar. The `Access` enum reports
this.

**Done when:** reading 1 MiB at a random offset of a 1 GiB part decodes at
most two frames (counted by a test hook); `ArchiveIndex::open` on a framed
`.tar.zst` reads less than 5% of the part for a tree of 1 MiB files; the
decoder is fuzzed (SEC-1 gains a target).

### LIB-7 — Content taps (BLAKE3 while writing and reading) · P0 · S

**Why:** xb hashes every file with BLAKE3 from the same bytes that were
stored, in one read. It verifies the same way on restore. This also
delivers backlog **VER-4**.

**Scope:** a `stream::tap::Tap` trait (`update(&[u8])`, `finish() ->
Digest`), applied by `TarWriter` to member data as written (after sparse
handling, over the logical content) and by `MemberReader` as read.
Built-in taps: BLAKE3 (behind a default-on `blake3` feature), SHA-256 and
CRC32. Taps run on the reading thread, so with LIB-3 they parallelize
across members.

**Done when:** digests match `b3sum` and `sha256sum` on fixture files,
sparse files included; overhead at 1 GB/s input is measured and below 10%
of one core per GB/s.

---

## E-LIB2 — Metadata and walking

### LIB-8 — A complete, stable member metadata model · P0 · M

**Why:** xb's manifest must describe each file fully, compare it with the
next run's walk without opening the file, and restore it without a tar
header. Today `entry::Entry` has only path, kind, size, mode and mtime. The
rest is collected inside the tar writer (`tarball::metadata`) and the
extractor.

**Scope:** `stream::meta::MemberMeta` (serde, `Send + Sync`,
`#[non_exhaustive]`):

- the path as raw bytes and the kind (file, dir, symlink, hardlink, char or
  block device, FIFO);
- size, mode, uid, gid, user and group names;
- atime, mtime, ctime and birthtime, in nanoseconds;
- the link target, `rdev`, and the sparse map;
- xattrs (raw names and values), POSIX ACLs (access and default), the
  SELinux label, file flags (`chattr`, `chflags`);
- identity: device, inode, nlink.

It provides a lossless conversion to and from PAX records (the same
mapping `tarball::metadata` uses today), and a conversion from `std::fs`
plus the extra syscalls. `browse::EntryInfo` gains a `meta()` accessor.
xc's reader, writer, walker and restorer all use this one type.

**Done when:** `MemberMeta → PAX → MemberMeta` is lossless for every field
on the fixture tree (property test); a walk, a write and a read of the same
file give equal `MemberMeta` (except atime when not preserved).

### LIB-9 — Walker API · P0 · M

**Why:** xb walks millions of files, merge-joins the walk against the
previous snapshot's manifest sorted by path, and needs exclusions that match
what users expect from backup tools.

**Scope:** `stream::walk::Walker`, a streaming iterator of
`Result<WalkItem>` (disk path, archive path, `MemberMeta`), built from the
hidden `source_walk`:

- a **sorted order** by raw path bytes, so it merge-joins with xb's sorted
  manifests (the existing `DirectoryOrder::Name` made deterministic and
  documented);
- **exclusions:** glob and gitignore-style patterns (anchored, `**`,
  negation), per-directory ignore files with a caller-chosen name
  (`.xbignore`), `CACHEDIR.TAG` (`exclude_caches`), the `nodump` flag,
  file size limits, and a caller predicate before and after stat (the
  existing `WalkDecision`);
- **filesystem options:** one-file-system, follow symlinks (never, roots
  only, always), cross-device reporting, and outputs to leave out by
  (device, inode);
- **errors:** unreadable directories and entries are reported as items,
  never as a walk abort;
- **memory:** bounded by depth × the largest directory, not by tree size.

**Done when:** the order is identical across runs and filesystems for the
same names; each exclusion type has tests, including gitignore edge
cases from git's test suite; RSS for a 10M-file walk stays under 64 MiB
plus the largest directory.

### LIB-10 — Source change detection as a member result · P0 · S

**Why:** a backup must say exactly which files changed while being read.
xc detects this today (`SourceFailure::{Changed, Shrunk}`), but reports it
through a writer-level callback and, without one, aborts.

**Scope:** `MemberRecord.source: SourceStatus` (`Consistent`,
`Changed { before, after }`, `Shrunk { stored, padded }`, `ReadError {
offset, error }` with zero fill). The caller decides what to do. With
`append_file_retry(n)`, the writer re-reads a changed file up to n times
before reporting it. Nothing aborts the stream except output errors and
cancellation.

**Done when:** a concurrent writer appending to, truncating and replacing a
file during backup produces each status, and the archive stays valid.

### LIB-15 — Resource budget and pause · P1 · S

**Why:** xb runs hourly in the background on laptops. It needs a hard
thread and memory budget and must pause cleanly.

**Scope:** a `Budget { threads, memory }` accepted by `FramedEncoder`,
`PartWriter` and `Walker`, with xz MT memory limits applied. A
`cancel::PauseToken` (beside `CancelToken`) blocks work at the next frame
or member boundary until resumed, with no open partial writes beyond the
current part's temp file.

**Done when:** RSS stays within the memory budget on the benchmark corpus;
a paused job makes no progress and resumes with identical output.

### LIB-16 — macOS metadata in the stream layer · P1 · L

**Why:** xb's Time Machine parity means macOS users. This narrows backlog
**PLT-1** to what xb needs first.

**Scope:** `MemberMeta` on macOS: birthtime, `chflags`, `com.apple.*`
xattrs including resource forks and Finder info, extended ACLs (the
`LIBARCHIVE.xattr` and `SCHILY.acl` style PAX records GNU tar and bsdtar
understand), and APFS clones and sparse files read as regular data. Walk,
write, read and restore all handle them.

**Done when:** a macOS fixture tree round-trips through xc with
Finder-visible metadata intact, on macOS arm64 in CI.

---

## E-LIB3 — Reading, restoring and verifying

### LIB-11 — Member reader at an offset · P0 · M

**Why:** xb's manifest says "this file is at header offset X of part P,
frames k..m". Restore, `cat`, `history` and FUSE need to open exactly that
member, check that it is the one expected, and read it or a range of it.

**Scope:** `stream::tar::MemberReader::at(decoder, header_offset) ->
(MemberMeta, MemberReader)`. It parses the header and its PAX records at
that offset, checks the header checksum, and reads data with
`Read + Seek` (sparse-aware). `MemberReader::spanning(segments)` chains
LIB-5 continuation segments from several parts into one logical reader,
verifying names, offsets and sizes at each joint. Taps (LIB-7) are
applied on read.

**Done when:** reading every member of the fixture parts by offset gives
the same bytes and metadata as a sequential read; a wrong offset gives a
typed `Corrupt` error instead of garbage.

### LIB-12 — Restorer API · P0 · L

**Why:** xb restores selected members, from arbitrary parts, in an order
it chooses, to paths it chooses (original, renamed, "keep both"), with
full metadata, confined to a root. The engine already does this well inside
`entry::extract::Extractor`, but it is hidden, takes a thin `Entry`, and
its policy is a set of GNU tar flags.

**Scope:** `restore::Restorer`, built on the extractor:

- `Restorer::new(root, RestorePolicy)`, where `RestorePolicy` is a
  capability-checked struct: owners (`preserve`, `numeric`, `none`),
  permissions, special bits, times, xattrs, ACLs, SELinux, file flags,
  and sparse handling. It reuses `questions::OnConflict` for conflicts,
  including `Ask` through the job question channel and `replace_if_newer`;
- `restore(&MemberMeta, dest_relative_path, &mut dyn Read) -> RestoreOutcome`;
- `link(&MemberMeta, dest, existing_dest)` creates a hardlink to something
  already restored in this session (xb's deduplicated content);
- deferred directory metadata, applied in `finish()`, as the extractor
  already does (`delay_directories`);
- metadata applied in a fixed order (content, owner, mode, xattrs and ACLs,
  flags, times), with privilege failures collected into a
  per-attribute summary (`Limitations`), not one warning per file;
- confinement, unsafe-path refusal and symlink-escape protection
  unchanged.

The `Extract` job is re-based on `Restorer`.

**Done when:** restoring every member of the fixture tree, in shuffled
order and with renames, through `Restorer` gives a tree equal to `xc
extract`'s (metadata included), as root and as non-root; the confinement
tests in `tests/` run against `Restorer` directly.

### LIB-13 — Salvage: resynchronize after damage · P0 · M

**Why:** a flipped bit in one frame must cost only the members in that
frame. This delivers backlog **VER-3** for tar, zstd and xz, which is
exactly the case xb needs.

**Scope:**

- **Decoders.** `SeekableDecoder` in salvage mode: on a frame error, record
  a `Damage { compressed: Range, uncompressed: Range, cause }` and continue
  at the next frame. It finds the next frame from the frame table, or by
  scanning for the zstd frame magic or the next xz block header, checking
  candidates by decoding.
- **Tar.** `TarReader` in salvage mode: when a header fails its checksum or
  the stream jumps after damage, scan forward block by block for the next
  valid header (checksum, plausible fields, PAX consistency).
- **Results.** The reader reports which members are intact, damaged
  (with the bad ranges in member coordinates) or lost. Damaged member
  data can still be read with the bad ranges zero-filled, at the caller's
  choice.

The `Test` and `Extract` jobs gain a `salvage` option on top.

**Done when:** for 1, 10 and 100 random byte flips in framed fixture
parts, every member not overlapping a damaged frame is recovered
bit-for-bit, and every damaged member is reported with correct ranges;
the same holds without a frame table, at lower speed; the salvage paths
are fuzzed.

### LIB-14 — Verification primitives with a damage map · P0 · S

**Why:** `xb check --read-data` must say which frames, members and bytes
are bad, not only that a part is bad. `Request::Test` answers pass or
fail for a whole archive.

**Scope:** `stream::verify::verify_part(reader, frame_table, expected:
&dyn Fn(&MemberMeta, &MemberRecord) -> Option<Digest>) -> VerifyReport`.
It checks codec checksums per frame, tar header checksums, PAX parsing,
member sizes, and (through taps) caller-supplied expected digests per
member. The report is the LIB-13 damage map plus per-member digest results.
It never writes. `Request::Test` is re-based on it and gains per-member
results (VER-1's "attributed to the right member").

**Done when:** every corruption fixture is detected and attributed to the
right frame and member; a clean verification reads each byte once.

---

## E-LIB4 — Calibration, packaging and stability

### LIB-17 — Compression calibration and estimates · P1 · S

**Why:** xb picks the zstd level that keeps pace with the destination, and
estimates a first backup's size. This is backlog **CRT-7**'s engine half.

**Scope:** `codec::calibrate(sample, filters_and_levels, budget) ->
Vec<Throughput { filter, level, ratio, bytes_per_sec }>`, run on
caller-supplied samples with the real thread budget. A cheap
`codec::looks_incompressible(&[u8]) -> bool` uses known magic bytes plus
an entropy estimate. Estimates report a confidence range.

**Done when:** predicted ratios fall within ±10% of the actual whole-corpus
ratio on the benchmark corpora, and calibration of six levels on a 64 MiB
sample takes under 2 s on 8 cores.

### LIB-18 — Stability, documentation and the lean build · P0 · S

**Why:** xb must not break on every xc commit, and should not link
libarchive for a tar-only use.

**Scope:**

- **ADR 0008** (0007 is about crypto libraries) records the streaming layer: what is promoted, what stays
  hidden, and the "no backup concepts" boundary.
- **Stability policy.** `stream::*` and `restore` are added to the supported
  table in [api-stability.md](docs/api-stability.md), and
  `cargo semver-checks` covers them. Every public item has rustdoc with a
  runnable example.
- **Integration guide.** [integration.md](docs/integration.md) gains a
  "streaming layer" section covering threading, cancellation, taps and
  part sinks.
- **Lean build.** CI builds and tests
  `xc-core --no-default-features`: tar, gzip, bzip2, xz
  and zstd only, with no libarchive or RAR helper.
- **Reference consumer.** An example `examples/mini_backup.rs` does the
  write, index, random-read and salvage cycle end to end, and runs in CI.
  It is the contract test for xb's use.
- **Dependency.** xb depends on xc by path (or git revision) until a
  crates.io release. The workspace version is bumped per the
  [versioning ADR](docs/adr/0005-versioning.md).

**Done when:** the lean build and the example run in CI; semver-checks
covers the new modules; the hidden items xb used during bring-up
(`tarball`, `entry`, `codec::Encoder`) are no longer needed by xb.

### LIB-19 — Read age-encrypted parts in the xc CLI · P2 · M

**Why:** a restorer with an xb repository but without xb should be able to
use `xc` as the "standard tool" too: `xc extract part.tar.zst.age -i
key.txt`. age itself remains the documented path.

**Scope:** an optional `age` feature that adds an envelope `Filter`
detected by the age header. The identity comes from a file or a
passphrase through `questions::Password` and `Secret` (backlog ENC-1 and
ENC-3 rules), and is never taken from argv. Reading only: xb owns
encryption.

**Done when:** `xc list` and `xc extract` read xb's encrypted fixture
parts with an identity file or a passphrase, and a wrong key gives
`WrongPassword`.

---

## How xb's stories map to this plan

| xb story (see `../xb/plan.md`) | Needs |
|---|---|
| REPO-2 parts as standard archives | LIB-1, LIB-2, LIB-4 |
| REPO-3 independent frames, seek table | LIB-2, LIB-6 |
| REPO-5 files larger than a part | LIB-5, LIB-11 |
| REPO-6 self-describing parts | LIB-4 (trailer hook) |
| DEF-2 adaptive level, TM-9 estimate | LIB-2 (per-frame level), LIB-3, LIB-17 |
| DEF-4 incompressible data | LIB-17 |
| DEF-5 default exclusions | LIB-9 |
| BAK-1 full metadata | LIB-8, LIB-9, LIB-16 |
| BAK-2 parallel pipeline | LIB-1, LIB-3, LIB-15 |
| BAK-3 hash while reading | LIB-7 |
| BAK-4 dedup within a part | LIB-1 (`append_link`) |
| BAK-5 files changing during read | LIB-10 |
| INC-1 change detection | LIB-8 (identity fields), LIB-9 (sorted order) |
| RST-3, RST-4, RST-8 restore | LIB-11, LIB-12 |
| RST-7 dump/export | existing `Create` job, LIB-1 |
| INT-2 scrub, INT-3 salvage | LIB-13, LIB-14 |
| ENC-1 encryption | none in xc (any `Write`/`Read` sink); LIB-19 optional |
| TM-4 background behaviour | LIB-15 |
| TM-6 FUSE | LIB-6 (frame cache), LIB-11 |

## Delivery slices

Order matches xb's milestones.

1. **Bring-up (unblocks xb M1 prototyping).** LIB-18's ADR and lean build
   first, then LIB-1, LIB-2, LIB-4, LIB-7, LIB-8. xb can prototype against
   these plus hidden items behind its adapter module.
2. **Complete M1 support.** LIB-3, LIB-5, LIB-6, LIB-9, LIB-10, LIB-11,
   LIB-12, LIB-13, LIB-14, then the rest of LIB-18. The `Create`,
   `Extract` and `Test` jobs and `xct -M` are re-based on the new layer in
   this slice.
3. **For xb v1.0.** LIB-15, LIB-16, LIB-17.
4. **Depth.** LIB-19, and gzip and bzip2 framing from LIB-2.

| Priority | Stories | S | M | L |
|---|---:|---:|---:|---:|
| P0 | 15 | 4 | 9 | 2 |
| P1 | 3 | 2 | 0 | 1 |
| P2 | 1 | 0 | 1 | 0 |

These stories complete backlog items CRT-3 (LIB-3), CRT-7 (LIB-17, engine
half), VER-1 per-member results (LIB-14), VER-3 for tar, zstd and xz
(LIB-13) and VER-4 (LIB-7). They narrow PLT-1 (LIB-16). Mark them in
[backlog.md](backlog.md) when they land.

## Cross-cutting rules

- **Mechanism in xc, policy in xb.** If a feature needs to know what a
  snapshot, retention rule or key is, it belongs in xb.
- **One writer, one reader, one restorer.** Jobs, `xc` and `xct` move onto
  the stream layer. No parallel implementations.
- **Standard bytes.** Any output change is checked against GNU tar,
  bsdtar, `zstd` and `xz` in CI before it lands.
- **Same contracts as jobs.** No terminal I/O, cancellation within
  250 ms, typed errors, `Send` types, bounded memory, and fault injection
  for anything that publishes files.
- **Measured.** Throughput, overhead and memory targets above are checked
  by benchmarks before they are claimed in docs.

## Open questions

1. **Module name and shape.** Should this be `xc_core::stream` inside
   xc-core (assumed here) or a separate `xc-stream` crate that xc-core's
   jobs depend on? A separate crate gives xb a smaller dependency and a
   clearer stability boundary, but costs a workspace split.
2. **Frame size defaults.** Is 4 MiB the right default for zstd frames?
   The trade-off is ratio against damage granularity and random-access cost.
   LIB-2's measurement should decide it, together with xb's FND-2.
3. **Spanning members.** Is a PAX multi-volume continuation (LIB-5) the
   right representation, or should xb store big files as separate segment
   members (`name.000`, `name.001`) that any tar extracts and `cat`
   rejoins? The first is truer to tar; the second is simpler for
   restorers. xb's FND-2 owns the decision, and LIB-5 supports the
   continuation form either way, because `xct` needs it.

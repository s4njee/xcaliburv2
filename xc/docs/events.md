# Progress events

A job reports progress as a stream of typed events (`xc_core::progress::Event`).
The engine never draws anything: the `xc` terminal display is one consumer of
these events, and a GUI is another. This page is the contract for consumers.
`xc --progress=json` writes them to stderr in the suite's NDJSON schema
([docs/events.md](../../docs/events.md)), with the counters at least every
250 ms, also while the job waits for a pipe.

## Delivery

An `Observer` receives every event, in order, on the thread that runs the job,
and must return quickly. To read events on another thread, use
`progress::channel()`:

- Sending never blocks the job. A `Bytes` event replaces a `Bytes` event still
  waiting at the back of the queue.
- While `QUEUE_CAPACITY` (1024) events wait, new `EntryStarted`,
  `EntryFinished` and `Bytes` events are dropped and counted
  (`Receiver::dropped`). Their counters are cumulative, so the next one
  delivered is still correct.
- `Totals`, `Phase`, `Warning`, `Question` and `Finished` are never dropped.

A test drives a consumer that sleeps 2 ms per event against a job emitting
about 6,000 events. The job never waits for it: handing out an event costs
0.2–0.5 µs, about 1–3 ms for the whole job. That is 0.2–0.4% of the job on
a workstation, and up to about 1.3% on a CI runner that finishes the same job
in 80 ms. The test checks the cost per event, which does not depend on how
fast the rest of the job is.

## Events

| Event | Meaning |
|---|---|
| `Totals { entries, bytes }` | The known input byte or entry total. An indexed CLI restore can supply the entry total separately, before the archive reader reports its byte total. |
| `Scan { files, bytes }` | Cumulative regular files and payload bytes discovered during the source walk. The final total is reported separately. |
| `Phase(phase)` | The job entered a phase. The current entry ends; entry progress resumes with the next `EntryStarted`. |
| `EntryStarted { id, path, size }` | An entry started: a source file, an archive member, or a stream. `id` counts from 1 within the job. |
| `Bytes { input, output }` | Cumulative input and output bytes. Creation counts uncompressed input payload, while tar listing and extraction count archive bytes, not each member's size. Both counters only grow. |
| `EntryFinished { id, outcome, entries_done }` | The entry with `id` finished: `outcome` is `Done`; `Failed` when the job records the failure and goes on (`keep_going`); or `Skipped` when a conflict policy or answer left it out. `entries_done` counts finished entries of either outcome. |
| `Warning(warning)` | A condition worth reporting that does not stop the job. |
| `Question(question)` | The job waits for an answer ([jobs](jobs.md#questions)). Never dropped. |
| `Finished(Summary { input, output, entries })` | The job's work is complete. It is the last event of a successful job, and `output` is the final archive or stream size. |

A failed or cancelled job ends without `Finished`; its result, from
`JobHandle::wait`, says why (see [jobs.md](jobs.md#results) and
[errors.md](errors.md)).

Events serialize to JSON as `{"event": "<name>", "data": ...}`, with names
in snake_case: `{"event": "phase", "data": "extracting"}`,
`{"event": "bytes", "data": {"input": 4096, "output": 1200}}`. A warning's
data is tagged by `warning`, such as
`{"warning": "other_filesystem", "path": "mnt"}`.

### Phases

| Phase | Label | Live counts |
|---|---|---|
| `Scanning` | Scanning | none: totals are not known yet. Opening an archive index uses it too, with byte counts |
| `Compressing` | Compressing | entry and byte counts |
| `FinishingCompression` | Finishing compression | output only |
| `FinalizingArchive` | Finalizing archive | output only |
| `StagingConversion` | Extracting files for conversion | none. Counts start when the new archive is encoded |
| `StagingForRar` | Staging inputs for rar | none (external) |
| `CompressingWithRar` | Compressing with rar | none (external) |
| `VerifyingRar` | Verifying RAR archive | none (external) |
| `Reading` | Reading | entry counts and, for tar, archive input bytes (list and test) |
| `Extracting` | Extracting | entry counts and, for tar, archive input bytes |
| `FinishingExtraction` | Finishing extraction | final counts while deferred hard links and directory metadata are restored |
| `Decompressing` | Decompressing | byte counts |

After an external phase, the job no longer has live input counts, rates or
ratios. `Phase::is_external` says which phases these are.

## Guarantees

These are the archive-creation guarantees from PROG-1..3 in [plan.md](../plan.md), checked as
properties of the stream in `crates/xc-core/tests/progress_events.rs` for
tar, gzip, bzip2, xz, Zstandard, ZIP and 7z, with complete and coalesced
streams:

- `Totals` comes first, is exact, and never changes. `Finished.input` equals
  it.
- `Bytes.input` and `Bytes.output` never decrease, and input never exceeds
  the total.
- Entry ids count up. With a complete stream, every `EntryStarted` is
  finished before the next one starts.
- Reading all input is not completion. After the last entry, the stream
  reports `FinalizingArchive` before `Finished`, so a display shows a
  finalizing state, not 100% done.
- A solid encoder (7z) reports no output before `FinalizingArchive`, so no
  ratio is invented while it buffers.
- An external helper (RAR) reports phases, not per-entry bytes.

Readers can finish without consuming trailing archive padding. Archive index
scans can skip payloads, so their counters describe progress through the
archive, not the bytes necessarily read from disk.

## Computing rate, percent and ratio

`progress::Meter` folds events into the numbers a display shows, so the CLI
and a GUI agree:

- `percent()`: whole percent of the expected input, never above 100.
- `rate`, after `sample(now)`: smoothed input throughput. It is resampled at
  most every 120 ms with weight 0.3.
- `eta()`: the remaining input at the current rate.
- `live_ratio()`: output ÷ input while encoders may still buffer. `None`
  until both are nonzero, and for external helpers.
- `ratio()`, `average_rate(now)`: the final figures for a summary.

## Example sequences

Byte events are abbreviated as `Bytes(input, output)`. Runs of them are
shortened with `…`.

### Create a `.tar.gz` of `tree/` (an empty file and two files)

```text
Totals { entries: None, bytes: Some(200004) }
Phase(Compressing)
Bytes(0, 10)
EntryStarted { id: 1, path: "tree/empty", size: Some(0) }
EntryFinished { id: 1, entries_done: 1 }
EntryStarted { id: 2, path: "tree/a", size: Some(200000) }
Bytes(8192, …) … Bytes(200000, …)
EntryFinished { id: 2, entries_done: 2 }
EntryStarted { id: 3, path: "tree/sub/b", size: Some(4) }
Bytes(200004, …)
EntryFinished { id: 3, entries_done: 3 }
Phase(FinalizingArchive)
Phase(FinishingCompression)
Bytes(200004, 438)
Finished(Summary { input: 200004, output: 438, entries: 3 })
```

Plain tar and the other tar codecs follow the same order. Plain tar writes
output as it reads, so `Bytes` output grows alongside input.

### Create a `.7z` (solid; output is buffered)

```text
Totals { entries: None, bytes: Some(200004) }
Phase(Compressing)
EntryStarted { id: 1, path: "tree/empty", size: Some(0) }
EntryFinished { id: 1, entries_done: 1 }
EntryStarted { id: 2, path: "tree/a", size: Some(200000) }
Bytes(65536, 0) … Bytes(200000, 0)
EntryFinished { id: 2, entries_done: 2 }
EntryStarted { id: 3, path: "tree/sub/b", size: Some(4) }
Bytes(200004, 0)
EntryFinished { id: 3, entries_done: 3 }
Phase(FinalizingArchive)
Bytes(200004, …) …
Finished(Summary { input: 200004, output: …, entries: 3 })
```

ZIP is the same, except that output grows during `Compressing`.

### Create a `.rar` through RARLAB `rar`

```text
Totals { entries: None, bytes: None }   // the helper's work has no exact payload
Phase(Compressing)
Phase(StagingForRar)
Phase(CompressingWithRar)
Phase(VerifyingRar)
Bytes(staged bytes, 0)
Phase(FinalizingArchive)
Bytes(staged bytes, …) …
Finished(Summary { … })
```

### Compress a single stream (`xc compress`)

```text
Totals { entries: None, bytes: Some(size) }   // None when reading stdin
Phase(Compressing)
EntryStarted { id: 1, path: "input.log", size: Some(size) }   // "stdin" for stdin
Bytes(…) …
EntryFinished { id: 1, entries_done: 1 }
Phase(FinishingCompression)
Bytes(size, …)
Finished(Summary { … })
```

### List, test and extract

```text
Totals { entries: None, bytes: None }
Phase(Reading)                        // Phase(Extracting) for an extraction
EntryStarted { id: 1, path: "tree/", size: Some(0) }
EntryFinished { id: 1, entries_done: 1 }
EntryStarted { id: 2, path: "tree/a", size: Some(200000) }
EntryFinished { id: 2, entries_done: 2 }
…
Phase(FinishingExtraction)            // extraction with deferred work only
Finished(Summary { input: 0, output: 0, entries: 3 })
```

One `EntryStarted`/`EntryFinished` pair per member. These jobs do not count
bytes yet: the archive readers do not expose their input (BRW-2), so a
display shows entries, not a percentage.

### Decompress a stream

```text
Totals { entries: None, bytes: Some(compressed size) }   // None for stdin
Phase(Decompressing)
EntryStarted { id: 1, path: "input.zst", size: Some(compressed size) }
Bytes(compressed bytes read, decompressed bytes written) …
EntryFinished { id: 1, entries_done: 1 }
Finished(Summary { … })
```

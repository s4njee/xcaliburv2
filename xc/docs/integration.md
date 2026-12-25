# Embedding xc-core

This guide is for an application, such as the GUI, that runs archive jobs
through `xc-core`. It covers threads, the order of events, questions, how to
turn errors into messages, and what cancellation guarantees. The reference
for each type is its rustdoc (`cargo doc -p xc-core --open`). Each module
there has a runnable example. Which items you may depend on is set out in the
[API stability policy](api-stability.md).

The [reference client](../crates/xc-cli/examples/reference_client/) follows this guide. It is a file
manager without the windows: it reads what the user does as JSON lines and prints what to show. Each
section below names the part of `client.rs` that does what it says. `tests/reference_client.rs`
drives it through every task, in process and through the worker.

## The shape of a job

Code: region `job`, region `request` in [the client](../crates/xc-cli/examples/reference_client/client.rs).

1. Build a `job::Request`: one plain struct per operation, which serializes
   to JSON ([jobs](jobs.md#requests)).
2. Before you offer an option, ask what the format supports with
   `Format::support()` or `capabilities::of_archive(path)`. The engine
   validates requests against the same data, so an option you offer is one
   the engine accepts.
3. Start it with `Engine::start`, or with `Worker::start` to run it in an
   `xc worker` process ([worker protocol](worker.md)). Both return a
   `JobHandle`.
4. Read events from `handle.events()`, answer any questions, and offer a
   cancel button that calls `handle.cancel()`.
5. `handle.wait()` returns a `JobResult` with the status, the outcome or
   error, the counts, and the entries that failed or were skipped.

## Opening an archive

Code: region `open` in [the client](../crates/xc-cli/examples/reference_client/client.rs).

- `ArchiveIndex::open_with` reads the list of members once. It can take a while for a compressed tar,
  so call it off the UI thread, or start it with `Engine::open`, which reports progress and can be cancelled.
- `index.tree()` gives folders with sorting, filtering and pages ([browsing](browsing.md)).
- `capabilities::of_archive(path)` says which menu items to enable, and `capabilities::all()` which
  formats to offer in a "save as" or "new archive" dialog, with their levels.

## Threads

- Each job started with `Engine::start` runs on its own thread, with its own
  cancellation token and warning handler. Jobs never share state, so you can
  run as many as you like at once.
- `Engine`, `JobHandle`, `JobControl`, `Request`, `JobResult`, `Question` and
  `Answer` are `Send + Sync`. A build fails if any of them loses that.
  Keep the handle wherever you like. A `JobControl` (from
  `handle.control()`) is a cheap clone that can only cancel and answer. Give
  it to UI code that should not be able to wait.
- `events()` never blocks the job: the queue drops surplus entry and byte
  events while a slow reader catches up ([delivery](events.md#delivery)).
  On a UI thread, drain it with `try_recv()` on each frame or timer tick. On
  a dedicated thread, block with `recv()`. Both return `None` once the job
  has ended and the queue is empty.
- `wait()` blocks until the job ends, so call it on a background thread or
  once `is_finished()` is true. It consumes the handle: after `wait()` no
  one can answer a question, and a job that then asks ends as cancelled.
- The engine never writes to the terminal, installs no signal handler and
  never exits the process. A test in the workspace enforces this.
- To run a job on your own thread, as the CLI does, call `job::run` inside
  `cancel::scope` and `diagnostics::scope`. `job::run` cannot answer
  questions.

## Events, in order

Code: region `job` in [the client](../crates/xc-cli/examples/reference_client/client.rs).

Every job's stream follows the same rules. They are checked as properties in
`crates/xc-core/tests/progress_events.rs` and described fully in
[events](events.md):

- `Totals` comes first and never changes.
- Each `EntryStarted` is followed by its `EntryFinished`, which says
  whether the entry was done, failed or skipped, before the next entry
  starts. A slow reader may miss some of these events, but the ones it
  gets arrive in order.
- `Bytes` counters only grow. Because they are cumulative, a dropped one
  loses nothing.
- `Phase` events mark stages such as `FinalizingArchive`. When all input
  has been read, the job is not done yet. Show "finalizing", not 100 %.
- `Warning` and `Question` events are never dropped.
- `Finished` comes last and carries the final counts. After it, `recv()`
  returns `None`.

Use `progress::Meter` to turn events into percent, rate, ratio and ETA. It
does the same arithmetic as the CLI's progress bars.

## Questions

Code: region `questions` in [the client](../crates/xc-cli/examples/reference_client/client.rs).

A job that was started with `Engine::start` or `Worker::start` can ask. It asks for a password when it
needs one. It asks about the rest only when the request says so, and otherwise follows the policy in
the request:

| Setting | Asks |
|---|---|
| `conflicts: OnConflict::Ask` | What to do with an existing file. |
| `limits.ask: true` | Whether to go past a limit. |
| `special_permissions: SpecialPermissions::Ask` | Whether a file keeps its setuid or setgid bit. |
| `overwrite: OverwritePolicy::Ask` | Whether to replace an existing archive. |

- A question arrives as `Event::Question`. Show it, and when the user picks,
  call `answer(question.id, answer)`. The job waits for you and reports no
  progress meanwhile.
- If an answer does not fit the question, the call fails with
  `InvalidRequest` and the question stays open. This happens with the wrong
  answer type, a rename that is not a single file name, or a scoped rename.
  Show the error and ask again.
- An answer with scope `directory` or `job` also settles later conflicts of
  the same kind. A "do this for all" checkbox maps to `Scope::Job`.
- If the file in question changes while the user decides, the job asks
  again about what is there now.
- To give up on a user who has walked away, start with
  `start_with(request, Options { timeout: Some(..) })`. When the time runs
  out, the job takes the safe default: it skips the entry and keeps the
  existing file.
- `Answer` has no JSON form for a password, so that none is stored by accident.

The full table of questions and answers is in [jobs](jobs.md#questions).

## From errors to messages

Code: region `errors`, region `result`, region `messages` in [the client](../crates/xc-cli/examples/reference_client/client.rs).

A failed job's `JobResult.error` is an `ErrorReport`: a `kind` to match on,
an English `message` with its context, an optional English `suggestion`, and
the `archive` and `member` it concerns. `kind.code()` is a stable string
for logs. The full list is in [errors](errors.md). [Messages](messages.md)
lists the IDs for translating errors, warnings, questions and phases.

| Kind | What the user sees |
|---|---|
| `PasswordRequired`, `WrongPassword` | Ask for the password and retry. |
| `NotAnArchive`, `UnsupportedFormat`, `UnsupportedMethod` | "xc can't open this file", with the format or method. |
| `Corrupt`, `Truncated` | "The archive is damaged", and offer to extract what can be read (`keep_going`). |
| `LimitExceeded` | The archive asks for more than the engine allows: a possible zip bomb. |
| `UnsafePath` | A member would land outside the destination; it was refused. |
| `Conflict` | The destination exists. Offer to replace it, or ask about conflicts. |
| `SourceChanged` | A file changed while it was archived; offer to retry. |
| `NoSpace`, `PermissionDenied`, `Io` | The operating system's reason, with the path. |
| `HelperMissing`, `HelperFailed` | A program such as `rar` is not installed, or failed; show its message. |
| `WorkerCrashed`, `TimedOut` | The worker process died or stopped responding; offer to retry. |
| `Cancelled` | Nothing to report. The user asked for it. |
| `InvalidRequest` | A bug in the caller. Log it, and show the message. |

A `partial` result is not a failure. Some entries are in `failed`, each with
its own report. Show the count, and offer "retry failed" with
`result.retry(&request)`.

## Temporary files

Code: region `temporary` in [the client](../crates/xc-cli/examples/reference_client/client.rs).

- `index.extract_to_temp(id, engine.temp_area())` makes a copy for "open with". The application owns
  it through the `TempMember`: dropping that removes the copy. Keep it as long as the other program
  can still read the file, which can be until your window closes.
- The engine owns everything else it writes on the way, such as a new archive before it takes its
  name. It removes those itself, also after a cancelled job.
- When a process is killed, its copies are removed by the next one that uses the same area. What a
  killed extraction left in a destination is undone by the next extraction to it.
- An archive opened inside another one may need a temporary copy too.
  `OpenOptions::nesting` limits how much space those take.

## What to put in preferences

Code: region `preferences` in [the client](../crates/xc-cli/examples/reference_client/client.rs).

| Setting | In the API | Default |
|---|---|---|
| Ask before a very large extraction | `Limits::ratio`, `members`, `depth`, `free_space`; `ask` to ask instead of failing | 1,000 times the archive's size, a million members, 256 levels, and the free space; no asking |
| Largest file, and largest extraction | `Limits::member_bytes`, `total_bytes` | None |
| How long a question waits | `questions::Options::timeout` | Until it is answered |
| Run jobs in a separate process | `Worker`, and `worker::Limits` for its memory and processor time | In process, no limits |
| When a silent worker counts as stuck | `Worker::idle_timeout`, longer than the quietest part of a job, such as `rar` at work | Never |
| Folder for temporary copies | `TempArea::new` | `$XDG_RUNTIME_DIR/xc`, or `xc-<uid>` in the system's temporary folder |

Decoding has a fixed memory limit that no setting raises (`decoder memory`).

## Cancellation guarantees

- `cancel()` ends a job within 250 ms, including while a question waits.
  Its result's status is then `cancelled`. A worker that does not stop
  within 2 seconds is killed.
- Cancellation is checked between bounded units of work: buffer copies,
  archive entries, codec blocks, directory entries and helper polls.
  Cancelling one job never affects another.
- `pause()` makes a job wait at the same points until `resume()`, or until it is cancelled. Nothing is
  removed or published while it waits, and an idle timeout of a worker doesn't count. Programs that the
  job started, such as `rar`, run on.
- An archive or stream written to a named file is published atomically,
  through a temporary file in the same directory. A cancelled or failed
  create, convert or compress leaves no output, and any file that was
  already there is left alone.
- A cancelled extraction keeps the members it had finished. The member being
  written is removed, so no half-written file is left under its name. If
  that member was replacing an existing file, the existing file is already
  gone.
- Output written to a stream you own, such as standard output, cannot be
  taken back.
- A job you stop caring about should still be cancelled. Dropping its
  handle does not stop it, unless the job then asks a question.

## The streaming layer

Code: [`examples/mini_backup.rs`](../crates/xc-core/examples/mini_backup.rs), a backup program in small.

Jobs read or write a whole archive. A program that decides about each member uses `xc_core::stream` and
`xc_core::restore` instead ([ADR 0008](adr/0008-streaming-layer.md)). The example writes a folder in
parts with an index, reads from the middle of a file, checks the parts, and restores around damage.

- **Threads.** Everything runs on the thread that calls it, and blocks. Only compression has threads of
  its own: `FrameSettings::threads` and `memory` limit those of one stream, and `resources::scope`
  limits all that a thread starts. The writers and readers are `Send`, so that another thread can have
  them, and one stream is for one thread at a time. Parts are independent: several threads can each
  write or read one.
- **Cancellation and pause.** Run the work inside `cancel::scope` with a `CancelToken` that another
  thread keeps. A cancelled call returns `ErrorKind::Cancelled`. A `PartWriter` that is dropped then
  leaves the finished parts, and nothing of the current one. A paused call waits until the token is
  resumed. A scope belongs to a thread, so each thread that works needs its own with the same token.
- **Warnings**, such as an attribute that can't be read, go to the handler of `diagnostics::scope`.
  Without one they are lost.
- **Taps.** What passes through is given to a `Tap`, so that a digest needs no second reading.
  `stream::tap` has BLAKE3 and SHA-256, a pair of taps is a tap, and `()` is none. A tap gets the
  contents as the file has them, with holes as zeros. It has no way to stop the work: remember an error
  and return it from `finish`.
- **Part sinks.** `PartWriter` asks for a `PartSink` for each part, which is a `Write` with a `commit`.
  `FilePart` writes a temporary file, and `commit` syncs it and gives it its name, without replacing
  one. A sink of your own, for a server or for encryption, has to keep that promise: what was not
  committed must not look like a part, and dropping the sink has to clean up. `commit` runs on the thread
  that writes, so the next part waits for it.
- **What to store.** Keep the `PartRecord` of each member and the `FrameTable` of each part. They
  serialize. With them `SeekableDecoder::with_table` and `MemberReader::at` read one file and decode only
  the frames that hold it, also when the list at the end of the part is damaged.
- **Hard links.** A name of a file that is already in the part is stored as a link to it. In another
  part the file is stored again, because each part can be read alone.
- **Building without libarchive.** `default-features = false` has everything that this section names, and
  tar with gzip, bzip2, xz and zstd.

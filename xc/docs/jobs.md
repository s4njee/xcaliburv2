# Jobs

`xc_core::job` is how a frontend asks the engine to do something. The `xc`
CLI is built on it. This page is the contract for consumers; the threading
model is [ADR 0004](adr/0004-threads-not-async.md).

## Requests

A `Request` is plain data, one variant per operation, tagged by `op` in JSON
so a GUI can persist its queue or hand a job to a worker process:

```json
{"op": "extract", "archive": "photos.zip", "destination": "photos", "overwrite": false}
```

| Request | Does | Outcome |
|---|---|---|
| `Open { archive }` | Identifies the format from the content, and what can be done with it. | `Opened { format, seekable, support }` |
| `List { archive, print_names }` | Reads every member's metadata. `print_names` also streams names to standard output, as `xc list` does. | `Listed { members }` |
| `Extract { archive, destination, conflicts, strip_components, members, keep_going }` | Extracts into `destination`, creating it. `conflicts` says what to do about existing files ([questions](#questions)); `members` limits it to those names and what is below them; `keep_going` records failed members and goes on. | `Extracted { entries }` |
| `Create { archive, sources, format, level, overwrite }` | Creates an archive; `format` defaults to the one the name implies. | `Created { format }` |
| `CreateMapped` | Creates an archive from disk paths with their own member names, exclusions, traversal rules, and encoding options. | `Created { format }` |
| `Test { archive }` | Reads every member and checks every checksum, writing nothing. | `Tested { entries }` |
| `TestSelected { archive, selection, matching }` | Checks exact names, subtrees, globs, or entry IDs without extracting them. | `Tested { entries }` |
| `Convert { archive, output, format, level, overwrite }` | Rewrites an archive in another format. | `Converted { format, entries }` |
| `Compress { input, output, format, level, overwrite }` | Compresses one stream. | `Compressed { format }` |
| `Decompress { input, output, overwrite }` | Decompresses one stream, detecting the codec. | `Decompressed { format }` |
| `Edit { archive, add, add_as, remove, rename }` | Removes members, gives some new names and adds files, in this order. Tar, ZIP and 7z. | `Edited { format, entries }` |
| `CheckedEdit` | Applies a verified edit against the file revision an archive browser opened. Build it with `CheckedEdit::new(&index, edit)`. | `Edited { format, entries }` |

Options a request leaves out take their defaults: `false`, `0` or none. An
input path of `-` is standard input. An output path of `-`, and
`print_names`, write to standard output, which only `job::run` callers
provide: the engine never writes to the process's own standard output.

`Convert` reads the old archive member by member into the new one, without unpacking it to disk; only
RAR output needs a temporary folder. `JobResult::limitations` has a `NotCopied { loss, entries }` for
each thing that the old archive had and the new one doesn't, such as `owner_names`. Special files are in
`skipped`.

`Edit` writes the archive again beside the old one and then puts it in its place, so a cancelled or
failed edit leaves the archive as it was. A member keeps its place, contents, times, mode, owner numbers
and attributes, and a ZIP keeps its comment, which `comment` changes. What the writer can't carry over,
such as user names and members' comments, is in `limitations`. An edit is refused for an archive that has
a manifest or a password of its own, holds special files, or is in several volumes. For an archive with a
manifest, use `xc add`, `rm` and `mv`.

`CheckedEdit` compares the file it opens and the path it is about to replace with the
browser's original file identity, size and timestamps. A mismatch returns
`SourceChanged`. The edit always rereads and verifies its staged output before
publication. On Windows, release browsing handles before starting the job.

An archive inside age is changed inside it, and whoever could open it can open the new one. A manifest
inside, padding and ASCII armour stay. A job opens age files with the keys of the thread that starts it
(`envelope::with_identities`), or with the password of `Engine::start_with_password` as the passphrase.
Without a key it fails with `PasswordRequired`. A 7z inside age can't be changed.

## Validation

`Request::validate` checks a request without touching the filesystem: the
format can be determined, the level suits it, this build includes it, and
there is something to archive. `Engine::start` validates first, so an
invalid request fails with `InvalidRequest` (or `UnsupportedFormat` for a
compiled-out format) and starts nothing. It also refuses, with
`InvalidRequest`, a request that would write to standard output
(`Request::writes_stdout`).

## Capabilities

Before offering an option, ask what the format can do here:

```rust
use xc_core::archive::Format;
use xc_core::capabilities;

let rar = Format::Rar.support();
if !rar.create.is_available() {
    // Grey out "Create RAR"; rar.create says why: not in this build,
    // the `rar` helper missing (rar.helper), or not implemented yet.
}
let levels = Format::Zip.support().levels; // Some(0..=9, default 6)
let opened = capabilities::of_archive("photos.zip".as_ref())?;
```

`Support` covers create, list, extract, test, edit and convert; encrypted
reads and writes; volumes; levels and their default; the methods written;
solid mode; whether the format can be read from or written to a stream; the
metadata kept; and the helper program, with its path and version.
`capabilities::all()` lists every format. `of_archive` (and the `Open`
request's outcome) identifies an archive from its contents and marks it
unreadable when its format needs seeking and it is on a pipe.

`Request::validate` checks levels and availability against the same data,
and the [format matrix](formats.md#what-each-format-can-do) is generated
from it. Validation does not look for helper programs, so a missing `rar`
fails when the job starts, with `HelperMissing`; `Format::support()` looks
for it.

## Running a job

```rust
use xc_core::job::{Engine, Extract, Request, Status};
use xc_core::progress::Event;
use xc_core::questions::{Answer, OnConflict, Resolution, Scope};

let engine = Engine::new();
let request = Request::Extract(Extract {
    archive: "photos.zip".into(),
    destination: "photos".into(),
    conflicts: OnConflict::Ask, // ask about each existing file
    strip_components: 0,
    members: vec![],  // everything
    keep_going: true, // record failed members and go on
});
let job = engine.start(request.clone())?;
// On a UI thread, poll without blocking:
while let Some(event) = job.events().try_recv() {
    // update the display, or show a question:
    if let Event::Question(question) = event {
        // ... later, when the user picks:
        job.answer(question.id, Answer::Conflict {
            resolution: Resolution::KeepBoth,
            scope: Scope::Directory,
        })?;
    }
}
// Cancel button: job.cancel();
let result = job.wait();
match result.status {
    Status::Succeeded => {}
    Status::Partial => {
        // Offer "retry failed": result.retry(&request)
    }
    Status::Cancelled | Status::Failed => {
        // result.error says why
    }
}
```

- Each job runs on its own thread with its own `CancelToken`. `cancel()`
  stops it within 250 ms; its result's status is then `Cancelled`.
- `events()` is the job's [event stream](events.md). Reading it is
  optional; a job never waits for its reader. Engine warnings arrive there as
  `Event::Warning`, and are kept in the result.
- `wait()` returns the job's `JobResult` (below). `into_outcome()` turns it
  into a `Result<Outcome>`, which is an error for anything but success.
- `Engine::run` is `start` followed by `wait`; a request that cannot start
  gives a `Failed` result.

To run a job in a separate process, so that a crash or hang in a decoder
cannot reach the GUI, use `xc_core::worker::Worker::new(path_to_xc)` in place
of `Engine`: `start`, `start_with` and `run` behave the same, and return the
same handle and result ([worker protocol](worker.md)).

To run a request on the current thread instead, as the CLI does, call
`job::run(&request, Some(&mut stdout), &progress)` inside `cancel::scope`,
with your own `Progress` observer and, as a `job::Stdout`, the writer a path
of `-` should reach. Pass `None` to refuse such requests. `job::run` returns
`Result<Outcome>`; a partial job is an error there.

## Creating from explicit mappings

`CreateMapped` takes one `SourceMapping` per root. For example, map
`/home/user/photos` to `images` to place its descendants under `images/`.
Exclude patterns apply to mapped paths, and a matching directory excludes
its subtree. A mapped job may dereference symlinks or stay on each source
root's filesystem. Duplicate member names and non-directory parents are
reported before archive publication.

`CreateEncoding` checks the requested format, level, method, and solid
behavior against the selected writer. XZ accepts a dictionary size,
experimental bzip3 accepts a block size, and seekable tar.zst accepts a
compression-thread cap.

For a split ZIP or 7z, set `CreateEncoding::volume_size` to the maximum
bytes per part and use `OverwritePolicy::Refuse`. The archive path supplies
the stem and format extension, for example `backup.7z`. The job writes
`backup.7z.001` onward and records each part in `JobResult::written` in
volume order. The destination must support xc's recovery journal. Existing
parts are protected, and a retry recovers an interrupted publication before
checking the destination. Call `Test` on the first volume to test the set.

For a password-protected ZIP or 7z, set `CreateEncoding::encrypt_with_password`
and pass a separate `questions::Secret` to `Engine::start_with_password`.
The engine verifies the staged archive before publishing it. ZIP member
names and metadata remain visible. 7z also encrypts the headers. A
serialized request records the encryption choice and requires a password
again when run.

`CreateEncoding::reproducible` makes a tar or ZIP that is identical for the same names, contents and
permissions, as `xc create --reproducible` does. `rar` names the RARLAB program for a RAR archive, and
`Convert` has the same field. `comment` gives a ZIP a comment. To show the user the version of a program they chose, use
`Build::compiled().with_rar(path)`.

`OverwritePolicy::Ask` gives the job a `ReplaceArchive` confirmation. If the
destination changes while the question waits or before publication, a fresh
confirmation is needed. Use `Engine::start` and answer through the normal
job handle. The completed archive is published atomically.

## Extracting without folders, and setuid files

`ExtractSelected::flatten` puts every selected file right into the destination and leaves the folders
out. Files with the same name are then in conflict, and the request's policy settles that. A symbolic
link keeps its target, which it may no longer reach.

The setuid and setgid bits of files are cleared. With `SpecialPermissions::Ask` the job asks for each
file that has one, and keeps them only after a yes. The files still belong to whoever extracts them.

## Testing archive integrity

`Test` reads each member's payload and verifies the checksums available in
the format. For a named single-file compressed stream such as `report.gz`
it reads the whole stream through the decoder and reports one tested
file. Compressed TAR still goes through archive validation, including a
TAR with a bare suffix. `TestSelected` checks the members matched by its selectors.
`matching`, here and in `ExtractSelected`, holds exclusions and whether to ignore case or accept a
selector that matches nothing. `ArchiveIndex::select` gives the same selection as entry IDs.

Compressed tar and solid containers may decode shared data to reach a
selected member. A member failure appears in the job's failed entries with
its path. A checksum failure in a shared codec stream can refer to the
archive as a whole. Testing writes nothing.

## Extraction preflight

Call `Engine::plan(request)` for an explicit destination or
`Engine::plan_here(request)` to choose a destination inside the requested
directory. Both accept `Extract` and `ExtractSelected` requests for regular
archive files. Run planning on a background thread. It can read the whole
archive and never creates the destination.

`plan.preview()` describes the selected destination, proposed member paths,
conflict kinds, skipped or refused members, and the metadata classes that
extraction omits. The preview's byte totals are logical estimates. They
include the full size of sparse files and assume entries awaiting a conflict
answer can be written. Available space is measured on the destination
filesystem and can change before extraction.

After review, pass the original plan to `Engine::start_planned(plan)`. The
returned `JobHandle` uses the regular event and question APIs. If the archive
was modified, the job returns `SourceChanged`. If an observed destination
path changed before extraction started, the job returns `Conflict` before
writing. In either case, build a fresh plan and present it for review.

### Publication and recovery

Planned extraction stages each member on the destination filesystem before
publishing it by rename. The job keeps replaced entries in a private
`.xc-extract-*` directory until commit. A failure or cancellation rolls the
job back. Files can become visible while the job is running, so wait for
success before treating the tree as complete.

After a process terminates unexpectedly, the next planned extraction for
the same destination replays its journal before checking the new plan.
Recovery can therefore invalidate a plan prepared against the interrupted
state. Present the refreshed plan when the job returns `Conflict`.

`Engine::plan_with` accepts `ExtractPublication::PerFile` for a job that
should keep completed members after a later failure. It still stages each
member before publication and rolls back an unfinished member. Preflight
reports the peak staged payload in either mode. Stage space and output space
refer to the same bytes when a member is published by rename.

When the destination is empty, everything is staged and only the top entries are moved, at the end.
From then on a killed job is finished by the next one, not undone. What appeared in the destination
in the meantime is kept: folders are merged, and an existing file is a `Conflict` that undoes the
job, unless the policy is to replace. With `PerFile`, members always appear one by one.

Plain `Extract` and `ExtractSelected` jobs are undone after a failure or a cancel in the same way,
unless `keep_going` is set. Their staging folder is inside the destination, or beside the first
folder that the job has to make. Several of them can work in one destination at a time: each undoes
only what it wrote, and the next one cleans up after one that was killed. Where the destination
cannot hold a journal, because it is FAT or exFAT, has no locks, or only folders below it are
writable, the job runs without one and keeps what it wrote before a failure.

The request's `limits` apply to a planned extraction too. A plan does not
check them. Passing one while extracting rolls the job back.

## Questions

Extraction requests accept the public `ConflictPolicy` type. A planned
extraction previews both kinds in each conflict, including file-on-directory
and directory-on-file. The first suggested name for keeping both is
`name (2).ext`. On macOS the preview uses the destination volume's case
rules and recognizes Unicode-equivalent names on APFS and HFS.

On macOS, `Engine::with_appledouble_metadata(true)` includes AppleDouble
sidecars for regular files when creating ZIPs. Whole-archive extraction
applies the sidecar metadata to the corresponding output entry, including
ACLs, extended attributes, quarantine and resource forks. The engine
limits each sidecar to 10 MiB. Ordinary ZIP browsing exposes the sidecars as ZIP members.

Some decisions are the user's. A job started with `Engine::start` asks by
sending `Event::Question(Question { id, kind })` and waits for
`JobHandle::answer(id, answer)`:

| Question | Carries | Answers |
|---|---|---|
| `Conflict` | The destination-relative `path`; `existing` and `incoming` (kind, size, modified time); `keep_both_name`, the name "keep both" would use. | `Answer::Conflict { resolution, scope }` with `replace`, `backup` (rename what exists), `skip`, `keep_both`, `rename { name }`, `replace_if_newer` or `cancel`; scope `item`, `directory` or `job`. |
| `Password` | The archive, the member (none when headers are encrypted), the attempt number. | `Answer::Password { password }` or `Answer::Skip`. |
| `Confirmation` | The action: replacing an archive, going past a limit, or keeping a setuid or setgid bit; its path and an English message. | `Answer::Confirm { yes }`. |

Protected ZIP and 7z extraction can ask for a password. An incorrect
password produces another question with the next attempt number while the
archive stays open. If the caller already has a password, use
`Engine::start_with_password`, `Engine::run_with_password` or
`Engine::plan_with_password`. Browsing accepts `OpenOptions::password`.
A protected member can be retried with `ArchiveIndex::read_with_password`
using the same entry ID. A password `Secret` can be passed to a live job
or index. Ordinary JSON serialization rejects it. Worker password answers
use the negotiated encrypted channel. ZipCrypto is marked as weak encryption.
Encrypted RAR remains unsupported by the backend.

The rules:

- An answer must fit its question; one that does not, or one for a question
  that is not waiting, fails with `InvalidRequest` and the question stays.
  A rename names one file in the same directory and answers only its item.
- A scoped answer settles later conflicts of the same kind only: replacing
  file over file for the rest of the job does not decide a directory
  arriving where a file is. `directory` reaches conflicts in the same
  destination directory. The latest matching answer wins.
- An answer is about what the question described. If the existing file
  changed before the answer arrived, the job asks again about what is
  there now; if it is gone, there is no conflict.
- "Keep both" and "rename" write the entry under the new name; what is below
  a renamed directory follows it.
- `cancel()` while a question waits ends the job as `Cancelled` within
  250 ms. A dropped handle, or one in `wait()`, can no longer answer, so a
  job that asks then ends as cancelled.
- Questions wait until answered, unless `Engine::start_with(request,
  questions::Options { timeout })` sets a timeout; then the job takes the
  safe default: it skips the entry, or refuses the action.

A caller that cannot answer sets a policy instead: `conflicts` is `fail`
(the default: the existing file is an error), `replace`, `skip`,
`keep_both`, `replace_if_newer`, `backup`, or `ask`. The `xc` CLI prompts
on a terminal when no policy is set, or uses `fail` without terminal input.
`Engine::run` and `job::run` cannot
answer, so they refuse `ask` with `InvalidRequest`. Skipped entries appear
in the result's `skipped` list, with `EntryOutcome::Skipped` in the events.

Passwords travel as `questions::Secret`, whose bytes are overwritten when it
is dropped and which `Debug` does not show.

## Results

`JobResult` is plain data that serializes to JSON, for a summary, a history
list, "show in folder" or "retry failed":

| Field | Meaning |
|---|---|
| `status` | `succeeded`, `partial`, `cancelled` or `failed`. |
| `outcome` | What the job did (`Outcome`); present for `succeeded` and `partial`. |
| `error` | Why it failed or stopped, as an `ErrorReport` ([errors](errors.md#reports)); present for `cancelled` and `failed`. |
| `entries` | Entries done: files archived, members read or extracted. Failed entries are not counted. |
| `bytes_in`, `bytes_out`, `ratio` | Payload read, archive or stream written, and `bytes_out / bytes_in`. Jobs that read an archive's members do not count bytes yet. |
| `duration` | Wall time of the job. |
| `written` | The archive or stream the job published, or the directory it extracted into. Standard output is not listed. |
| `skipped` | Entries left out by choice, with the reason. |
| `failed` | Entries that failed while the job went on, each with an `ErrorReport`. |
| `warnings` | Every warning the job reported. |
| `limitations` | Metadata the output format could not keep, such as `{"limitation": "not_stored", "attribute": "owner", "format": "zip"}`, or that an extraction left out for safety, such as `{"limitation": "not_restored", "attribute": "special_permissions", "entries": 2}`. An owner counts when it is not you; attributes are only seen in tar archives. `{"limitation": "not_checked"}` comes with a `Salvage` of an archive without checksums: damage inside some members can have gone unseen. |

A partial result cannot pass for success: its status is `partial`,
`succeeded()` is false, and `into_outcome()` is an error of the first failed
entry's kind, "N entries could not be processed; the first, …".

`Salvage` extracts what is left of a damaged archive and ends partial when anything is lost
([what each format gives back](errors.md#damaged-archives)). Each lost member is in `failed`. A part
of the archive that held unknown members is there too, under the archive's own path.

Apart from that, only `Extract` with `keep_going` can end partial today: a member that cannot
be written (an existing file, a permission problem, an unsafe path) is
recorded and the job goes on. Damage to the archive, cancellation and a full
disk still end the job. `result.retry(&request)` builds the request that
does what is left: for a partial extraction, the same extraction limited to
the failed `members`; after a failure or cancellation, the request again;
after success, nothing.

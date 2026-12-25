# Events: `--progress=json`

Every tool that runs a job can report it as a stream of events instead of drawing a display:
`xs`, `xc`, `xct`, `xdis run`, `xdis av1`, `xdis ladder`, `xdis2 job run` and `xd`.
Pass `--progress=json`, and the tool writes one JSON
object per line (NDJSON) to stderr. Its data stays on stdout, as it would without the flag, so
`xc list --progress=json a.tar` still prints the listing. A GUI, a script or a monitor can read
any of these tools the same way (plan.md §5.2).

```sh
xs -a --progress=json src/ host:dst/ 2> events.ndjson
xc create --progress=json backup.tar.zst project/ 2>&1 >/dev/null | jq -c 'select(.type == "done")'
```

## The envelope

Every event starts with the same five fields:

| Field | Meaning |
|---|---|
| `type` | `start`, `item`, `progress`, `warning`, `error`, `question` or `done` |
| `tool` | The tool that wrote it: `xs`, `xc`, `xct`, `xdis` or `xd` |
| `version` | That tool's version |
| `ts` | When, in RFC 3339, UTC, to the millisecond: `2026-12-09T23:56:09.818Z` |
| `job` | An id that stays the same for the whole run, such as `xc-1a25d3c68da-23f673` |

The fields of the event's own type follow. A tool adds fields of its own and never reuses the
envelope's names. A missing quantity, such as a total that is not known yet, is `null`.

A run is `start`, then any number of the other events, then `done` last. If the process is killed
there is no `done`. Read a line that does not parse as JSON as a message: an ssh client or a helper
program run by the tool may still write a line of text to the same stderr.

## The events

### `start`

The run began. It names what the run is about.

```json
{"type":"start","tool":"xc","version":"0.1.0","ts":"2026-12-09T23:56:09.818Z","job":"xc-1a25d3c68da-23f673","command":"create"}
```

### `item`

One thing the run handles has finished: a file sent, an archive entry written, an archive
converted. `path` names it. `outcome` says how it ended, when the tool can tell.

```json
{"type":"item","tool":"xc","version":"0.1.0","ts":"2026-12-09T23:56:09.823Z","job":"xc-1a25d3c68da-23f673","path":"src/a","outcome":"done","size":300000}
```

### `progress`

The counters, cumulative, at most a few times a second and at each change of phase. A
consumer that misses one loses nothing: the next carries the same counters, further on.

```json
{"type":"progress","tool":"xs","version":"0.1.0","ts":"2026-12-09T23:52:10.178Z","job":"xs-1a25d38c0c2-23182d","elapsed_ms":1,"files":0,"files_total":0,"bytes":0,"bytes_total":0,"files_seen":0,"wire_bytes":128,"phase":"scanning","deleted":0,"verified":0,"scanning":true,"dry_run":false}
```

### `warning`

Something worth knowing that did not stop the run. `message` says what, in English.

```json
{"type":"warning","tool":"xct","version":"0.1.0","ts":"2026-12-09T23:59:29.956Z","job":"xct-1a25d3f76a4-24daae","message":"missing: Not found in archive"}
```

### `error`

A failure. `code` is a stable word for the kind of failure, for scripts to test. `message` is
for people. A run can report several errors (one per file that failed) and still go on.

```json
{"type":"error","tool":"xc","version":"0.1.0","ts":"2026-12-09T23:56:09.837Z","job":"xc-1a25d3c68ed-23f69c","code":"io","message":"opening nothere.zip: No such file or directory (os error 2)"}
```

### `question`

The run is waiting for an answer on stdin. `id` counts the run's questions. `prompt` is the
question and its choices, as the terminal would show them.

```json
{"type":"question","tool":"xdis","version":"0.1.0","ts":"2026-12-09T23:58:02.410Z","job":"xdis-1a25d3e1f2a-24a1c0","id":1,"prompt":"Worker b differs from the baseline (fingerprint 7f3a against 19c2):\n…\n[a] accept for this run   [e] exclude this worker for this run   [b] use this worker as the new baseline   [q] quit"}
```

### `done`

The last event. `exit_code` is the code the process exits with. `elapsed_ms` is how long the
run took. `success` is whether it succeeded. The run's totals follow.

```json
{"type":"done","tool":"xc","version":"0.1.0","ts":"2026-12-09T23:56:09.825Z","job":"xc-1a25d3c68da-23f673","exit_code":0,"elapsed_ms":6,"success":true,"input_bytes":300003,"output_bytes":301222,"entries":2}
```

## Each tool's fields

### xdis2 job run

| Event | Fields |
|---|---|
| `start` | `command` (`job run`), `job_id` (the fleet ledger's job ID) |
| `progress` | `phase`, `chunks`, `chunks_total`, `frames`, `frames_total`, `fps` |
| `item` | `path`, `outcome` (`published`) |
| `error` | `code` (`coordinator_unavailable`, `unknown_job`, `interrupted` or `job_failed`), `message`, `exit_code` |
| `done` | `exit_code`, `elapsed_ms`, `success` |

### xs

| Event | Fields |
|---|---|
| `start` | `direction` (`push` or `pull`, or `null` when the run ended before it connected), `dry_run`, `local_version` (this build's `--version` line), `remote_version` (the far end's, or `null` for a local copy or a remote too old to send it), `protocol`, and over xsh `transport` |
| `connection` | `transport` (how it connected); for a copy between two remote hosts, one each with `role` (`source` or `destination`) |
| `progress` | `elapsed_ms`, `files`, `files_total`, `bytes`, `bytes_total`, `files_seen`, `wire_bytes`, `phase` (`scanning`, `transferring`, `deleting`), `deleted`, `verified`, `scanning`, `dry_run` |
| `item` | With `-i`, one per regular file sent: `path`, `path_bytes_hex` (the name's exact bytes), `code` (rsync's itemize code, `>f+++++++++`), `size`, `bytes` (the whole size, a delta's too: the saving shows in `done`'s `wire_bytes`), `dry_run`, `xxh3_128` (the XXH3-128 of the file as written, 32 hex digits as `xxh128sum` prints them; `null` in a dry run or from a remote too old to send it) |
| `error` | `code` names rsync's exit code (`partial` 23, `vanished` 24, `io` 11, `protocol` 2, `timeout` 30…), `message`, `exit_code` when there is one, `path` (the file, relative to the transfer's root, or `null` for an error about no one file), `path_bytes_hex` (its exact bytes), `side` (`sender` or `receiver`, the end that hit it), `errno` (the system's error number, or `null`) |
| `done` | `exit_code`, `success`, the `progress` fields (with `phase` always `complete`), `bytes_needed` and `bytes_free` (what a dry run, or a copy that may not fit, needs at the destination beyond what is there, and the room there is), and `transport` (the connection, or `null` for a local copy), or for a copy between two remote hosts `transports` (its `source` and `destination`) |

`done` comes last however the run ends: after per-file errors, a failed write, SIGINT, SIGTERM or
SIGHUP (`exit_code` 20), a lost connection, and a connection that never opened (then `start` has
`direction` `null`). Only SIGKILL leaves it out. Its `exit_code` is the code the process exits with.

A remote end's failures are events too. A `--progress=json` client asks the server for them
(protocol extension `ERROR_RECORDS`), and the server then sends each one to the client instead of
printing it. Digests work the same way (`FILE_DIGESTS`): a push's `xxh3_128` is computed by the remote
receiver from the file it wrote. Without `--progress=json` the client asks for neither, and a remote's
errors are printed by the remote, as before.

`--require-same-version` and `--require-version=COMMIT` refuse a remote of another build (`remote_version`)
before anything is written, with exit code 15.

Before the suite's events, xs-rs wrote `file` and `complete` records with the same counters
(`docs/json.md` in xsyncv4). xdis reads both, so a host with an older xs-rs still works.

For xsh transfers, `transport.fingerprint` is the short peer fingerprint and `transport.key` is
the full authenticated Ed25519 public key in lowercase hexadecimal. `key` is `null` with an
older xsh connector.

### xc

| Event | Fields |
|---|---|
| `start` | `command` (`create`, `extract`, `list`…) |
| `progress` | `operation` (`creating`, `extracting`…), `target`, `context` (`from src`, `into out/`), `phase` (`scanning`, `compressing`, `finalizing_archive`…), `input_bytes`, `output_bytes`, `bytes_total`, `entries`, `entries_total`, `rate` (bytes a second), at least every 250 ms while a job runs, even if nothing moves, and while a walk counts its inputs `scanned_files` and `scanned_bytes` |
| `item` | `path`, `outcome` (`done`, `failed`, `skipped`), `size` |
| `warning` | `message`, and `kind` (`unreadable`, `vanished`, `special`, `mount`, `security_context`, `zip_names`…). Every warning is an event, where the terminal shows the first three of each kind. |
| `error` | `code` is xc's stable error code (`not_an_archive`, `wrong_password`, `io`… see `xc/docs/errors.md`), `message`, `hint` |
| `done` | `exit_code`, `success`, and the last operation's `input_bytes`, `output_bytes`, `entries`. Creating an archive counts the files whose contents it stored in `entries`, not folders and links; other operations count every member |

`--progress=json` works before or after the subcommand. `XC_PROGRESS=json`, or `progress = "json"`
in the configuration, turns it on unless the command line picks another mode.

### xct

xct keeps GNU tar's command line. `--progress=json` is its one option beyond GNU tar's.

| Event | Fields |
|---|---|
| `start` | `command` (`create`, `extract`, `list`, `diff`, `append`, `update`, `delete`, `concatenate`, `test-label`) |
| `progress` | From the record counter: `records`, `record_size`, `bytes_read`, `bytes_written`, `elapsed_ms` |
| `warning` | Each line GNU tar would print to stderr, as `message`, without the `xct: ` prefix |
| `error` | When the exit code is not 0: `code` `partial` (exit 1, some files differ or changed) or `fatal` (exit 2), and the first diagnostic as `message` |
| `done` | `exit_code` (GNU tar's: 0, 1 or 2), `success` |

The member names of `-v` stay where GNU tar prints them, so xct writes no `item` events.

### xdis and xd

`xdis run … --progress=json` and `xd --progress=json …` (also `--xd-progress`).

| Event | Fields |
|---|---|
| `start` | `command` (`run`, or `exec` for xd), `kind` (`comics-avif`, `command`) or `files` (xd's count) |
| `progress` | Once a second: `state` (`Running`, `Draining`, `Aborting`), `units_total`, `units_settled`, `units_failed`, `pages_done`, `bytes_before`, `bytes_after`, `workers`, `busy`, `questions`, `elapsed_ms`, `eta_ms` |
| `item` | One per unit (archive or file) as it settles: `path`, `outcome` (`committed`, `skipped`, `failed`), then `bytes_before` and `bytes_after`, or `reason`, or `error` |
| `warning` | Each line of a command's stderr, and the note on where a failed run's errors are |
| `question` | A fingerprint mismatch or a mixed archive to decide on, with stdin a terminal |
| `error` | `code` `usage`, `no_workers`, `failed` or `interrupted`, `message` |
| `done` | `exit_code`, `success`, `run` (the ledger's run id), `resumed`, `units`, `committed`, `skipped`, `failed`, `failed_before`, `already_settled`, `interrupted`, `ended` (`finished`, `drained` or `aborted`), `units_left`, `bytes_before`, `bytes_after`. An interrupted run exits with 20, and the same command resumes it |

The routine lines the display would show (a run started, an archive converted) go to the run
log only. `item` and `progress` carry the same facts.

### xdis av1

| Event | Extra fields |
|---|---|
| `start` | `command` is `av1`. |
| `progress` | `state`, `file`, `frames_total`, `frames_encoded`, `frames_verified`, recent fleet `fps`, `eta_ms` (encode only, or `null`), `elapsed_ms`, `chunks`, `hosts`. Chunk rows have `index`, `phase`, `host`, `frames`, `total`, and nullable `fps`. Host rows have `name`, `active`, `tasks`, `reserved`, and `slots`. |
| `item` | For a chunk, `item: "chunk"`, `file`, `chunk`, `phase`, nullable `host`, and `frames`. For a published video, `item: "video"`, `phase: "published"`, and `path`. |
| `done` | `exit_code`, `success`, `files_published`, `files_failed`, `ended` (`finished` or `aborted`) when the run reached the file queue. |

Planned chunks appear in snapshots. The SSH progression is `pushing`, `pushed`, `encoding`,
`pulling`, `pulled`, then `verified`. A cache hit contributes to verified frames but not FPS.
With `--host-prefetch`, background uploads use `prefetching` and `buffered` instead of
`pushing` and `pushed`. They don't reserve a slot until a lane takes the chunk.
The per-host and aggregate rates are based on frames, not chunk counts.

### xdis ladder

Same video events as `xdis av1`, with `command: "ladder"`. Each chunk item and snapshot
row carries `rendition` (TOML name) and `rendition_chunk` (zero-based segment within that
rendition). `chunk`/`index` is still unique within the file's task grid. Frame totals sum
across all renditions. The `Packaging` state runs once on the coordinator after the
video tasks complete. The published path names the complete `.ladder` directory.

In file scheduling mode, both video commands emit a video item with `phase: "assigned"`,
`file`, and `host`. Progress can carry an `active_files` list with each file's
`name`, `host`, and `state`. The focused file still owns the frame totals and chunk
rows. The host slot rows count all active file reservations.

### xdu

Outside the browser: with `-o`, and while another machine scans. `xdu HOST:PATH` reads these events from the `xdu` on
that machine.

| Event | Extra fields |
|---|---|
| `start` | `path` |
| `progress` | `phase` (`scanning`), `items`, `bytes` (on disk), `current` (the folder being read) |
| `warning` | `message`: a folder that could not be read, up to 1,000 of them, then how many more |
| `error` | `code` (`failed`), `message` |
| `done` | `exit_code`, and for a written scan `items`, `bytes` and `errors` |

### xtop

xtop is a monitor. It runs no job with a start and an end, so it writes no events.

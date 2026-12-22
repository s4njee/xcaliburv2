# xdis backlog for FFmpeg encode logs

For every FFmpeg encode, keep the source and output MediaInfo reports and put a short comparison
in the run log. An operator should be able to answer “What changed, which worker did it, and did
we keep the result?” even after an in-place replacement or cleanup.

This extends [per-file command jobs and distributed xd](plan.md) (E9 and E13). L1–L4 cover the
current runners. L5 applies when [chunked encoding](backlog-ffmpeg.md) lands.

## Example run log

One block per finished attempt, with one table per output. These figures are illustrative.

**film.mkv → film.av1.mkv** · published · apollo · attempt 2 · elapsed 18m 42s

| Metric | Before | After | Change |
|---|---:|---:|---:|
| Overall bitrate | 8.00 Mb/s | 3.20 Mb/s | −60.0% |
| Video bitrate | 7.60 Mb/s | 2.80 Mb/s | −63.2% |
| File size | 5.40 GB | 2.16 GB | −60.0% |
| Video codec | AVC | AV1 | — |
| Resolution | 1920×1080 | 1920×1080 | — |
| Duration | 01:30:00 | 01:30:00 | 0 s |

The log also points to `RUN.encodes/ATTEMPT/before.json` and
`RUN.encodes/ATTEMPT/1/after.json`, relative to the run log directory.

## L1. Account for every encode attempt

- [ ] **L1.1 Identify FFmpeg work.** As the operator, I want logging on by default so that my
  existing jobs gain a history without edits.
  - Recognize the command executable by basename (`ffmpeg` or `ffmpeg.exe`, including absolute
    paths) in `xdis run command` and distributed `xd -x`, on local and SSH workers. Exercise
    [the example job](docs/job.example.toml) and the [xd example](README.md).
  - Provide an explicit opt-in for wrappers or renamed binaries. Do not infer an encode from a
    tools list, a verification command or a filename. Exclude probes, scene scans, split-only
    work, dry runs, skipped files and commands passed straight through to `fd`.
- [ ] **L1.2 Keep attempts distinct.** As the operator, I want to trace a retry back to the
  original failure so that I can explain why a file took several tries.
  - Assign a durable attempt ID before dispatch. Link it to run, unit, task, lease epoch, worker,
    source, intended destination when known, and encoder settings. Omit credentials and environment
    variables. Record actual start and end times,
    elapsed time, exit code or signal, failure stage and a bounded diagnostic when available.
    Distinguish a failed transfer before launch from an FFmpeg failure.
  - Track encode, verification and publication outcomes separately. A zero exit alone cannot
    mark an output published. Record cancellations, lost workers and publication conflicts.
    Mark an unknown outcome explicitly. A retry gets its own entry.

## L2. Capture MediaInfo on both sides

- [ ] **L2.1 Preserve the original.** As the operator, I want the input report saved before
  encoding so that I can inspect the original after `--in-place` replaces it.
  - Run `mediainfo --Output=JSON` on the coordinator against the source before dispatch.
    Pass the path as a separate argument. Save the complete report and MediaInfo version.
    Reuse a report across retries only while the staged source identity and file stamp match.
  - Check for source changes during capture. Never attach the replacement's metadata as the
    original on resume. Keep existing FFprobe planning and verification checks intact.
- [ ] **L2.2 Measure the returned file.** As the operator, I want the report tied to the exact
  bytes xdis received so that a stale destination cannot skew the comparison.
  - Probe the checked, staged output on the coordinator before publication or cleanup. Link it
    to its manifest hash and final path. For `xd`, use the returned manifest to pair each media
    output with the source. Keep multiple outputs separate and ignore unrelated sidecars.
  - If no complete output returns, retain the input report and failure reason. Never probe an
    existing destination as a fallback. Label a measured but unpublished result accordingly.
- [ ] **L2.3 Handle missing metadata.** As the operator, I want useful logs even if MediaInfo
  cannot read a file so that reporting problems do not cost me an encode.
  - Check MediaInfo availability once per run on the coordinator. Bound concurrent probes and
    their runtime. A missing executable, timeout, malformed response or unreadable file records
    a reason on the affected side. Still try the other side when possible.
  - Warn once per recurring cause and count incomplete reports at run end. Metadata failures
    alone must not change verification, retry, publication or command exit behavior.

## L3. Make the comparison easy to read

- [ ] **L3.1 Compare like with like.** As the operator, I want to see bitrate and size changes
  at a glance so that I can spot unexpectedly large outputs or shortened files.
  - Use overall bitrate from the general track and video bitrate from the default video track
    (otherwise the first video track). Take codec and dimensions from that same video track.
    Use file duration and size. Omit video rows when neither side has video.
  - Compute `100 × (after − before) / before` from unrounded values for bitrate and size.
    Use decimal Mb/s and GB as shown, scaling down for small values. Show signed duration
    differences in seconds. Use `—` for missing values or undefined changes, including a zero
    baseline. Never substitute overall bitrate for a missing video bitrate.
- [ ] **L3.2 Find a result later.** As the operator, I want one readable entry in the existing
  `logs/RUN.log` beside the ledger so that I can review a batch without opening every JSON file.
  - Write the example block as aligned plain text with timestamp, attempt ID and relative
    report paths. Serialize complete blocks so simultaneous completions cannot interleave.
    For a failed attempt without output, show the status, reason and available report link.
  - Keep tables out of worker protocol traffic, progress displays and `xd` command streams.
    Include published, failed, interrupted and incomplete-report counts in the run log summary.

## L4. Keep history through retries and cleanup

- [ ] **L4.1 Recover interrupted logging.** As the operator, I want to resume a run without
  losing failures or double-counting a successful encode.
  - Persist attempt summaries in the coordinator ledger using an additive migration. Preserve
    history when replanning deletes task rows. Reconcile pending publication with commit recovery.
    Replaying a result or receiving a late worker reply cannot duplicate or overwrite a result.
  - Write JSON files atomically under `logs/RUN.encodes/` using generated IDs. Keep them private
    to the operator and outside scratch. Preserve them through `xdis clean`. Surface write errors
    with the affected path. Never rerun FFmpeg solely to rebuild a log.
- [ ] **L4.2 Verify the operator workflow.** As a maintainer, I want repeatable acceptance tests
  so that changes to scheduling or publication cannot silently drop reports.
  - Test with fixture JSON and stub tools, covering the sample arithmetic, missing fields,
    multiple tracks, audio-only inputs, paths with spaces, multiple outputs and parallel jobs.
  - Exercise a failed attempt followed by success, verification failure, lost worker, resume
    across an in-place commit, missing MediaInfo and a log write failure. Assert report contents,
    counts, output integrity and unchanged `xd` stdout and stderr.
  - Document setup and log locations in the README. Run a small real encode locally and over SSH.
    Compare saved reports with independent MediaInfo captures of the original and published files,
    then confirm the comparison is still readable after cleanup.

## L5. Extend logging to chunked encodes

- [ ] **L5.1 Summarize the finished film.** As the operator, I want a single file comparison
  even when several workers encode different scenes.
  - When [F3 and F6](backlog-ffmpeg.md) ship, retain each chunk attempt and its reports under
    the parent file. Compare the original with the verified final mux once. Link to chunk details
    from the file entry. Never sum chunk bitrates or count a retried chunk as another film.

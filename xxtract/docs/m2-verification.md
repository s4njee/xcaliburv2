# M2 extraction verification

The application still uses the local xc snapshot `2f71a40`. The engine
supports `Request::Extract` and API-6 conflict questions on that snapshot.
Flattening variable-depth paths, real password prompts, and complete
extraction preflight still depend on xc.

## Verified locally

- The headless request planner maps destination, member scope, every
  available conflict policy, and optional single-root stripping to
  `Request::Extract`. It rejects an empty selected scope so it cannot
  accidentally request the whole archive.
- Real engine extractions verify Extract Here's four destination cases.
  A single top-level directory is extracted as-is. Multiple roots, one file,
  and empty archives get an archive-named wrapper. Extract Here uses Ask
  and runs through `Engine::start`, which supports questions.
- The dialog preview makes no filesystem changes. The launch step reserves
  a fresh wrapper atomically, uses numbered names when needed, preserves
  non-UTF-8 names, and does not treat a dangling link as a free name.
- Extracting one selected member with a stripped common root writes only
  the selected file, at the expected destination.
- Extract To and Extract Here now start real jobs from the browser toolbar,
  menus, and shortcuts. The dialog has a portal folder picker, lazy local
  folders, new-folder entry, recent destinations, per-root free-space badges,
  a destination estimate, and persisted choices. Destination paths from
  pickers retain their raw bytes. On native KWin, the KDE picker accepted a
  directory named `Chosen Space`. The job record used exactly that directory
  plus the archive's wrapper name, and the extracted files matched. Cancel
  was also verified in the native picker.
- Extract To can keep the original archive, ask after extraction, or send
  it directly to the desktop Trash. On KWin, Ask and Always both preserved
  the byte-identical original in Trash with restore metadata, and both
  extracted files matched their fixture bytes. GPUI verifies that declining
  the prompt or skipping a conflict keeps the source. The source identity
  test rejects a replacement or a symlink.
- A GPUI test chooses a folder, extracts two selected members, and answers
  a real conflict with Keep both for the job. Both originals are preserved,
  both renamed members are written, and the unselected member is absent.
  Real tar tests also cover Replace, Replace if newer in both directions,
  Skip, and Keep both.
- The GPUI FakeRunner matrix verifies Item and Job scopes for Replace,
  Replace if newer, Keep both, and Skip. Stop extracting always sends an
  Item-scoped Cancel, even with the apply-to-all box checked.
- A scripted GPUI progress run covers every event type in pinned xc,
  including a confirmation, a failed entry counted before completion,
  partial results, Retry failed, and cancellation. Tests also verify the
  question queue, the 10,000-line visible log buffer, and the complete
  streamed disk log beyond that buffer.
- The password dialog answers API-6 password questions with a zeroing
  `Secret`. The GPUI FakeRunner test covers the first try, wrong-password
  retry, successful unlock, batch reuse, a new job with no inherited password,
  Skip, and Escape to cancel. Both fixture passwords were absent from the
  clipboard export, the job view and log, and all persisted JSON and log
  records. The paused password state was captured on KWin against the
  520 × 360 artboard with FakeRunner, since pinned xc emits no real password
  questions yet.
- The default `oo7` backend uses encrypted Secret Service sessions. An
  isolated vault test verified save, lookup, an archive change invalidating
  the match, and removal. A stored password goes straight to the engine
  on the first attempt without filling the field. The opt-in Save control
  writes only after a successful job without skips, and the manager never
  reveals saved values.
- Progress, the on-demand question surface, and the status-bar job switcher
  share live engine state. A FakeRunner test keeps two jobs waiting on
  independent conflicts, switches between them, and verifies that a close
  attempt offers to keep them running.
- In an isolated native KWin and Plasma session, two real extractions
  waited on separate conflicts and appeared in Plasma at 66% using item
  counts. Plasma's Cancel button stopped only the second archive, with
  92.7 ms from the cancel signal to JobView termination. The first archive
  finished and its notification opened the extraction destination in
  Dolphin. The on-disk results and both terminal JSON records were checked.
- Progress uses entry counts when xc cannot estimate the byte total. App
  and Plasma progress share the same computation, and the app no longer
  shows a nonzero byte count out of a guessed zero-byte total. Units verify
  this fallback and byte-preserving paths. A separate unit rejects cancels
  from any other D-Bus owner or job view.
- On native KWin, Extract To opened the KDE directory picker in the saved
  destination. An actual on-disk conflict appeared in the app, and Keep
  both produced the name supplied by xc. Native Extract Here also wrote and
  byte-compared a 1,000,000,000-byte member and saved its full job log.
- A second native Extract Here benchmark byte-compared 1,250 files
  totaling 1,000,000,000 bytes and saved all 1,252 progress log lines.
  In the release build on virtual KWin Wayland, GPUI measured 11 foreground
  frames between the job start and finish markers. The first progress
  frame took 11.87 ms. The other ten took 3.46–6.75 ms. This measures the
  draw and present call, not compositor scanout. To collect the same
  timings, run with `ZED_MEASUREMENTS=1 RUST_LOG=xxtract::progress=trace`
  and read the `frame duration` lines between the extraction markers.
- Repeating the same 1 GB extraction after Plasma integration kept all
  1,252 log lines and verified all file bytes again. The first of twelve
  frames took 11.09 ms and the subsequent eleven took 3.09–5.09 ms. A
  separate instrumented release build put 9.97 ms before the end of
  GPUI's layout/prepaint pass on its first progress frame. Browser and
  progress element construction together took only 0.18 ms. The first
  frame bottleneck is in layout/prepaint rather than preparing the
  progress data for the view. No probe code is in the normal build.
- A follow-up GPUI probe measured 12.04 ms shaping a blank label in the
  first progress frame. The dialog now omits an absent subtitle and current
  entry instead of rendering empty text. Visible log rows use one styled
  monospaced line apiece. A post-fix instrumented run measured a first frame
  of 5.57 ms and steady frames of 3.32–4.38 ms. Four uninstrumented release
  runs with the final log layout all verified the full output and log, but
  their first frames measured 31.09, 9.50, 10.46, and 8.62 ms before browser
  caching. The fastest
  of these runs stayed within 5.33–7.80 ms after the first frame. A separate
  CPU-time probe under load also saw individual frames spend much longer
  in elapsed time than on the UI thread's CPU. That gap varies independently
  of the empty-label stall, which was not seen again in the post-fix probes.
- Reproduce the data fixture with
  `python3 scripts/e2e/extraction-benchmark.py create /tmp/Stress.tar.gz`.
  Open it in a release build with frame measurements enabled and Extract
  Here into a fresh directory. Verify every extracted byte and report the
  frames with `python3 scripts/e2e/extraction-benchmark.py report /tmp/batch /tmp/app.log --job-log /path/to/job.log`.
  Use the actual extracted batch directory, captured stderr, and saved job
  log for each run.
- Progress ticks now redraw the dialog without rebuilding the unchanged
  archive browser behind it. The browser still refreshes when a job starts
  or ends. The final Main artboard overlay again matched all ten measured
  borders. The 100k ZIP accepted 599 wheel events and advanced to row 1,313,
  with 292 frames in 5.09 s and a median frame interval of 16.63 ms.
- A scratch run stalled in GPUI's present call for 244 ms while using only
  2.17 ms of thread CPU there. During that stall xc's bounded progress
  queue dropped entry events even though all files were written correctly.
  A dedicated worker now drains xc independently of foreground presents,
  and a headless test waits until the last of 768 files is written before
  polling the runner and verifies every entry's log line. If xc still drops
  events, the job log explicitly says that it may be incomplete. xc does
  not yet expose a lossless progress stream for interactive jobs.
- All four final release runs verified all 1,000,000,000 bytes and all
  1,252 log lines in order. Two stayed below 8 ms for the entire extraction,
  peaking at 6.23 and 7.50 ms. The other two peaked at 8.60 and 10.04 ms.
  Their four steady-frame medians were 2.50–3.49 ms. The 1 GB acceptance
  case passes, with the repeated 8 ms performance check still open for M4.
- Open and View use xc's BRW-4 temporary extraction on a worker. On native
  KWin, Enter launched Kate for a text member and F3 launched Gwenview for a
  PNG. Both copies matched the original member bytes. Normal quit removed
  the copy and its process directory, and fresh startup removed a staged
  abandoned run. Automated tests additionally cover preserving live runs
  and keeping earlier copies available until the window closes, and verify
  that a cancelled copy leaves no temporary file.
- Extraction history is saved as versioned JSON beside the matching full
  log in `$XDG_STATE_HOME/xxtract/jobs/`. A native Extract Here run
  byte-compared both extracted files and verified the request, successful
  result, and complete log after quitting. A partial-result test verifies
  that reading the JSON back preserves raw Unix paths and produces a retry
  for just the failed member. Interactive answers are not recorded.
- The Extract, Progress, and Replace file artboards were rendered offline
  and compared with native dialog captures at 880 × 660, 720 × 580, and
  640 × 420. The ZIP fixture has no encryption or volumes, and the captured
  progress dialog is in its completed state. The conflict dialog omits a
  total count and date comparison badge when the engine or fixture does not
  provide those facts. A refreshed Extract comparison verifies the free-space
  badges and Trash control. The native archive is unencrypted and the host
  has no additional mounted destinations in the capture. The rechecked
  Progress comparison uses the completed 1,250-file extraction and shows
  the visible end of the scrolled log.

## Follow-up verification

- The strict 8 ms foreground budget across repeat runs is still open for
  M4. The passing 1 GB runs do not establish an 8 ms ceiling under load.
- Retest real encrypted archive prompts once xc ENC-1 is available.

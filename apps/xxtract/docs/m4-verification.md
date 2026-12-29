# M4 desktop and polish verification

The original desktop checks used engine snapshot `2f71a40`. The
2026-12-11 checks below use the in-tree `xc-core`. Hosted CI remains deferred.

## Workspace validation

- The xc-core and xxtract package checks passed strict Clippy and 262
  tests, with five ignored. xc's parallel manifest hashing test matched
  the serial digest across full batches and sparse holes.
- A private build switched the pinned `streetlight-host` revision from
  `ashpd/tokio` to `ashpd/async-io`. The host and xxtract passed a combined
  `cargo check`.
  In that same dependency configuration, xv stopped at clipboard types
  and variants missing from the pinned Streetlight revision. The
  workspace pin still selects the original runtime. See MONO-12 in the
  root plan for the upstream dependency work.

## File-manager actions and installation (XD-1 and XD-3)

- `--extract-here`, `--extract-to`, and `--compress` open a standalone
  form or progress window without opening the archive browser. Successful
  jobs close the utility window after saving job records. Failures stay
  visible. An Extract To batch asks for its destination and preferences
  once, and opens one progress view per archive in selection order.
- GPUI tested a three-archive batch. An actual conflict in the first
  archive stopped the other two from starting. Replacing the conflict
  produced all three files at the chosen destination. A separate test
  used engine question fixtures to move an opted-in password between
  jobs, clear a rejected password, and confirm records contain no secrets.
  The pinned engine still lacks real encrypted extraction (ENC-1).
- A native KWin Dolphin test used the installed context menu for all
  three actions. Extract Here wrote the expected member in its wrapper.
  Extract To ran three archives in one utility window and wrote three
  independent records. Choosing Replace if newer preserved the fixture's
  newer first file and extracted the other two byte for byte. Compress
  wrote a ZIP whose contents independently matched its source, and xc
  ran Test before the window closed. The standalone Add and Extract forms
  were compared in KWin against their 880 × 720 and 880 × 660 artboards.
- The installer writes the executable, application entry, metainfo, icon,
  and executable [KIO service menus](https://develop.kde.org/docs/apps/dolphin/service-menus/).
  It asks the built binary for the MIME types it can handle. The
  native run included spaces in the executable prefix, launched actions
  from Dolphin, and opened a `.7z` using `xdg-open` with a default seeded
  only in the isolated test config. The user's default was not changed.
  `desktop-file-validate` passed for the application entry. AppStream
  reports a missing homepage because the checkout has no public URL.
- The installer stages an executable update in its destination directory
  before renaming it into place. A forced partial copy under a file-size
  limit replaced the executable with the previous installer. The updated
  installer preserved the original inode and bytes, removed the partial
  copy, and installed the replacement on retry. The retry and a separate
  installation of the release binary passed desktop-entry validation.
- The installer advertises gzip, bzip2, xz, and Zstandard streams when
  built with those codecs, separately from compressed TAR types. A valid
  compressed TAR remains an archive even under a bare codec suffix. The
  stream tab uses xc's Decompress job and publishes one file, with no
  member list and no option to remove its source. Headless tests checked
  actual decompression, raw filename bytes in output paths and history,
  an empty file, and protection against overwriting a source alias.
- GPUI tested a mixed stream/TAR batch using one destination. A later
  stream paused for explicit replacement consent without reopening the
  destination choice. In the browser, submitting without consent left a
  non-UTF-8 output untouched, and changing only the replacement choice
  allowed the job to finish and save a raw-path history record.
- Native KWin opened all four stream types through `xdg-open` into four
  tabs in the same installed process. Dolphin's xxtract **Extract Here**
  action produced the exact 31-byte gzip payload. The Zstandard browser
  dialog used the Extract artboard's 880 × 660 frame with a stream-specific
  output section. Submitting it without replacement kept the existing
  file, and opting in produced the exact payload. Both jobs left their
  compressed sources intact and wrote successful Decompress records.
  Defaults were seeded only in the isolated test configuration.

## Single browser instance (XD-2)

- The browser owns `dev.xxtract.Xxtract` on the session bus. Later CLI
  launches relay raw local path bytes rather than starting another browser.
  Installed desktop launches also support the standard
  [freedesktop application interface](https://specifications.freedesktop.org/desktop-entry/latest/dbus.html).
  Standalone Dolphin actions do not join the browse instance.
- An isolated D-Bus test exercised the ownership race path, forwarded
  non-UTF-8 paths and standard file URLs, and checked token forwarding.
  Native KWin opened three `.7z` files separately from Dolphin. There
  was one window with three tabs, the D-Bus owner and process stayed the
  same, and the second and third opens raised the existing window with
  forwarded Wayland activation tokens.
- After closing the browser, a standard D-Bus `Open` started xxtract
  from the installed service file and opened the requested archive.

## Views and Settings (XR-4 and XD-4)

- Ctrl+1, Ctrl+2, and Ctrl+3 switch Details, List, and Thumbnails.
  GPUI tests keep the selected entries and current folder across switches,
  restore the per-archive choice, decode visible images off-thread, and
  skip malformed or oversized member data.
- Tools → Settings and Ctrl+, open the same dialog. Apply changes the
  default view for tabs without an explicit view choice and updates Details
  columns immediately. Extraction defaults apply to the next job. Extract
  Here uses the configured conflict policy and keeps its existing folder
  naming. Reopen covers archive and stream tabs.
- Opening a member defaults to a 512 MiB temporary copy limit. Drag-out
  defaults to 512 MiB and 1,000 entries. The configurable byte limits are
  checked before making copies. Turning off the keyring prevents new
  lookups and writes and clears pending keyring choices for current jobs.
- GPUI verified Apply, Escape, session-state output, focus trapping, and
  restoration. State tests loaded pre-Settings TOML and round-tripped the
  new fields. The installed release saved List and session restore on
  Apply and reopened the archive in List mode after quitting. A private
  Wayland run opened Settings with Ctrl+, and closed it with Escape.
  A native KWin capture of the browser aligned all ten tracked region
  borders with the 1360 × 900 Main artboard.

## Selected extraction (XQ-4)

- Extract To sends the selected raw member paths through
  `Request::ExtractSelected`. xc can read selected payloads directly when
  the format and members support indexed reads. Before mapping the
  selection, xxtract checks that the browsed archive is still current.
  Replacing the archive while Extract To was open surfaced a source-change
  error before any destination file or job record was written.
- A private Wayland session selected only a TAR hard link. The previous
  build linked to the stale local file named by the archive link. The
  updated build restored the archived target bytes into the alias and
  left the local target intact. The saved job recorded the exact selected
  path and a successful `extract_selected` result. The installed build
  also passed the same replay with a gzip-compressed TAR.
- Selecting a folder in a 20,001-member TAR restored its 20,000 empty
  files to tmpfs and excluded the unselected sibling. The native replay
  took 1.0 s from clicking Extract to recording success. Extract Here
  restored both members in the hard-link fixture to the same inode and
  saved a whole-archive `extract` record.
- A GPUI regression also verified Keep both with two existing files.
  The originals remained intact, and the new alias contained the bytes
  from its unselected archive target. History tests round-tripped both
  request variants with non-UTF-8 paths.
- The installed build's KWin capture matched the Extract artboard's
  880 × 660 frame and sampled palette. The title, options, and footer
  matched the previous build pixel for pixel. The destination tree showed
  different expanded directories when captured.

## Drag-out and temporary copy limits (XE-8 and XQ-4)

- Drag-out stages the selected entry IDs from the open index. xc checks
  the logical output size after resolving hard links and bounds each file
  while writing its data and sparse holes. View and Open use the logical
  size of the linked payload for their temporary copy limit.
- The previous build reported a missing target for a forward TAR hard
  link dragged by itself. In private KWin, the new build dropped just the
  alias into Dolphin with the exact contents of its unselected target.
- Headless tests covered forward and backward aliases, rejection below
  the combined payload size, acceptance at the exact limit, cleanup on
  rejection, and sparse output bounds.
- A native Wayland replay set the temporary copy limit to 1 MiB and
  selected a link to a 2 MiB archived file. Drag-out and F3 both showed
  the configured limit and produced no temporary payload. All ten Main
  artboard borders matched the release build's KWin capture.

## Keyboard walkthrough (XQ-1)

Start in the browser. Ctrl+O opens the desktop file chooser. Use its arrow
keys and Enter to select an archive. Ctrl+Tab switches tabs, Tab moves
between the toolbar, folder tree and archive list, and arrows navigate
the focused tree or list. Use Enter to open an item, F3 to view a file,
Ctrl+F then Enter to search the whole archive, and F1 for the shortcut menu.

| Dialog or operation | Keyboard route |
|---|---|
| Page through entries | Page Up and Page Down move one visible page in Details, List, and Thumbnails. Hold Shift to select the intervening entries. |
| Entry context menu | From the file list, use Shift+F10 or the Menu key. Use the arrow keys to choose an action, Enter to activate it, or Escape to return to the list. |
| Resize Folder or Details pane | Tab or Shift+Tab to its divider. Left and Right move it. Home and End set the pane to its minimum or maximum width. The app saves the width. |
| Sort, resize, or show Details columns | Tab from the entry list to the column headers. Left and Right select a visible column. Enter or Space sorts. Shift+Left and Shift+Right resize. Shift+F10 opens the visibility menu. |
| Settings | Ctrl+, then Tab or Shift+Tab through the controls. Enter or Space selects the focused value or toggles the checkbox. Activate Apply, or press Escape to discard the draft. |
| Add an archive | Ctrl+N or Alt+A. Tab through source, destination, format and verification controls. Activate Create. The overwrite prompt offers Cancel and Replace. |
| Extract To | Alt+E. Tab to the destination field or Browse, choose the extraction options, and activate Extract. |
| Conflict | Tab to a resolution. Toggle the scope checkbox with Space and activate the resolution with Enter. |
| Password | Type directly in the focused password field and submit with Enter. Tab reaches visibility, batch reuse, keyring, Skip, and Cancel where available. |
| Progress | Tab to Background, Hide log, or Cancel. Activate Cancel and confirm if prompted. The result offers Close and, when present, a retry or folder action. |
| Test and Info | Alt+T starts Test. Alt+Enter opens Info. Tab to the Summary, Test results, or Checksums controls. |
| Convert | Alt+C opens Commands. Move to Convert and press Enter. Tab through output, format, and compression options and activate Convert. |
| Move to Trash or cancel running jobs | Read the prompt, then Tab to the intended outcome and press Enter. Escape returns to the previous context where offered. |

Settings has an automated keyboard circuit. A private high-contrast
Wayland run opened Extract, Add, Info, Convert, Settings, and Test from the
keyboard and used Escape between dialogs. Ctrl+O opened the real GTK
portal chooser. Entering a path and activating Open populated the
archive browser, and cancelling a second chooser left the tab in place.
In the native conflict dialog, Tab and Enter activated both Replace and
Stop extracting. The saved results and destination bytes matched each
choice. Password choices have GPUI coverage. The shared Blackbird
contrast test passed for all themes and accents.

Both browser dividers now expose their width, limits, and 16 px step to
assistive technology. The normal-window test reached both dividers by
Tab and Shift+Tab, checked their limits, and verified the saved widths.
A private Wayland keyboard run captured the accent focus bars on both
dividers. In KWin, AT-SPI read and changed both widths, and the new
widths appeared in the saved settings. Before resizing, both pane
borders aligned with the Main artboard at x=246 and x=1069.

The Details header has one Tab stop and scrolls the selected column into
view. The window test sorted and resized columns, hid the active column,
and verified that focus returned to Name and reached the previously clipped
Method column. The existing mouse resize and visibility tests passed. A
private Wayland keyboard run captured both the Size and Method focus
outlines and saved both widths and Size's visibility. Before keyboard
focus, the KWin captures matched pixel for pixel and the pane borders
aligned with the Main artboard.

Details rows expose a table cell for each visible column when assistive
technology is connected. A native KWin AT-SPI test enabled accessibility
after opening a ZIP, then read all nine cells in header order for a
member, including Size, Modified, CRC32, and Method. Reopening with
Size hidden exposed eight cells in the same order as their headers.
The archive pane pixels matched the prior release, and the pane borders
aligned with the Main artboard.

In a private Wayland session, Shift+F10 opened the entry context menu in
Details, List, and Thumbnails. Enter opened Properties from the menu, and
Escape returned focus to the list so the menu could be opened again. The
GPUI test also exercised the Menu key and Copy path, checked that opening
the menu preserved a multi-selection, and verified the anchor beside the
focused grid row. A KWin capture aligned both pane borders with the Main
artboard. Compared with the prior release, two pixels changed by one
colour-channel level.

Page Up and Page Down now use the measured list viewport. In a 1360 × 900
private Wayland window with 240 entries, Shift+Page Down from the first
entry selected 26 entries in Details, 97 in List, and 31 in Thumbnails.
The prior release selected 21, 5, and 7. Page Up returned to the first
entry in all three views. The GPUI regression also checked a shorter
window and a view switch after scrolling without a selection. The resting
KWin capture matched the prior release pixel for pixel, with both pane
borders aligned to the Main artboard.

## Performance and failure paths (XQ-2 and XQ-3)

- Determine whether the archive has one safe root directory when opening
  its index. Previously Extract To sorted the whole root directory on
  the foreground thread for that check. On the flat 100,000-entry ZIP,
  two private Wayland comparisons measured warm median Alt+E-to-buffer
  times of 38.43 and 40.07 ms with the prior release and 23.63 and
  30.11 ms with the update. Each median covers four warm dialog opens.
  The KWin capture matched the Extract artboard's 880 × 660 frame and
  sampled palette. The 8 ms foreground and scrolling gates remain open.

- The release 100,000-entry headless fixture built its tree in 35.9 ms
  after listing and searched the whole archive in 6.1 ms. In a separate
  virtual Wayland 60 Hz run, scrolling a 100,000-entry ZIP produced
  289 draws in 5.07 s (57.0 per second), and searching it returned matching
  rows. The frame trace includes buffer submission. In a virtual KWin
  session, a cold compositor and empty browser submitted their first
  buffer after 603.0 ms. The next launch took 156.6 ms with the 100k-entry
  archive. A repeat measured 291.3 ms for the empty browser on a fresh
  compositor, then 131.8 ms with the 100k-entry archive and 129.9 ms for
  the empty browser. Five fresh virtual KWin sessions with the installed
  build measured 147.5–194.0 ms for the empty browser and 126.8–187.2 ms
  for the following launch with the same 100k-entry archive. The earlier
  603.0 ms cold outlier has not recurred in those repeats.
  On a private 144 Hz Wayland output with GPU-backed
  compositing, scrolling the same ZIP produced 715 frames over 5.087 s
  (140.56 fps). The median main-thread frame took 6.12 ms, and the
  slowest took 22.66 ms. Opening that ZIP over D-Bus in an already running
  browser submitted the loading state after 12.8–15.4 ms and the populated
  list after 462.4–486.0 ms. Headless timings on the same ZIP measured
  228.9–250.1 ms to open the xc index, 24.9–38.9 ms to build its tree, and
  46.6–52.0 ms to build the full row snapshot. Reusing the local-time
  conversion for repeated ZIP timestamps cut index time to 10.4–15.6 ms
  on this fixture. An alternating baseline and updated-build run in one
  Wayland session measured 346.4–409.8 ms before the change and
  116.8–175.8 ms after it for the populated list.
- Building the tree and sorting and preparing its rows now allocate less.
  An alternating Wayland run measured 97.8–107.8 ms from D-Bus Open to
  the complete list with the timestamp fix alone, and 73.7–87.4 ms with
  those additional changes. Headless runs built the tree in 15.4–23.6 ms
  and the full row snapshot in 22.8–27.5 ms. The 1360 × 900 captures came
  out pixel-identical for the benchmark. A fresh KWin artboard comparison
  differed only in the recent archive history.
- Two further private 144 Hz runs with the updated browser measured
  median draw-and-submit times of 5.00 and 5.19 ms, with maxima of 16.48
  and 9.87 ms. Both ran on the same private output as their baselines.
  Some 8 ms overruns persist. Presentations on the physical 143.93 Hz
  output still need to be measured.
- Main-thread sampling during 100k-entry Details scrolling found layout,
  style resolution and glyph painting among the largest costs. Plain
  metadata cells now lay out their text directly. Output callbacks from a
  private 144 Hz compositor counted 57.3 and 62.7 presented commits per
  second for the baseline and 60.0 and 63.8 for the updated build under
  concurrent host load. Median draw-and-submit time was 14.5–14.7 ms on
  the updated build. The display-rate target and 8 ms ceiling remain open.
- Paint the fixed-width Details metadata together in one canvas per
  visible row. Name, lock, selection, and row interaction still use the
  usual elements. Two alternating private 144 Hz runs on the same
  100k-entry ZIP reported 59.54 and 71.82 presented commits per second
  before this change, and 110.15 and 95.29 afterward. Process CPU per
  draw moved from 13.30 and 11.98 ms to 7.73 and 8.48 ms. The candidate
  draw-and-submit medians were 8.21 and 9.01 ms, with peaks of 26.08 and
  52.10 ms. Both runs shared the machine with other workloads.
  The baseline and candidate KWin captures matched pixel for pixel at
  the Main artboard size and at 125% app scale with narrower columns
  and high contrast. The physical display and remaining long frames
  still need verification.
- Group the clipped metadata glyphs in one paint layer per row. In a
  second paired private 144 Hz comparison, main-thread CPU per draw
  fell from 10.72 to 10.18 ms and from 9.45 to 8.98 ms. Presented
  commits per second increased from 80.06 to 81.93 and from 88.81 to
  91.62. The host had concurrent workloads and both updated runs
  still exceeded the 8 ms frame budget. The Main KWin archive pane
  matched pixel for pixel. The full narrow-column capture at 125% app
  scale in high contrast also matched. Clicking a metadata column
  selected its row, and End moved selection to entry 100,000.
- Draw each ordinary filename and its extension badge in one Details
  canvas. In two paired private 144 Hz runs on the 100k-entry ZIP,
  presentation increased from 105.53 to 112.65 and from 100.32 to 126.58
  commits per second. Main-thread CPU per draw fell from 8.65 to 7.62 ms
  and from 9.14 to 6.60 ms. The updated medians were 7.21 and 6.03 ms,
  with peaks of 23.65 and 18.59 ms. Host workloads were active during
  both pairs. KWin captures matched pixel for pixel at the Main artboard
  size and at 125% app scale in high contrast. The comparisons included
  Unicode filenames, clipped metadata, and ellipses in a narrow Name
  column. Clicking a badge selected its row. End and F3 handed off a
  byte-for-byte copy of entry 100,000. Physical-display and worst-frame
  checks remain open.
- Two rendering experiments were tested and removed. A per-pass layout
  cache reduced presentation on both 100k-entry runs with varied sizes,
  timestamps, and CRCs, from 105.68 and 113.48 to 93.49 and 105.31 commits
  per second. A combined row canvas matched the KWin captures and reached
  141.91 commits per second in one varied-data run. Across four pairs it
  changed mean main-thread CPU per draw from 6.93 to 7.35 ms on repeated
  values and from 8.11 to 7.60 ms on varied values. Reversing run order
  still produced mixed results under concurrent workloads. The installed
  layout is the individually painted filename and metadata canvases.
- Three metadata clipping experiments used a 100,000-entry ZIP with
  varied sizes, modification times, and CRCs on a private 144 Hz
  output. Deferring formatting until a cell entered the viewport raised
  main-thread CPU per draw from 4.27 and 4.08 ms to 5.41 and 4.39 ms
  at the default widths. Skipping only text shaping raised it from
  4.31 and 4.10 ms to 4.71 and 4.65 ms. Trimming both ends of the column
  list before layout raised it from 6.15 and 7.21 ms to 7.17 and 8.30 ms
  at the default widths. With wider columns, trimming improved one
  run (7.04 to 5.29 ms) and slowed the repeat (5.75 to 6.68 ms).
  The first two experiments matched the KWin
  captures at both scales and the private Wayland captures at both
  horizontal scroll positions. The installed renderer remains the
  baseline, which clips glyph painting. The 8 ms gate remains open.
- A release probe dispatched wheel events inside its own browser window
  for five seconds after all 100,000 ZIP rows had loaded. On the private
  144 Hz Wayland output, the compositor reported 666 presentations
  (133.07 per second), with a 6.89 ms median presentation interval and a
  22.54 ms longest interval. GPUI recorded 573 draw-and-submit timings,
  with a 6.16 ms median, a 20.33 ms maximum, and 88 timings above 8 ms.
  KWin exposes the same presentation feedback protocol on DP-3, which
  runs at 2560 × 1440 and 143.933 Hz. KWin did not report a 20-second
  idle period during the 75-second wait, so the probe did not open a
  window on the physical display during that attempt.
- A separate release probe timed scene building, layout and prepaint,
  painting, and graphics submission in the same draw. It dispatched
  wheel events inside its own window on the varied 100k-entry ZIP.
  The private Wayland runs used default, wide, and default column widths.
  Their median full draws took 2.56, 2.41, and 2.48 ms. Median scene
  building took 2.08–2.22 ms, including 1.29–1.34 ms for layout and
  prepaint. Median graphics submission took 0.28–0.29 ms, and acquiring
  the surface buffer took 0.055 ms at the median in each run. One of
  2,437 draws exceeded 8 ms. It took 8.95 ms elapsed, with 8.23 ms in
  scene building, 0.50 ms in submission, and 2.04 ms while the main
  thread was off CPU. The virtual output's callbacks arrived faster
  than its configured 144 Hz mode, so they cannot establish the physical
  display's scroll rate.
- On the physical 143.933 Hz DP-3 output, KWin reported 719
  hardware-timed presentations over 5.005 seconds (143.67 per second).
  The median presentation interval was 6.948 ms, and the longest was
  13.895 ms. One presentation feedback request was discarded. Two of
  720 full draws exceeded 8 ms. The slowest draw took 10.19 ms, of which
  8.78 ms was scene building, 0.97 ms was graphics submission, and
  0.60 ms elapsed while the main thread was off CPU. Its scene build
  used 8.19 ms of main-thread CPU. A repeat measured 608 presentations
  over 5.013 seconds (121.28 per second), with a longest interval of
  20.85 ms. In that run, 42 of 606 draws exceeded 8 ms and the slowest
  took 15.41 ms. Scene building used the most CPU in every slow draw.
  Median scene construction and submission took 2.39 and 0.29 ms in the
  first run and 3.89 and 0.59 ms in the repeat. The probe opened a
  non-activating window only after KWin reported desktop idle and
  dispatched input inside that window. Both performance gates remain open.
- Replacing the blank lock cell with row padding preserved the archive
  pane pixels in KWin at 100% and 125% app scale, including rows with
  both set and clear lock flags. On the private 144 Hz output, median
  layout and prepaint CPU time was 1.59–1.71 ms across two baseline runs
  at default widths and 1.70–1.79 ms across two candidate runs. The
  wide-column pair improved from 2.13 to 2.04 ms. The default layout
  showed no repeatable improvement, so the experiment was reverted.
- A bounded per-window cache reused shaped metadata across scroll frames.
  A probe compared the cached path and the uncached equivalent in the
  same draws on the varied 100,000-entry ZIP. Of 9,984 measured rows,
  91.7% hit the cache. Formatting and shaping averaged 3.15 µs of
  main-thread CPU per row with caching and 7.88 µs without it, a saving
  of about 0.14 ms per frame with 30 rows. In the first full-speed
  comparison, one pair improved and one slowed. With the run order
  reversed, the baseline presented 103.60 and 115.83 commits per second
  and the candidate presented 102.02 and 109.46. The host was busy in
  both comparisons. Pixels matched through a warm sort and column resize
  in private Wayland and in the 125% high-contrast KWin capture. At the
  Main artboard size, two pixels differed by one color-channel level and
  the pane borders aligned. Reverted the cache after the full scroll
  comparisons. Both scroll performance gates remain open.
- Three 1 GB Extract Here runs on virtual KWin each verified every byte
  across 1,250 files and all 1,252 ordered job log lines. Before prewarming
  the font faces and skipping the redundant resize, their slowest
  frames were 16.89, 12.29, and 13.22 ms. Afterward they were 7.70, 2.95,
  and 4.36 ms. The bench uses `ZED_MEASUREMENTS=1` and
  `RUST_LOG=warn,xxtract::progress=trace`.
  Three repeats with the installed cancellation fix peaked at 6.69,
  5.89, and 4.40 ms, with the same byte and log checks.
- An actual extraction on a private 1 MiB tmpfs returned the engine's
  `no_space` result and left the failure dialog visible. A removed
  archive cannot hand out a stale temporary member. GPUI verified that
  the user sees the missing-file advice and can open another archive.
  Private Wayland also showed the missing and unreadable file messages,
  rejected a truncated ZIP, and opened a good ZIP afterward. With `rar`
  removed from the application's PATH, the disabled RAR control explained
  which helper to install.
- Python's `zipfile.writestr` can record Unix permissions without a file
  type. xc now uses the ZIP directory hints for these entries and rebuilds
  old cached indexes. In a private Wayland session, F3 handed off a
  temporary copy that matched the original fixture byte for byte.
- Cancel and Escape can now interrupt destination preparation. A GPUI
  test delayed the worker until after cancellation and verified that it
  could launch no extraction and removed the unused empty destination
  wrapper. A headless test also checked that cleanup preserves a wrapper
  containing a file and a wrapper replaced by another process.
- A regression test cancelled extraction and bare-stream decompression
  after the engine reported payload progress. Both jobs returned
  cancelled, kept the existing destination file byte for byte, and
  cleaned up staging files. The archive engine also has a test that
  preserves a concurrent change to an existing destination. Full
  cancellation-phase coverage remains open.
- Once the engine accepts a stop request, the job window immediately
  shows `Cancelling…` and stops offering answers to pending questions.
  GPUI tests check the transition before the result arrives for both a
  conflict and a password prompt. Three private Wayland runs clicked
  Cancel during a 1 GB extraction. The browser received the terminal
  `Cancelled` result in 84.7, 98.1, and 93.1 ms from dispatching the
  click. Logs identified the interrupted member, and later members
  were left unextracted. A native keyboard replay verified the destination
  bytes for both Replace and Stop extracting. A KWin capture of active
  progress matched the Progress artboard's 42 px title bar and 56 px
  footer within the 720 × 580 dialog.
- A stop requested after the engine has published its output preserves
  the successful result, then ends the workflow. Two GPUI tests withheld
  the success result of a real job until Cancel was clicked. The newly
  created archive and extracted files remained intact. Verification,
  the Trash offer, and the next archive in the batch did not start.
  A private Wayland replay sent Cancel just after the first archive's
  last member was written. The prior build started both jobs. The
  updated build explained that the first job had finished, saved one
  success record, and preserved all 1,000,000,000 output bytes and all
  1,252 log lines. The second job did not start. The KWin active progress
  capture kept the title bar, footer, and frame of the Progress artboard.
- Engine tests request cancel during compression, archive finalization,
  codec finishing, Test's read, and the three RAR helper phases. Each case
  preserves the input and prior output and leaves no destination staging
  file. The RAR cases ran with the installed helper. xc's existing tests
  also cover cancellation while indexing and while waiting for an answer.
- Convert reports `Extracting files for conversion` while it stages the
  source archive. Encoding owns the entry and byte counters and emits
  the single completion event. Two private Wayland runs cancelled after
  seeing at least 94 staged files. The terminal results were saved in
  130.5 and 147.1 ms from dispatching Cancel. Both runs removed the
  staging directory and preserved the input and existing destination.
  A successful retry verified the ZIP CRCs for all 1,250 files and
  removed its staging directory. The new stage used the existing
  Progress frame and matched the KWin reference title and footer sizes.
- Test now checks cancellation while expanding holes in a sparse TAR member.
  In two paired private Wayland runs on a TAR with a 128 GiB logical member,
  the saved Cancelled result appeared 650.2 and 666.1 ms after issuing the
  click before the fix, and 96.1 and 95.4 ms afterward. The terminal dialog
  identified the interrupted member in its log. An extraction regression
  cancels during a later sparse extent, checks the existing output and
  staging cleanup, then retries and checks the restored data and holes.
  A separate xc check cancelled after the sparse writer emitted payload
  and verified that the previous archive was preserved.
- Extract now reports `Finishing extraction` while xc resolves deferred
  hard links and restores directory metadata. Two private Wayland runs
  of the prior release showed that Cancel could be accepted during a
  1,800-link chain and still report success after writing all the links.
  The updated release saved the Cancelled result 153.0 and 147.4 ms
  after dispatching Cancel. It left 32 and 22 links respectively and
  preserved the archive and the bytes of the extracted target. A KWin
  capture showed the new phase with the Progress artboard's frame, title
  bar, footer, and colors. The regression also cancels as finishing
  starts, then retries in the same folder and checks directory timestamps
  and hard-link identity. In KWin, repeating Extract Here with Replace on
  a copy of the cancelled output reproduced 1,800 inode mismatches with
  the prior release. The updated release restored all 1,800 aliases to
  the same inode as the restored target and preserved the archive and
  member bytes. The automated regression also covers a forward chain with
  old aliases still in place when a second cancellation arrives.
- Closing Add stops its source snapshot for a requested Trash handoff.
  The snapshot uses the dialog's existing cancellation token. A headless
  test verifies that a cancelled snapshot returns cancellation and
  preserves the source. A native smoke test of the installed binary ran
  Add and its verification job, checked both saved success records, and
  read back the ZIP member byte for byte.
- Closing or refreshing a tab cancels index preparation and pending
  folder work. A new view request supersedes an in-flight list or search.
  Tests interrupted tree construction and listing at work checkpoints
  and confirmed that tree preparation can be retried. In a private
  Wayland run, Ctrl+W closed a tab while it was reading a compressed TAR,
  and the same browser then populated the 100k-entry ZIP.
- The installer located the release binary from Cargo without an explicit
  `--bin`. The desktop entry passed validation and the installed release
  activated on the Plasma session bus. The isolated D-Bus ownership and
  Secret Service round-trip tests passed.

## Windows shipping work

- XWIN-01 through XWIN-04 have development implementations. The native x64
  Shell test loaded the actual COM factory, supplied a Shell item for
  `Photos.tar.gz` and invoked **Extract to Photos\**. The output matched
  the fixture and the existing `Photos` folder stayed intact. **Open folder**
  opened `Photos (2)` in Explorer. The command ran in one standalone window.
- 116 launcher, core and UI tests passed on Windows x64. Coverage includes
  an ordered 500-path handoff above the command-line limit, native path
  validation, numbered folder reservation, cancellation, and verified ZIP/7z
  creation with Japanese member names. The protected-header UI tests cover a
  rejected password keeping the tab locked and cancellation removing the
  unused extraction folder.
- The native Shell test handed 500 long, Unicode archive paths to one xxtract
  process. All 500 jobs succeeded with one output per input. The three-archive
  batch also showed a result and an **Open folder** button for each archive.
- With 7-Zip 26.06 x64, both apps tested and extracted xxtract's quick ZIP
  and 7z outputs. The Shell test extracted archives created by 7-Zip through
  the same batch path. Both directions preserved Japanese names, file bytes
  and empty folders. The rest of XWIN-05's format matrix remains open.
- The optimized MSIX build and 7-Zip each extracted the other's ZIP64
  archive with the same SHA-256 for a 4,294,967,306-byte file. Both tools
  accepted the corresponding ZIP64 archive in their integrity tests.
- The unpacked MSIX also extracted non-solid 7z, gzip/xz/Zstandard TAR and
  a bare Zstandard stream. RAR4 and RAR5 passed **Test archive**. The
  RAR4 fixture's symlink prevented the reference extraction on this host,
  where the account lacks symlink creation privileges.
- All ten xc-core encrypted archive tests passed on Windows x64. They
  cover ZipCrypto, WinZip AES and encrypted 7z headers, a wrong password
  leaving no files, and an explicit unsupported error for encrypted RAR.
  The application can unlock protected headers in a tab.
- MakeAppx built and unpacked the optimized x64 MSIX on Windows build 26300.
  The COM command and executable unpacked from it extracted the same test
  archive. The package includes license notices and a software inventory.
  Classic registration and removal preserved a seeded ZIP default in an
  isolated registry key.
- The tested `0.0.1.0` development MSIX had SHA-256
  `e26f106830af984f20be4288b37d736c2bff56adfff02b27e8f4981081b3a38b`.
- The `0.0.1.2` development candidate adds the app-local Microsoft C++
  runtime found in the release import table. Its SHA-256 is
  `616feaee7dd6af12c615a7e739681cdf81c1041c9c010a73b5952f440e6e6d0f`.
- Loose registration failed with
  `0x80073CFF` on this host because developer deployment is disabled.
  Verification of the installed first right-click menu and trusted release
  installation remains open. The KWin artboard comparison is also open.
- Scoped Clippy passed with warnings denied. Workspace Clippy and tests on
  Windows stopped in `xct`'s POSIX C code on MSVC. Workspace formatting
  reported unrelated differences.
- A targeted regression test passed for verified creation with a destination
  hard-linked to a selected input. The job refused to publish and both names
  retained their original bytes.

### Encrypted sharing and archive integrity

- The Add dialog now writes AES-256 ZIP and 7z with encrypted headers. The
  engine rereads the staged archive before publishing it. Log and history
  records include the encryption choice and exclude the password.
- The Windows release verifier passed scoped formatting and strict Clippy,
  120 app tests and 20 engine tests on Windows 11 x64 build 26300. The Add
  dialog test rejected mismatched passwords, then 7-Zip 26.06 independently
  tested the outputs using an ASCII password for AES ZIP and a non-ASCII
  password for 7z. The test passed the credentials through 7-Zip's password
  prompt and searched xxtract's job history and logs for leaks.
- The unsigned `0.0.1.3` development MSIX had SHA-256
  `8190314a826e3b629ba25441c5b59534cc01fcb6067a324c52aeae72b0098fcf`.
  On NTFS, **Test archive** in the unpacked package accepted a renamed ZIP,
  rejected a ZIP with no central-directory end record as truncated, and
  named the missing `.7z.002` in a split set. A ZIP fixture declaring
  WavPack compression reported `unsupported_method` and named its failing
  member, matching the 7-Zip classification.
- Extract To accepts a chosen folder before prompting for encrypted headers.
  The GUI test rejected a wrong password, left the member unwritten, and then
  extracted the correct bytes after retry.
- The format matrix exposed a false pass for a ZIP whose payload was intact
  and whose central-directory end record was missing. Test now requires the
  end record. Renamed ZIPs still work, and the salvage reader can still visit
  recoverable members.
- The unpacked `0.0.1.2` release identified the missing `.7z.002` by name.
  When all nine volumes were present, two later parts each extracted the
  correct bytes in separate jobs. That run reproduced the duplicate
  extraction that XWIN-11 addresses.
- For XWIN-07, the native Shell command in the unpacked `0.0.1.2` MSIX
  extracted an NTFS ZIP with a `Zone.Identifier` stream containing `ZoneId=3`.
  The payload matched the source fixture and carried the identical stream.
- The Windows UI tests also checked the exact stream on two member copies at
  the desktop Open handoff and on a direct file and a nested file at the
  drag-out handoff. Open refused a script and an installer package without
  calling the desktop. This exercised the application handoffs with the GPUI
  test platform. A native drag into Explorer and an exFAT destination remain
  open.
- The native Shell command in the unpacked `0.0.1.3` candidate extracted a
  ZIP member to a 405-unit NTFS path and preserved its Unicode name and bytes.
  The same batch extracted the RAR5 fixture with matching SHA-256 and UTC
  modification time against 7-Zip 26.06.
- With two replacements and one new member in an NTFS fixture, holding the
  final destination file open caused extraction to restore the earlier
  original and remove the new file. The engine reports the full locked path.
  A retry after closing the file completed all three writes. The Windows
  journal recovery test also restored a parked original from an interrupted
  transaction with a partial journal record.

### XWIN-11 split archive selection

- The Windows core and GPUI tests opened and extracted a split TAR selection
  once, even when the later part came first. Grouping retained the order of
  unrelated paths and reported the name of a removed middle part. A complete
  set was ineligible for moving the source to the Recycle Bin.
- The native Shell test offered archive actions for later `.7z.009`,
  `.zip.008` and `.part0003.rar` files. Ordinary `.001` files and `.000`
  suffixes offered only compression actions.
- The unsigned `0.0.1.4` development MSIX had SHA-256
  `6cde8f9089a3853a68c1f875420a84316083c0932cb21aef4446479842516de7`.
  The release verifier passed strict Clippy, 124 application tests and 22
  engine tests on Windows 11 x64 build 26300.
- The unpacked candidate tested a split 7z, a numbered ZIP, a classic split
  ZIP and a multipart RAR. Eight selected files produced four jobs in
  first-selection order. Extraction of the 7z and both ZIP sets produced
  one destination per archive and the expected bytes. The packaged Shell
  command extracted a three-part RAR once when its last and first parts
  were selected. The member's bytes and timestamp matched 7-Zip 26.06.
  Selecting two parts of an incomplete 7z set produced one result naming
  the missing `.7z.002`.
- The Add dialog in `0.0.1.4` left volume size disabled. The
  [split creation checks](#xwin-11-split-creation) cover the newer job API
  and Add dialog. Installed Explorer and KWin design checks remain open.

### XWIN-12 in-place editing

- The Windows archive tests exercised verified ZIP and 7z rewrites with a
  Unicode rename, a deletion, a replacement and an addition. A locked
  original kept its bytes. After the lock and old index were released, the
  edit succeeded, retained Mark of the Web, and extracted the expected
  member data. 7-Zip 26.06 tested both edited formats. The revision
  check also refused stale edits after replacement and after an in-place
  modification with the same size and restored last-write time.
- The Windows browser test dropped an addition and a replacement into a
  ZIP, renamed a member with F2, deleted another, and checked the reloaded
  archive. It started with a prepared drag, whose archive handle was released
  before the edit. The engine's fault-injection test cancelled a staged edit
  and separately corrupted staged output. Both cases kept the original bytes.
- The unsigned Windows x64 `0.0.1.5` MSIX had SHA-256
  `17fa86f264ab20f1df978732c280f7d9defd6da2073e6ae53506b28936e6f4a5`.
  Scoped formatting and strict Clippy passed, along with 125 application tests
  and 24 engine tests. The executable unpacked from the package completed a
  standalone Test job. The installed Windows and KWin checks remain open.
- Workspace formatting still reports changes in `tools/xdis`. Workspace
  Clippy stops in `xct`'s Unix C locale code. Workspace tests also stop at
  `x-hosts`' Unix SSH permission APIs on Windows.

### XWIN-13 member browsing and clipboard

- On Windows x64, the optimized 100,000-entry TAR fixture built its tree in
  35.9 ms after listing and found all 1,000 matching members in 7.9 ms.
- Windows browser tests opened a nested ZIP with Enter, browsed its members
  inside xxtract and removed its temporary copy when the window closed. The
  nested tab is read-only and uses the outer archive's folder as the default
  extraction and conversion destination.
- The GPUI clipboard handoff test staged only the selected subtree, checked
  its native paths and Mark of the Web, and checked cleanup on close. Core
  tests cover aborted copies, staging limits and abandoned directories after
  restart. The isolated native clipboard test stopped before accessing the
  clipboard because Windows denied creating its private window station.
  The interactive keyboard paste passed in the
  [0.0.3.10 candidate](#xwin-11-through-xwin-15-windows-00310).
- On Windows 11 x64 build 26300, the native Shell folder drop target accepted
  a copy-only data object and copied a Unicode subtree to another directory on
  the same NTFS volume. The staged source and destination both contained the
  expected bytes. xxtract now offers Copy for member drags so the destination
  receives independent files. The regression test uses a scratch folder and
  exercises the Shell drop target without moving the pointer.
- For the interactive check, open a ZIP with two subfolders and select one
  containing a Unicode filename. Drag it into an empty Explorer folder.
  Repeat with Ctrl+C in xxtract and Ctrl+V in a second empty folder.
  Close xxtract and compare both destination trees with the selected subtree.
  Use a disposable desktop session so the clipboard check can replace its
  contents. Repeat a drag with Escape to check cleanup while xxtract stays open.

### XWIN-14 Windows conveniences

- The Windows Credential Manager test wrote and removed a synthetic password
  under a unique archive key. It verified opt-out reads, successful reload,
  refusal to reuse a credential after the archive changed, and Forget.
  Upgrading from the former Windows settings leaves Credential Manager off.
- The taskbar reports active jobs and the completion notification routes its
  opaque tag to an open extraction folder or a selected archive. Result
  routing is scoped to the running xxtract process. The real Windows taskbar
  and notification click still need verification with the installed package.
- The Windows GPUI test completed a three-input extraction batch with an
  intervening output conflict. It received one notification when the summary
  opened and none while the batch was still running. The simulated activation
  brought the summary window back to the foreground. In a second test, Skip
  preserved the existing file and the batch reported **Completed with issues**.
  Closing the summary dismissed that notification. The title, message body
  and action label contained no archive or member names.
- In the signed package, start a slow extraction from Explorer and observe
  taskbar progress. Use a password or overwrite question to check the paused
  state and then resume the job. Start two batches to separate destinations.
  Open the second batch's completion notification first and verify its result
  rows, then open the other notification and verify that it reveals the first
  batch. Check the notifications for archive and member names.

### XWIN-15 advanced creation presets

- The Add browser test saved ZIP Store as a named profile, switched to
  Deflate, reapplied the saved profile and read method 0 from the produced
  ZIP's local header. The profile file contained the method and level with
  no password, source or output path, or overwrite permission.
- The Add dialog shows the format's solid mode and exposes XZ dictionary
  sizes and thread caps where xc supports them. An explicit XZ dictionary
  and thread cap are mutually exclusive in the engine. Existing profiles
  load using their original level and verification options.
- The native mapped-creation suite passed all three tests, including XZ
  dictionary and compressed-TAR thread settings, invalid options, and stale
  overwrite confirmation.

The updated Windows workspace-wide checks still report formatting in
`tools/xdis`, POSIX C headers and locale APIs in `xct`, and Unix-only
imports in the `xattr` dependency when building the full workspace.

### P1 development package

- The unsigned x64 Windows `0.0.1.6` MSIX has SHA-256
  `b8934c65dd8d30d95aaa709da184ddfa05c796b8acd7de25e4933e65bca36e87`.
  It was built on Windows 11 x64 build 26300 with NTFS. The scoped checks
  passed formatting, strict Clippy, 129 application tests and 27 engine
  tests, including the mapped-creation suite. The Credential Manager
  round trip and the 100k-entry release benchmark passed separately.
- The verifier exercised per-user registration and cleanup in an isolated
  registry key. MakeAppx unpacked the package, its SHA-256 matched the
  adjacent checksum, and the unpacked executable returned the 25 archive
  extensions in the manifest. Trusted installation, interactive Explorer
  and desktop notification checks, and the KWin comparison remain open.

### Portable release and exact MSIX checks

- Windows 11 x64 build 26300 on NTFS produced the unsigned `0.0.1.8` MSIX
  with SHA-256 `937919f070857d0bc4c5f195e3cc0ce629ff890f4b1b00b3f402884f6f436589`
  and portable ZIP with SHA-256
  `e7a9eca11d29e78e8bbe4ea1b5a0a5822eb9f9a0a63c49a20f8d488da63172ab`.
  Scoped formatting, strict Clippy, 129 application tests and 27 engine
  tests passed. The verifier unpacked the exact MSIX, checked 25
  registered extensions, and queried its COM server for six file and folder
  selections. It unpacked the portable ZIP and checked the executable and
  app-local runtime against the MSIX.
- The extracted portable executable completed Test and a two-archive
  **Extract to archive folder** batch on a secondary Windows desktop.
  An existing `Photos` folder stayed intact. `Photos (2)` and `Photos (3)`
  each contained the expected bytes. The checked Explorer registration,
  default ZIP association and notification identity keys stayed unchanged.
- The COM server unpacked from the MSIX launched the identical executable
  in portable mode for a single selection of 500 ZIPs. A file path list
  above 109,000 UTF-16 units reached one app instance and produced 500
  successful job receipts. Each output folder had the expected payload.
- The stored Windows RAR4 and compressed binary RAR4 fixtures from the
  vendored libarchive tests passed native xc-core browsing, Test and Extract.
  The files, empty directories and bytes matched 7-Zip 26.06. File timestamps
  agreed with 7-Zip's listed local times to the second. On this host the
  reference extractor wrote UTC timestamps an hour later for the August
  fixtures, and the Windows fixture exposed subsecond precision lost by
  libarchive's RAR4 reader.

The six menu cases and the native handoff use the packaged COM code directly.
The trusted MSIX installation, actual Explorer menus and desktop notification
activation still require a signed candidate and a suitable Windows desktop.

- A repeat 1 GiB stored ZIP comparison on the same NTFS host used two runs
  per tool and checked every payload against its recorded SHA-256. The
  portable `0.0.1.8` candidate took 1.8–3.4 s from launch to its job receipt
  with about 60 MiB sampled peak working set. The earlier `0.0.1.3` candidate
  ranged from 2.0–11.1 s, and 7-Zip 26.06 ranged from 7.7–9.9 s in that
  repeat. An earlier pass on the same host measured 7-Zip at 1.2 s.
  These runs were sensitive to host load. Cold launch and input latency
  still need controlled measurements.

### RAR4 precision and candidate 0.0.1.9

- The pinned libarchive build now converts the RAR4 fractional field from
  100 ns units to nanoseconds. The stored and compressed RAR4 fixtures
  matched 7-Zip's listed local timestamps including the stored fractional
  digits. The native Shell command with the packaged DLL and portable
  executable extracted the Windows fixture and preserved
  `2011-08-18 12:11:24.0778579` and its empty folder.
  A fresh download of the pinned libarchive source verified its checksum
  and applied the patch. All 11 shared `xx-archive` library tests passed.
- The same native Shell checks created a ZIP and a 7z from a directory
  and two selected files. 7-Zip 26.06 tested and extracted both archives
  with matching payloads, the Unicode member name and the empty folder.
  The portable executable also repeated the two-archive numbered-folder
  test without changing the checked Explorer keys.
- The packaged Shell DLL and byte-identical portable executable repeated
  the 500-archive selection above 109,000 UTF-16 units. All jobs recorded
  success and produced one verified output directory per archive.
- The unsigned Windows x64 `0.0.1.9` MSIX has SHA-256
  `898f98b12bb2185b242659dd346382eb9cedbbf9a3c736b0d93d9996413c881e`.
  The portable ZIP has SHA-256
  `e337f68b934fffaa11967b723d46809595653260f4386ba83cb24279c6d889a0`.
  Scoped formatting, strict Clippy, 129 app tests, 28 engine tests,
  and both package checks passed.
- Release packaging verifies the signatures and timestamps of the two
  binaries and MSIX with SignTool. The missing-certificate check stopped
  before staging output. SignTool rejected the unsigned development
  package. A trusted signing certificate was unavailable on this host.

### XWIN-09 Explorer command preferences

- The unsigned Windows x64 `0.0.2.0` MSIX has SHA-256
  `21fe5488e9eb36d183cb9d841335b3ceda6ef072beb43c493b5c402c3a29c67b`.
  The portable ZIP has SHA-256
  `3f27afae5caa7f8167603f0c080ef30aefa09401ae3e8dadb0e5cc93aa9ed5f2`.
  Scoped formatting, strict Clippy, 131 app tests, 28 engine tests and
  both package checks passed.
- On Windows 11 x64 build 26300 with NTFS, the native package probe verified
  the 25 supported extensions, six default selections and eight command
  switches under an isolated current-user registry key. It checked for a hidden root
  when every command is off or none applies to a mixed selection. A malformed
  preference returned the default menu.
- The Windows registry test saved and reloaded two disabled commands. The
  Settings test changed a command, discarded the change with Escape and
  opened the Windows Default apps URI through the test platform. The classic
  registration test removed and restored individual commands while preserving
  an existing archive association.
- On a secondary Windows desktop, the exact portable executable tested a ZIP
  and extracted a ZIP and TAR.GZ to numbered sibling folders while preserving
  the original folder and the checked Explorer registration keys. The packaged
  COM server launched quick ZIP and 7z creation with Unicode names and empty
  folders. 7-Zip 26.06 tested and extracted both outputs. The server also
  launched RAR4 extraction and preserved the recorded fractional timestamp.
  One selection of 500 ZIPs above 110,000 UTF-16 units reached the portable
  app through the same server, and all 500 extractions produced matching bytes.
- Signing, setup-time integration choice, live installed Explorer menus,
  repair, interrupted upgrade, uninstall and a second-account check remain
  open. The host had no code-signing certificate or Windows Sandbox. The
  KWin artboard comparison also remains open.
- At workspace scope, formatting reported differences in `tools/xdis`.
  Clippy and tests stopped in `xct` because its C build expects `regex.h`
  and POSIX locale APIs under MSVC.

### XWIN-01 quick creation names and XWIN-08 batch warnings

- The unsigned Windows 11 x64 `0.0.2.2` MSIX has SHA-256
  `d522016ac71e5801fe6ac7539d80ea8b2f0c9d5c8bfb815bd93aa5577a726578`.
  The portable ZIP has SHA-256
  `52baf2e5cf7f03c11d092f284420396dbc85c26d086af5ee3cc99b8cec4b1885`.
  Scoped formatting, strict Clippy, 131 app tests, 28 engine tests and both
  package checks passed on Windows build 26300 with NTFS.
- The native package probe checked ten Explorer selections. It verified names
  derived from a Unicode file, a folder containing a dot, and a shared parent.
  It also checked the generic titles for different parent folders and for a
  selection containing the proposed output. The packaged COM server uses cached
  Shell metadata for the preview. xxtract checks the destination before writing.
- On a secondary Windows desktop, the `0.0.2.2` COM server launched quick
  creation of `写真.zip`, `Draft.v1.7z`, `Share.zip` and `Share.7z`.
  7-Zip 26.06 tested and extracted the results. The checks compared member
  bytes, empty directories where present, and file modification times for the
  single-file ZIP and dotted-folder 7z. It also performed a native RAR4 extraction
  with the expected timestamp fraction. The portable executable repeated the
  numbered extraction without changing the tested Explorer registration keys.
  The same COM server handed off 500 archives in one selection above 110,000
  UTF-16 units, and every output matched its fixture.
- The Windows UI regression published one archive's files, simulated an engine
  warning about Mark of the Web, and requested a stop before the UI received the
  completed result. The copied batch details kept the completion and warning
  together, reported the second archive as unstarted, and the test found no
  files from the second archive. A real exFAT destination remains unverified.
- KWin and a trusted package installation remain open. At workspace scope,
  formatting reported `tools/xdis` differences, and the Clippy and test runs
  stopped in `xct` at its POSIX C dependencies under MSVC.

### XWIN-02 mixed-batch destinations and XWIN-03 concurrent collisions

- The unsigned Windows x64 `0.0.2.4` MSIX has SHA-256
  `154037eec965fc59c1b4e11fdb3917b49431e7ff7456a6e3d91ef7c264099ed8`.
  The portable ZIP has SHA-256
  `8474a167854cc17cee835c53a3068f7a030ef756162ffe7fe55c9e67365f31eb`.
  Scoped formatting, strict Clippy, 132 app tests, 28 engine tests and both
  package checks passed on Windows 11 build 26300 with NTFS.
- Windows UI Automation read the full preview path for `report (2)/report`
  in the packaged app. Cancel left the folder uncreated. On a second run,
  one **Extract To** form handled two bare gzip streams and a TAR. It produced
  `report (2)`, `report (3)` and `last` with matching bytes while preserving the
  original `report` folder. The regression tests also passed with the
  per-input folder choice off, including the stream replacement prompt.
- Two simultaneous invocations through the packaged COM server used the same
  profile and stopped at separate **Extract Here** conflicts. Skip preserved
  the first destination file, Keep both preserved both versions of the next
  file, and Replace for all replaced both files in the other job. Both jobs'
  receipts and output bytes matched their selections. A separate 500-archive
  selection above 110,000 UTF-16 units still extracted correctly.
- The native runs used the unpacked package on secondary Windows desktops.
  Trusted installation, Narrator and the KWin comparison remain open.
  Workspace formatting reported `tools/xdis` differences. Workspace Clippy and
  tests encountered POSIX dependencies in `xct`, and Clippy also reported
  Unix-only APIs in `x-hosts` under Windows.

### XWIN-04 and XWIN-06 testing encrypted archives

- The unsigned Windows x64 `0.0.2.5` MSIX has SHA-256
  `82a29a490ec0a991f6bacdab772b8500b447bca39a8271848f34291898b9a4c4`.
  The portable ZIP has SHA-256
  `7797432244855f8073c1fef328d1cad14e525e7862eb661f7fd9fd7409e537ce`.
  Scoped formatting, strict Clippy, 132 app tests, 29 engine tests and both
  package checks passed on Windows 11 build 26300 with NTFS. xc-core also
  compiled without the optional libarchive feature.
- On a secondary Windows desktop, **Test archives** accepted a good ZIP,
  named `damaged-member.txt` in a damaged 7z, then prompted for the password
  for a WinZip AES archive. Windows UI Automation observed the rejected
  password and the successful retry in the exact unpacked candidate.
  The results offered **Copy details**. Archive hashes stayed the same and
  no files were extracted. The Windows job contained only the Shell probe
  and xxtract. A run that skipped the prompt recorded `password_required`
  for the protected ZIP.
- The engine regression also checked a wrong password, retry and Skip on
  ZipCrypto and on 7z fixtures with encrypted data or headers. The checked
  Test receipts stored the archive path and operation and lacked the fixture's
  rejected password. The same package passed the native 500-archive extraction
  handoff and portable numbered-folder extraction. A trusted installation and
  the KWin comparison remain open. Workspace formatting still reported `xdis`
  differences, and the workspace builds still hit `xct` and `x-hosts` on Windows.

### XWIN-11, XWIN-13 and XWIN-14 Windows P1 candidate

- Windows 11 x64 build 26300 on NTFS produced the unsigned `0.0.2.7` MSIX
  with SHA-256 `fab5d8a476951e5db7321f2e803fefdb48e93256f50c3c82651531cd6f7226f0`
  and the portable ZIP with SHA-256
  `06e587c5ec8a8cad1f7d01ff78c4563a50b4765917e5a370fc7921c8131b7674`.
  Scoped formatting, strict Clippy, 132 application tests, 29 engine tests
  and both package checks passed. The shared Windows library passed strict
  Clippy and the native Shell drop tests. The xxplorer UI compiled against it.
- The packaged Shell command received three volumes of a split 7z made by
  7-Zip 26.06 and a separate ZIP, with the last volume first. It produced
  two jobs and two output folders. Both extractions preserved the Unicode
  filename and matched its bytes. Testing the incomplete selection produced
  one failed job naming `split.7z.002`. The portable Test and Extract jobs and
  the native Test batch with a damaged 7z and a password retry also passed.
  The same packaged Shell DLL handed off 500 archives in one selection above
  110,000 UTF-16 units, and all 500 extractions matched the original bytes.
- The synthetic Credential Manager round trip, the browser edit and preset
  tests, and both batch notification tests passed. The host denied creation
  of the private clipboard window station before the test accessed the
  clipboard. The [0.0.3.10 candidate](#xwin-11-through-xwin-15-windows-00310)
  later passed interactive Explorer paste. The Explorer drop, installed
  taskbar and notification activation, and KWin comparison remain open. Workspace
  formatting reported `tools/xdis` differences. Workspace Clippy and tests
  stopped at Windows build errors in `xct` and `x-hosts`.

### XWIN-07 destination failures and long paths

- The unsigned Windows x64 `0.0.2.8` MSIX has SHA-256
  `38e7659690809330818d548af21cb62403157822e0f6b31cf84e434de89feac2`.
  The portable ZIP has SHA-256
  `809e2c6b5637faf4376b83210df5f8701c1b72517527586063fb8d170c24c4ce`.
  The release verifier passed scoped formatting, strict Clippy, 135 app tests,
  29 engine tests and both package checks on Windows 11 x64 build 26300.
- The packaged Shell command tried to reserve an output folder under an NTFS
  directory whose test ACL denied child creation. Windows UI Automation read
  the denied path and write-access guidance. The archive and sentinel hashes
  matched, the output folder stayed absent, and preparation started no engine
  job. Restoring the fixture ACL let the same command extract the expected bytes.
- A ZIP and a bare gzip stream each tried an unavailable `localhost` SMB
  share. Windows returned `ERROR_BAD_NET_NAME`. UI Automation read the failing
  destination and reconnect guidance from each form. Both runs stopped before
  job creation, and source checksums matched. Tests also exercise the
  disconnected-share and full-disk error codes.
- The packaged dialog previewed an NTFS output path without creating it and
  then extracted matching bytes to the 386-unit path. The portable numbered
  folder and Test checks passed again, along with the 500-archive Shell
  handoff and concurrent conflicts using Skip, Keep both and Replace for all.
- A dropped live SMB connection, a full destination volume, OneDrive,
  removable exFAT, trusted installation and the KWin comparison remain open.
  Workspace formatting still reported `tools/xdis` differences. Workspace
  Clippy stopped in `xct` and `x-hosts`. Workspace tests also hit Windows build
  errors in `xs-scan` and `xdis-ledger`.

### XWIN-08 taskbar progress and Windows performance

- Taskbar progress is sent to the window that owns the job. An unanswered
  question uses the Windows paused state. **Needs attention** in the browser
  reopens a waiting job. The progress heading exposes the active phase as an
  accessible status, including **Cancelling…** and **Cancelled**.
- The unsigned x64 `0.0.3.0` MSIX has SHA-256
  `467ad1a1b9eee0cb0e3bc94581b32c9bc3860e51b71b885dc8093677783971dc`.
  The portable ZIP has SHA-256
  `f340f2ee527306470603f3f593d7cafd9f639136f1a3f946a7400fc4661ab0af`.
  Scoped formatting, strict Clippy, 135 app tests, 29 engine tests and both
  package checks passed. Strict Windows adapter Clippy and the xxplorer UI
  check also passed. The browser regression covered a conflict arriving
  after the progress dialog was sent to the background, reopening it from
  the browser control, and leaving the paused state on cancellation.
- On the packaged browser, Windows UI Automation dismissed a conflict,
  reopened it through **Needs attention**, and chose Keep both. The two
  payloads matched. Two concurrent Shell invocations still handled Skip,
  Keep both and Replace for all. The encrypted Test batch retried the
  password and preserved the selected archives.
- Three `0.0.3.0` cancellations during 1 GiB extraction exposed an accessible
  stopping or cancelled status 15.8, 21.3 and 29.9 ms after the test posted
  the click to the app window on a private Windows desktop. Each receipt
  recorded cancellation and the payload file stayed unpublished. An earlier
  UI Automation Invoke probe needed retries and took about 2 s. Narrator
  activation still needs a direct check.
- On Windows 11 x64 build 26300 with NTFS, three fresh portable `0.0.3.0`
  processes opened the same 100,000-entry ZIP. UI Automation found the first
  member in 452.4, 358.6 and 397.0 ms from private desktop setup and process
  launch. All three reported 100,000 entries. This measures launch through
  the first accessible row. Window first paint and frame timing during
  scrolling still need separate measurements.
- In two alternating runs per tool on the same stored 1 GiB ZIP, the
  `0.0.2.9` package took 1.35–3.55 s from launch to its job receipt, with
  1.11–2.41 s of engine time and 64.1–64.4 MiB peak working set.
  7-Zip 26.06 took 0.99–2.33 s from launch
  to exit and used 8.2 MiB peak working set. All payload SHA-256 values
  matched. The `0.0.3.0` repeat took 1.36 and 2.28 s and used 64.5 MiB in
  both runs. 7-Zip took 0.97 and 12.80 s with an 8.2 MiB peak in those runs.
  All four payloads matched again. Cold Explorer menu latency and a controlled
  performance comparison remain open.
- Installed taskbar display, Narrator, high contrast, monitor and DPI
  changes, and the KWin artboard comparison remain open. Workspace formatting
  reported `tools/xdis` differences. Workspace Clippy stopped in `xct` and
  `x-hosts`. Workspace tests also hit Windows errors in `xs-scan` and `xdis-ledger`.

### XWIN-09 release package and update policy

- Windows SDK 10.0.26100.0 packed and unpacked the `0.0.3.2` x64 MSIX on
  Windows 11 build 26300. The exact manifest requests deferred updates on
  Windows 11 24H2 and later, with the versioned namespace marked ignorable
  for earlier Windows releases. The manifest check rejected the preceding
  package without the update policy. [Windows update policy](https://learn.microsoft.com/en-us/uwp/schemas/appxpackage/uapmanifestschema/element-uap17-updatewhileinuse)
- The unsigned MSIX has SHA-256
  `5d8d10c28d3759d223677a495e0c12333b99c1e4a7872e109924fda57f329eef`.
  The portable ZIP has SHA-256
  `2ce582d81b552e08b954918dbacd30959c5fa4bd5c7fe51b1a69016661eecf2e`,
  and the release-notes sidecar has SHA-256
  `88c045fcbcad993f0905a78bd8775eba824e7ae2d752a11274804ebfb52c07a5`.
  The checksums matched, both archives carried the same notes as the
  sidecar, and the executable matched the verified `0.0.3.0` build byte
  for byte.
- Both packaging entry points refused partial signing inputs before writing
  output. The signature verifier rejected the exact unsigned MSIX when
  signature checking was required. A trusted signing certificate, positive
  signature and timestamp verification, setup-time Explorer choice and
  install, repair, upgrade and removal tests on a clean Windows VM remain open.
- The candidate passed the package checks for 25 archive extensions, ten
  Explorer selections and eight command switches. In an isolated registry key,
  classic registration, selective commands and removal preserved the seeded
  default handler. The portable application passed Test and numbered-folder
  extraction again. Concurrent Shell jobs exercised Skip, Keep both and
  Replace for all and produced the expected bytes. Workspace formatting
  reported `tools/xdis` differences.
  Workspace Clippy and tests stopped in `xct` and `x-hosts`.

### XWIN-09 installed Windows smoke

Run the package signature and timestamp check before copying the two signed
x64 MSIX files and their neighboring `.sha256` files to a clean Windows 11
VM. Keep their original filenames. Use the same publisher for both packages
and a higher version for the candidate. Run from a fresh standard user
account in its Windows desktop.

```powershell
powershell.exe -NoProfile -MTA -File .\scripts\test-installed-windows.ps1 `
  -Previous C:\packages\xxtract-1.0.0.0-x64.msix `
  -Candidate C:\packages\xxtract-1.0.1.0-x64.msix `
  -RunOnCleanVm -Evidence C:\packages\xxtract-install.json
```

Omit both `-RunOnCleanVm` and `-Evidence` for read-only preflight. It checks
the hashes, upgrade order, manifest, files and signature footprint. The
deployment run uses Windows trust validation. It launches the prior version
from its Start app identity, saves a disabled Explorer command, stages the
upgrade while an extraction waits on a file conflict, and checks the old
process and both output files. It then opens the upgraded version, checks
the saved setting, removes the app and verifies the Start entry, ZIP
default and fixture files. It writes JSON only after those checks pass
and retains the scratch fixture in the account's temporary directory.

Add `-CheckExplorerSetup` when the previous signed package includes first-run
setup. The script chooses **Hide Explorer commands**, checks that
**Open archive** and **Extract here** are off in Settings, and enables
**Extract here**. It verifies that both settings survive the upgrade.

On Windows 11 x64 build 26300, Windows PowerShell 5.1 compiled the activation
helper and reported the expected unpackaged identity result. The preflight
rejected the unsigned `0.0.3.0` and `0.0.3.2` packages, reversed versions and
a package with a changed checksum. The portable `0.0.3.2` build reached the
fixture's conflict, kept both byte-exact files, preserved the input ZIP and
closed. Trusted deployment still needs a signed pair and a fresh VM account.
Repair, an interrupted upgrade, the registered Explorer menu and isolation
from a second account need separate checks.

### XWIN-11 and XWIN-13 Windows 0.0.3.3

- The unsigned x64 MSIX SHA-256 is
  `0f78e07485898a55eb1ca41eaaf930ac843f32646591d01a67a8aa349a4694d4`.
  The portable ZIP SHA-256 is
  `f8da28f1951aa018e48ebe97927bc0020148fd158fbf06d327e1e440d2667775`.
  On Windows 11 x64 build 26300 on NTFS, app formatting, strict Clippy, the
  scoped app and engine suites, and the MSIX and portable checks passed.
  The opt-in RAR4 interop check and the Credential Manager round trip
  passed separately.
- The packaged Shell command grouped a split 7z made with 7-Zip 26.06 from
  its last part. One separate ZIP yielded a second job. Both Unicode output
  files matched the input. The incomplete selection produced one result
  naming `split.7z.002`.
- On a private Windows desktop, the packaged browser staged the selected
  member and entered a native drag with no drop target. The previous build
  held the staged file while the browser stayed open. The `0.0.3.3` build
  removed it after the drag ended and kept the browser open. The source ZIP
  hash matched. The app regression checks both cancellation cleanup and
  the normal handoff of a selected file and folder.
- A completed Explorer drop, installed taskbar progress and toast activation,
  and the KWin artboard comparison still need direct checks. Ctrl+C and Ctrl+V
  passed with the [0.0.3.10 candidate](#xwin-11-through-xwin-15-windows-00310).
  Workspace formatting reported changes in
  `tools/xdis`. Workspace Clippy stopped at `xct`'s missing POSIX header.
  Workspace tests also reported Unix API errors in `xs-scan` on Windows.

### XWIN-01 and XWIN-07 Cloud Files

- On Windows 11 x64 build 26300 on NTFS, the native test loaded the Shell
  handler from the unpacked MSIX and listed all eight commands for a
  dehydrated ZIP placeholder. It observed zero fetch callbacks from menu
  discovery. Reading the same file directly received the expected ZIP
  bytes and triggered a fetch. A direct read with the provider disconnected
  returned `ERROR_CLOUD_FILE_PROVIDER_NOT_RUNNING`.
- Run [test-windows-package.ps1](../scripts/test-windows-package.ps1) with
  `-CloudPlaceholder` and the Shell test executable from the same checkout
  to repeat the check. Keep the package and its checksum in a writable NTFS
  directory. The probe creates a new test sync root there and checks that
  it is removed after the run. [Windows Cloud Files API](https://learn.microsoft.com/en-us/windows/win32/api/_cloudapi/)
- The unsigned `0.0.3.5` x64 MSIX SHA-256 is
  `892c0d079227ab752c20c2c0a47d0a31e1ee37210890381ad61b12c2913b1227`.
  The portable ZIP SHA-256 is
  `566ef5610158c5f0c0f63231f6eea74963dcdde3e34f1e6db431aac573b79ce6`.
  Scoped formatting, strict Clippy, 136 app tests, 28 engine tests and
  both package checks passed. The app tests verify recovery advice for
  a stopped provider and an unavailable cloud network.
- In the portable `0.0.3.5` browser and **Extract to folder** window,
  Windows UI Automation read the exact unavailable source path and the
  instruction to make it available offline in Explorer. The extraction
  left the proposed output folder absent. The browser now exposes the
  failed-open text as an alert.
- A OneDrive-specific run, the trusted installed Explorer menu and the KWin
  comparison remain open. Workspace formatting reported `tools/xdis`
  differences. Workspace Clippy and tests hit Windows build failures
  including `xct`, `x-process`, `xs-scan`, `xdis-ledger` and `xb-proto`.

### XWIN-03 and XWIN-08 keyboard extraction

- On a private desktop on Windows 11 x64 build 26300, the unpacked Explorer
  command started one batch window for a WinZip AES archive and a second ZIP.
  The test posted keyboard input to that window and used Windows UI Automation
  to inspect focus and results. On `0.0.3.5`, UI Automation could read the
  **Copy details** control but could not identify the individual results.
  Tab failed to reach **Close** after the overwrite question was answered.
- In `0.0.3.7`, Enter submitted a rejected password and then the correct one.
  Tab reached **Keep both**, and Enter left the original and incoming files
  intact. The batch summary exposed both archive names, the outcomes and
  the two output paths. Tab and Enter closed the window. Both source ZIP
  checksums matched their starting values.
- A three-archive run reached **Stop extracting** at the overwrite conflict
  and opened **Batch results** from the resulting job window with the
  keyboard. UI Automation read **Completed**, **Cancelled**, and
  **Unstarted** for the three archives. The existing file and source ZIPs
  retained their bytes and the third archive created no output.
- A keyboard run chose **Skip** after a rejected password. The app showed
  **Skipped**, removed the empty destination and continued to the next
  extraction. The Test batch exposed separate results for a valid ZIP,
  a damaged 7z with its failing member named, and a deliberately skipped
  AES ZIP. Job receipts retain the original engine authentication error.
- The unsigned `0.0.3.7` x64 MSIX SHA-256 is
  `956620361b4728fbbaab90c2358159a5bbcf76511e7c56816140b5dcb903fa1b`.
  The portable ZIP SHA-256 is
  `bef5f935e1320fea0e7b9c014fea655a9953e0cdf0aa6063d15358c28e94ca5f`.
  Scoped formatting, strict Clippy, 136 app tests, 28 engine tests and
  both package checks passed. The optional Cloud Files menu check passed
  against the same MSIX. The regression suite verifies keyboard focus in
  Batch results and the detailed result shown after a late stop.
- Installed Explorer activation with Shift+F10, Narrator, high contrast,
  monitor and DPI changes, and the KWin artboard comparison still need
  direct checks. Workspace formatting still reported `tools/xdis`
  differences. Workspace Clippy stopped at `xct`'s POSIX build error,
  and workspace tests also hit Windows errors in other crates.

### XWIN-09 Explorer menu setup

- Windows App Installer handles MSIX deployment. xxtract offers the
  Explorer menu choice on the installed app's first launch from Start
  when the account has no saved choice. **Show Explorer commands** and
  **Hide Explorer commands** save the same per-user command mask as
  Settings. **Not now** leaves the default menu available.
  [MSIX installation](https://learn.microsoft.com/en-us/windows/msix/desktop/managing-your-msix-deployment-enterprise)
- The Windows app regression checks that the setup view offers both
  choices and accepts Escape after Tab navigation. The registry tests
  distinguish an unset mask, the saved default mask, and a hidden menu.
  The package verifier checks that an all-disabled mask hides the Shell
  submenu.
- The portable `0.0.3.8` app opened its browser and Settings without the
  setup view or the packaged command switches. The clean-VM script's
  window-targeted click opened the legacy Tools menu in that build.
- On Windows 11 x64 build 26300 on NTFS, the `0.0.3.9` portable app
  expanded and collapsed Tools through Windows UI Automation and opened
  Settings. It showed neither the setup prompt nor the packaged command
  switches. The standalone batch still accepted keyboard Skip in the
  password dialog and extracted the next archive.
- The unsigned `0.0.3.9` MSIX SHA-256 is
  `90acb45e77f34a9996c5ff0a06bcb2dd4caf1eddb6a8521199cbaf3f0267786b`.
  The portable ZIP SHA-256 is
  `633ded764602e311aa5863b21789f880948ea130f4277bddba52d3751b313220`.
  Scoped formatting, strict Clippy, 137 app tests, 28 engine tests,
  and both package checks passed.
- The signed clean-VM script has a first-run setup check. With a signed
  package pair that supports setup, it verifies the hide choice, changes
  one command in Settings, and checks both preferences after the upgrade.
  A trusted installation and the KWin comparison remain open.
- Workspace-wide checks reported formatting in `tools/xdis`, a missing
  POSIX header in `xct`, an optional-drive type mismatch in `xx-winapi`,
  and Unix-only APIs in other workspace tests.

### XWIN-11 through XWIN-15 Windows 0.0.3.10

- On Windows 11 x64 build 26300 on NTFS, scoped formatting, strict Clippy,
  137 app tests, 28 engine tests and both package checks passed. The app
  tests exercised in-place ZIP edits, nested ZIP browsing, copy staging,
  batch notification routing and advanced preset persistence.
- The unsigned MSIX SHA-256 is
  `0e02efcd1bf0c314c6cfe43d27100d70c06762449ce71808142ff8e133566395`.
  The portable ZIP SHA-256 is
  `8286abca1995220dd3d262412afaffe43040c2f3a744beed52b6677382484946`.
- The packaged Shell handler grouped a split 7z made with 7-Zip 26.06 and
  named the missing `split.7z.002` in a second selection. A mix of six
  classic ZIP, numbered ZIP and multipart RAR parts produced three output
  trees whose member bytes matched the references. This candidate predates
  [split creation](#xwin-11-split-creation).
- The portable browser's **Copy files** action reported the configured
  1 MiB temporary size limit, left no staged payload and preserved the
  archive hash. The native drag cancellation test removed its staging
  while the browser stayed open. The native copy now uses the browser's
  own window as the clipboard owner.
- In the interactive Windows session, Ctrl+C in the portable browser and
  Ctrl+V in File Explorer copied exactly the selected folder. Its nested
  `日本語 & 100%.txt` matched the fixture bytes, and the unselected member
  was absent. Closing xxtract removed the staged payload. The pasted
  file and source archive still matched their original hashes. A completed
  cross-window drag remains open because the input tool confines each
  gesture to its source window.
- The opt-in Credential Manager test passed separately. It saved and read
  a synthetic credential, rejected reuse after the archive changed and
  removed it with Forget. Installed taskbar progress, notification click
  and the KWin artboard comparison remain open.

### XWIN-11 split creation

- `CreateMapped` can create new ZIP and 7z sets at a chosen part size.
  Each file is named from `.001` onward and recorded in the job receipt.
  Split creation requires a destination with recovery journals. The Add
  dialog offers FAT32 and Blu-ray sizes and a custom size in whole MiB.
- The Windows engine test created both formats, reopened each from its
  last part and had 7-Zip 26.06 extract the first part into a matching
  Unicode member. It also checked refusal when a same-set volume with a
  case variant occupied the destination.
- A Windows engine unit test introduced a competing first part after a
  later part was already published. Rollback preserved the competing file
  and removed the job's published parts. A browser test created a ZIP at
  1 MiB per part and ran Test on the completed set. The original file was
  retained.
- On Windows 11 x64 build 26300 on NTFS, the `0.0.3.11` packaged Add
  dialog created a split ZIP and a split 7z at 1 MiB per part. Each
  creation and follow-up Test receipt succeeded. 7-Zip 26.06 extracted
  both sets with the Unicode filenames and matching bytes. The native
  Shell tests repeated the split input checks, including the missing
  `.002` report and grouping classic ZIP, numbered ZIP and multipart RAR.
- The unsigned MSIX SHA-256 is
  `964569807f18f053338a0059f8770a98d85ac455aea242568e2bc4b54f1657a6`.
  The portable ZIP SHA-256 is
  `086e624be0c6df0f93d7c3f29fe19997360d0075795895e77a9930235cd22da4`.
  Scoped formatting, strict Clippy, 138 app tests, 29 engine tests and
  both package checks passed. Strict engine Clippy and the split rollback
  test passed separately. Workspace formatting reported `tools/xdis`
  differences. Workspace Clippy and tests stopped at `xct`'s missing
  POSIX `regex.h` header. The signed installation and KWin artboard
  comparison remain open.

### XWIN-07 interrupted replacement

- On Windows 11 x64 build 26300 on NTFS, the unpacked `0.0.3.11` Shell
  command started Extract here with two existing destination files. The
  private test process chose Replace for the first file and reached the
  second conflict. At that point the first replacement was visible and
  the recovery journal was still active.
- Terminating the test's Windows job object left the replacement and journal
  on disk. Invoking Extract here again in the same profile recovered both
  originals before the first conflict was shown. Replacing the first file
  again and stopping at the second conflict produced a Cancelled receipt
  and retired the journal. The archive, both originals and an outside
  sentinel all matched their initial hashes. The same test passed with
  the `0.0.3.13`, `0.0.3.15` and `0.0.3.17` candidates.

### XWIN-08 accessible conflict details

- On Windows 11 x64 build 26300, Windows UI Automation read the exact
  filename on successive conflicts, the existing and incoming file sizes
  and modification summaries, and the Keep both output name. The test
  checked the contents through the unpacked `0.0.3.13` Shell command.
- A separate keyboard replay rejected an incorrect password, explicitly
  skipped the locked archive, kept both copies after an output conflict,
  and read the outcomes and output folder in the batch summary. Narrator,
  DPI, high contrast and monitor movement still need direct checks.
- The unsigned MSIX SHA-256 is
  `d5916ca955729a28e79f234f6ebbe586fd0578cb7aa2bd0ad52f807d13d0cf42`.
  The portable ZIP SHA-256 is
  `0534e1d82cd8423eef5cc8b3c92a0f6f3704af24801446a543c8f07006c3ed11`.
  Scoped formatting, strict Clippy, 138 app tests, 29 engine tests and both
  package checks passed. Workspace formatting reported `tools/xdis`
  differences. Workspace Clippy and tests reported `xct`'s missing POSIX
  header and Windows build errors in other projects. A signed installation
  and the KWin artboard comparison remain open.

### XWIN-05 Windows archive trees

- On Windows 11 x64 build 26300, 7-Zip 26.06 tested and extracted the
  quick ZIP and 7z outputs from the `0.0.3.13` packaged Shell command.
  Both outputs preserved 515 files, their relative paths, an empty
  directory and every file's UTC modification time. The tree included
  Japanese filenames, spaces, `&` and `%`.
- The same packaged Shell command tested and extracted 7-Zip's stored
  ZIP, deflate ZIP and solid LZMA2 7z into matching trees. Each file's
  SHA-256 and timestamp matched the input fixture before and after the
  round trips. Both directions passed again with `0.0.3.15` and `0.0.3.17`.
  Repeating on a clean Windows machine without 7-Zip remains open.

### P1 Windows browser and preset coverage

- On Windows 11 x64 build 26300 on NTFS, the browser replay cancelled a
  file drop without modifying the original ZIP or 7z. It then used the
  same selection to add and replace members, renamed another member, and
  deleted the added member. The reopened browser showed the final names
  and returned the replacement bytes for both formats.
- The Windows engine replay preserved a locked original, then cancelled
  at the start of verification after writing the rewrite. Cancellation
  preserved the original bytes and Mark of the Web, and removed the
  temporary output. A retry succeeded, and the engine refused a stale
  edit against the new revision. 7-Zip 26.06 tested both edited formats
  successfully. The Windows split output tests also passed with 7-Zip
  26.06 enabled. The engine's failed-verification publication test passed.
- The browser saved separate XZ presets for a 1 MiB dictionary and a
  two-thread limit at Maximum compression. The alternate control stayed
  unavailable when one was selected. A fresh Add dialog restored both
  presets from disk and created and verified a TAR.XZ with the dictionary
  preset. The browser also passed the ZIP method preset check.
- The opt-in synthetic Credential Manager round trip, paused taskbar state
  and batch notification routing tests passed. A completed drag from
  xxtract into File Explorer, installed taskbar progress and notification
  activation, and the KWin artboard comparison remain open.
- The app suites passed 140 tests, with Credential Manager checked
  separately. Workspace formatting reported `tools/xdis` differences.
  Workspace Clippy and tests stopped at `xct`'s missing `regex.h` and
  Unix-only APIs in other projects.

### XWIN-18 Explorer SHA-256

- On Windows 11 x64 build 26300 on NTFS, the `0.0.3.15` unpacked MSIX
  kept the command off by default and honored the per-user opt-in. The
  command appeared for files and stayed hidden for folders and mixed
  file and folder selections. Menu discovery left a synthetic Cloud
  Files placeholder dehydrated. A control read hydrated it.
- The package's Explorer DLL opened a checksum window with three files
  and a UTF-16LE `.sha256` reference. UI Automation read the calculated
  digests and the Match, Mismatch and Missing from checksum file results.
  The digests agreed with Windows `Get-FileHash`. The unmatched reference
  entry stayed out of the results, and the input files and reference kept
  their SHA-256 hashes. The app test verified the exact copied text and
  that a malformed reference clears earlier comparisons.
- The unsigned MSIX SHA-256 is
  `aa2ca063d7b886f372ea100ebeab43f8b7207dc16c3a1d4f879fba6f8b64bdce`.
  The portable ZIP SHA-256 is
  `f357442732403ac9215706a18da8154a5bd7195289692174fb2bb8239c516228`.
  Both package checks passed, alongside 142 app tests, 29 Windows engine
  tests, scoped formatting and strict Clippy for the app crates. The full
  verifier's Clippy step reported a lint in the shared `xx-winapi` WinFsp
  code, so packaging and its smoke checks ran separately. Workspace
  formatting reported `tools/xdis` differences. Workspace Clippy and
  tests reported `xct`'s missing `regex.h` and Unix-only APIs elsewhere.
- The trusted installation and KWin artboard checks remain open.

### XWIN-07 full disk and private staging

- On Windows 11 x64 build 26300, the unpacked `0.0.3.17` MSIX opened a bare
  gzip stream from its Explorer command on an isolated 8 MiB WSL filesystem.
  A separate write occupied 7 MiB while the overwrite prompt was open. The
  extraction failed with Win32 error 112. The input, existing output and
  outside sentinel kept their original hashes, and no temporary output
  remained. Windows UI Automation read the output path and the recovery
  action. Removing the fixture's filler and retrying produced the expected
  SHA-256.
- The Windows engine test injects a disk-full or write error after writing
  partial bytes to a staged member on NTFS. Rollback restored the earlier
  replacement, removed a new output and kept the second original. Retrying
  published the replacement without leaving a journal. The Windows verifier
  now runs this test and the unsupported-destination classification test.
- Private staging checks whether the destination advertises persistent Windows
  file permissions before creating a directory. On a WSL share without them,
  the packaged archive job reported the affected member and suggested another
  destination. UI Automation could read this explanation. The share retained
  exactly the original files and directory. The engine still verifies actual
  permissions after creating a private directory on a supported destination.
  [Windows volume flags](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-getvolumeinformationbyhandlew)
- Both unsigned x64 `0.0.3.17` package checks passed. The MSIX SHA-256 is
  `70d585381eeb2a689168313c53487649da43e983d8262bf9325efc4642415adb`.
  The portable ZIP SHA-256 is
  `e52174dcdf61f9753caa9192070402cbfff3b2abcf958a72e89c3deacfddd95a`.
  Scoped formatting, app and engine tests, and Clippy for the app and
  engine crates passed. Workspace checks still reported formatting in
  `tools/xdis` and Windows build failures, including `xct`'s missing
  `regex.h` header.
- An archive extraction on a physically full NTFS volume, the signed
  installation and the KWin comparison remain open.

### Windows 0.0.3.18 candidate

- The locked verifier ran from a clean checkout on Windows 11 x64 build
  26300. Scoped formatting, strict Clippy, 142 app tests, 34 engine
  tests, isolated classic registration and both package checks passed.
  [Source commit a44f3c94](https://github.com/s4njee/xcaliburv2/commit/a44f3c94fc9f93459d6971cefcbc30b62e637a5d)
- The unsigned MSIX SHA-256 is
  `5c65cf3fff956c5457073faca96868d183928b8073490cf80cebcec2a3bc418d`.
  The portable ZIP SHA-256 is
  `6d37614ca7f15a74cd0ea03f2c667684a3a1fa4efaaedf54470fc8c1dfd4fb29`.
- XWIN-02 and XWIN-03 passed on NTFS with the unpacked Shell handler.
  The destination form previewed a numbered folder without creating it
  on cancel. A second run extracted the mixed archive and stream batch
  from one form. Two concurrent invocations sharing one profile kept
  their conflict responses separate. The keyboard replay unlocked a
  ZIP after a rejected password, kept both copies and closed the batch
  results. UI Automation read the result for each archive.
- XWIN-04 quick ZIP and 7z used the suggested names, and 7-Zip checked
  their contents and timestamps. The mixed Test batch reported a
  successful ZIP, identified the damaged 7z member and let the user
  either skip the AES ZIP or retry its password. Source hashes matched
  after both Test runs.
- XWIN-05 passed the 515-file exchange again with 7-Zip 26.06. A separate
  stored ZIP64 from 7-Zip contained a 4,294,975,488-byte member and a
  trailing Unicode file whose local header started at byte 4,294,975,652.
  The unpacked Shell handler tested the archive and extracted both files
  and the empty directory. The Quick ZIP action wrote a ZIP64 archive
  from the same tree, which 7-Zip tested and extracted. Both extractions
  matched the source SHA-256 values and UTC modification times. The
  source tree and the original reference archive kept their hashes.
- XWIN-07 passed the interrupted NTFS replacement and Cancel replays.
  The original files, source ZIP and outside sentinel matched their
  starting SHA-256 values after recovery. UI Automation read the
  conflict filename, file summaries and proposed Keep both destination.
- XWIN-11 passed grouping and extraction for split 7z, classic and
  numbered split ZIP, and multipart RAR. The package named the missing
  `split.7z.002` in the incomplete set. The Add dialog wrote split 7z at
  1 MiB and 7-Zip extracted matching bytes. For XWIN-13, the packaged
  browser enforced the 1 MiB copy limit and removed staged data after
  a cancelled native drag.
- The XWIN-18 checksum command compared a UTF-16LE reference in the
  unpacked package. Windows `Get-FileHash` agreed with the calculated
  digests, and the results distinguished matches, a mismatch and a
  selected file missing from the reference.
- Workspace formatting reported `tools/xdis` differences. Workspace
  Clippy failed in `xct` on the missing POSIX `regex.h`. Workspace tests
  encountered Unix-only APIs used by `xattr`, `x-process` and `xs-scan`.
- A signed installation on clean Windows, including the replay without
  7-Zip, remains open. A completed drag into File Explorer, installed
  taskbar progress and notification activation, and the KWin comparison
  also remain open.

### XWIN-06 Windows 0.0.3.19 encryption and accessibility

- The Windows 11 x64 build 26300 verifier passed scoped formatting,
  strict Clippy, 142 app tests, 34 engine tests, isolated registration,
  and the exact MSIX and portable package checks.
  [Source commit 33e033a9](https://github.com/s4njee/xcaliburv2/commit/33e033a99a30e7fe3a4b576f1bb909b1d28f8552)
- The unsigned MSIX SHA-256 is
  `dd1c5a21ef488a8bac0319fb89c903562ea8653e1a1e93b6856eec49beac8b1a`.
  The portable ZIP SHA-256 is
  `44f382bf924266b9d2e5c8e1132955f6d923c32c7176c826034ad7538725fab1`.
- The unpacked Explorer handler opened ZipCrypto and AES ZIP, plus 7z
  with encrypted data or headers. Windows UI Automation read **Password
  needed** and **Wrong password** in the header-encrypted 7z browser tab.
  Retry exposed the expected member name. The rejected attempt kept the
  archive locked.
- On NTFS the packaged Test commands rejected an incorrect answer and
  passed on retry for all four formats. Cancelling Extract to folder
  after a rejected password left the source directory unchanged.
  Successful extraction produced the same paths and SHA-256 values as
  7-Zip 26.06. The input archives stayed unchanged, and the Test and
  Extract jobs ran with only the Shell probe and xxtract in their process
  groups. The fixture passwords were absent from the sampled histories,
  settings and logs.
- Test and Extract reported **Encrypted RAR is unsupported** through
  the engine's unsupported-method result and an accessible explanation.
  Neither operation prompted for a password or published files.
- The packaged Add dialog created AES-256 ZIP with a visible Unicode
  filename and 7z with encrypted filenames. 7-Zip could list the ZIP
  filename without the password and required a password to list the
  7z members. It extracted matching bytes from both archives. AES ZIP
  used an ASCII password and 7z used a non-ASCII password, passed via the
  reference tool's standard input. A non-ASCII AES ZIP test worked in
  xc but failed 7-Zip's Windows integrity check, consistent with the
  Windows sharing guidance.
- Workspace formatting reported changes under `tools/xdis`. Workspace
  Clippy and tests still reached Unix-only code outside xxtract.
  The signed install, Narrator walkthrough, and KWin artboard comparison
  remain open.

### XWIN-04 and XWIN-05 Windows format verification

- The unpacked `0.0.3.19` candidate created Stored ZIP through the Add
  dialog and Deflate ZIP and solid LZMA2 7z through the Quick commands.
  The ZIP method and the 7z block layout matched 7-Zip 26.06's listings.
  xxtract browsed the output archives. 7-Zip tested and extracted
  matching Unicode paths, file bytes, an empty directory, and UTC file
  modification times.
- The same package repeated the 515-file exchange with Stored ZIP,
  Deflate ZIP and solid 7z made by 7-Zip. Browse, Test and Extract also
  passed for a non-solid LZMA2 7z from 7-Zip, the legacy compressed
  binary RAR4 fixture, and the RAR5 fixture. RAR payloads matched 7-Zip.
  The RAR4 sample's local member time matched the reference listing.
- The unpacked Shell handler recognized PAX TAR inside gzip, xz and
  Zstandard streams. The browser showed the archive tree, Test passed
  and extraction preserved names, file hashes, the empty directory and
  UTC modification times. Bare gzip, bzip2, xz and Zstandard opened
  with **Decompress** and restored one file beside the original stream.
- The package opened and tested a ZIP renamed to `.payload`. Test
  identified a missing central-directory end record as truncation and
  identified WavPack as an unsupported ZIP method, naming the member.
  A split 7z with a missing volume named `split.7z.002`. These checks
  left the original archives intact.
- The `0.0.3.19` package offered **Test archive** on a bare gzip but
  reported that the stream contained no TAR. The xc engine now reads a
  recognized bare stream through the codec to completion and reports
  one tested file. It retains TAR structural validation for compressed
  archives with either a compound or a bare suffix.
- The Windows 11 x64 build 26300 and NTFS replay used `0.0.3.20`.
  Scoped formatting, strict app Clippy, focused engine Clippy, 142 app
  tests, 40 engine tests and both package checks passed.
  [Source commit 725af542](https://github.com/s4njee/xcaliburv2/commit/725af542b0e4212ebf4b03e6b53e69a8798f3210)
- The unpacked `0.0.3.20` Shell handler browsed and tested each bare
  gzip, bzip2, xz and Zstandard fixture. Test reported one checked
  file and wrote no output. Extract Here then produced the original
  bytes. Test detected a bad gzip checksum and a corrupt TAR header
  in a compressed TAR named `.gz`. It rejected bare data named
  `.tar.gz`. No failed test changed its input or wrote a file.
- The package repeated Stored ZIP, Deflate ZIP and solid 7z creation and
  the compressed TAR, non-solid 7z and RAR read cases. Renamed, truncated
  and unsupported ZIP checks passed again, and the incomplete split 7z
  named `split.7z.002`. The browser showed the large file and trailing
  Unicode member in both ZIP64 archives from `0.0.3.18`. Both archives
  passed Test and kept their original hashes.
- The unsigned MSIX SHA-256 is
  `12ee1644b33bf40002d6cda6804fdf6f503f3ce2e2735d3124d5cbc4471f8240`.
  The portable ZIP SHA-256 is
  `f828b7081bcc7b1f60ea779e3bd92da5422ab9defb231a0aed15673d03fc74fd`.
  The clean-machine replay without 7-Zip and the signed installation
  remain open.
- Workspace formatting reported differences in `tools/xdis`. Workspace
  Clippy and tests hit `xct`'s missing POSIX `regex.h` and existing
  Unix-only APIs. The engine's all-targets Clippy check also encountered
  Unix-only test targets. The affected engine library and its integrity
  test passed strict Clippy separately.

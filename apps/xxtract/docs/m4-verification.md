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

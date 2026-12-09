# M3 creation and integrity verification

Engine snapshot: `2f71a40`. Hosted CI remains deferred.

## Add to archive General (XC-1 and XC-2)

- Commands › Add (Alt+A), File › New archive (Ctrl+N), `--compress`, and
  dragging ordinary files onto an empty window open the Add dialog. Dropping
  recognized archive filenames on the empty window still opens them.
- Sources are picked as files or directories and counted on a worker
  without following directory symlinks. The archive picker preserves
  Unix path bytes. Format changes replace recognized compound suffixes
  without touching the path's other bytes, and presets use each xc range.
- Headless tests create and list archives in every writable format on this
  build and host: plain TAR, gzip, bzip2, xz, and Zstandard TAR, ZIP, 7z,
  and RAR. The test checks the input file's name and size in each container.
  RAR's extra directory records are allowed. The build does not enable
  bzip3. Missing helpers or build features produce disabled format choices.
- The GPUI test uses the file and save choosers, switches formats and
  compression levels, verifies that unsupported Store cannot be set, and
  tests both branches of the overwrite dialog. The saved Create request
  round-trips a non-UTF-8 output name and the resulting archive passes xc
  Test. A separate GPUI test exercises the empty-window drop and Escape.
- In native KWin Wayland, `--compress` showed the two selected folders and
  their two files. Cancel left a pre-existing archive path byte-identical.
  Replace wrote the expected ZIP and each archived file matched its source.
  The saved job recorded that overwrite was authorized. A second run
  selected `Chosen Folder` in the native KDE save chooser and created an
  archive at that exact path without overwriting anything.
- Compared the native 880 × 720 General dialog with
  `AddToArchive.dc.html`. The frame, tab strip, split settings, and footer
  follow the artboard. The native view has actual formats and source values,
  visible source chooser buttons, and no fabricated sizes, time estimates,
  or memory values.

## Advanced, Encryption, Comment, and profiles (XC-3)

- All three tabs are reachable. Unsupported controls are visibly inactive
  and explain the missing engine capability. The password fields do not
  take input until ENC-2 and the strength bar shows no fabricated score.
  The meter can give coarse, local feedback on a borrowed `Secret` once
  encryption is available. Comment is read-only in Archive Info and cannot
  be written from Add.
- Add includes Default, Fast zip for sharing, and Max 7z. Save as profile
  stores a named bundle of format, level, and verification options in the
  application's `profiles.toml`. It does not store source or destination
  paths, secrets, or overwrite consent. Applying a profile rechecks the
  capabilities. Malformed storage and duplicate names do not overwrite
  existing data. Choosing the Trash option in a profile still requires
  the independent post-verification confirmation.
- The GPUI test saved a custom profile from Comment, closed and reopened
  Add, applied the saved values, and produced a real 7z archive. Clicking
  unavailable options did not set values, accept a password, or open a
  file chooser. Core tests cover persistence and unavailable levels.
- Native KWin compared Advanced, Encryption, and Comment against the
  880 × 720 Add artboards. In a separate run, the reopened dialog offered
  the saved profile. It selected 7z Ultra, ran Create at level 9 and Test,
  and the archived payload matched the original 32 bytes independently.

## Verify before moving originals (XC-4)

- Add enables Test after compression by default. Moving originals can only
  be selected with testing enabled and asks separately after xc Test passes.
  Create and Test retain separate results and logs. A cancelled or failed
  test does not offer Trash, and creation warnings keep the originals.
- Tests run a real Create, truncate the published ZIP before the real Test,
  and verify that the successful Create and failed Test are both recorded.
  The original remains byte-identical and no Trash prompt appears. The
  passing test exercises the Trash offer and the Keep originals choice.
- The original selection is recorded before Create. Tests confirm a changed
  child or replaced output prevents all Trash handoffs. The move rechecks
  source and output identities and uses GIO's Freedesktop Trash operation
  for both files and folders, with no permanent-delete fallback.
- Native KWin ran the checked Add options against two fixture directories.
  Both originals were still in place at the Trash prompt, after both xc
  jobs had succeeded. After confirmation, the archive and Trash copies
  matched both source payloads byte for byte, the Trash records had the
  exact original restore paths, and both engine job records were saved.
  The updated General dialog was compared with the Add artboard.

## Archive Test and Info (XI-1 through XI-4)

- Alt+T submits a standalone xc Test through the shared job dialog and
  writes a separate job record. Results belong to the originating archive
  tab. xc at `2f71a40` only tests the whole archive and does not emit an
  explicit success row for each member. The UI reports the summary and
  actual failures and warnings. It marks an attributed member only if its
  raw name uniquely identifies an entry. Repair remains disabled.
- GPUI tested two ZIPs differing by a byte in the second member's payload.
  The clean archive reported “All 2 items OK”. The damaged ZIP stopped
  after checking one item and marked only `second.txt` with a CRC error.
  The Info filter hid the summary, and Copy report contained exactly the
  visible result rows. Each report stayed with its own tab.
- Native KWin Wayland confirmed the clean success headline, damaged job
  and saved results, and the CRC chip in the damaged member's Details.
  Alt+Enter opened Summary for the fixture with 2 files, 0 folders, 65
  unpacked bytes, 328 bytes on disk, a 505% ratio, and its actual ZIP
  comment. Unknown format details use dashes. Volumes are hidden when
  unknown, and an unclassified entry is not counted as a regular file.
- Archive-file CRC32, SHA-256, and BLAKE3 use one cancellable streaming
  read off the UI thread. Native comparisons matched `rhash --crc32`,
  `sha256sum`, and `b3sum` exactly on the ZIP fixture and rejected a wrong
  digest. GPUI verified SHA-256 Copy and a `.sha256` file dropped onto
  Compare after typing, with no intervening pointer move. The core test
  verified `.b3` parsing, known values, and cancellation. Item checksum
  scopes are disabled until xc VER-4.
- Compared native 820 × 640 screenshots for all three tabs with
  `Info.dc.html`. The layout follows the stat cards, result table and
  actions, and checksum scope and comparison rows. Differences track
  the real ZIP facts, partial test coverage, and unavailable features.

## Convert (XC-6)

- Commands › Convert and the toolbar use xc capability-driven targets and
  the same compression levels as Add. The output picker retains raw Unix
  bytes. The source archive is never an allowable output, including through
  a hardlink or symlink. Only an explicit Replace authorizes overwriting a
  different existing output.
- The engine test converted each of ZIP, 7z, and TAR.ZST to both of the
  other formats, for six conversions. A nested file and an empty file
  listed with the same names and sizes, and each source stayed byte-for-byte
  unchanged. xc still stages members on disk internally until CRT-5.
- GPUI exercised the keyboard Commands menu, same-file rejection, native
  picker contract, both overwrite branches, metadata limitations, and the
  result tab, including a non-UTF-8 output path.
- Native KWin converted a two-file ZIP to 7z after cancelling the first
  overwrite prompt and authorizing the second. Independent extraction
  showed that both members matched the source bytes, and the original ZIP's
  SHA-256 was unchanged. The progress card reported the engine's owner and
  hardlink limitations, and Open archive opened the resulting 7z in a tab.
  The dialog reuses Add's format, level, and path controls. Its job view was
  compared with `Progress.dc.html`. There is no separate Convert artboard.

## Drag out (XE-8)

- Dragging stages the selected files and folders with xc in the private
  member run directory. The engine index counts descendants, not just
  the visible rows. A selection over 1,000 entries or 512 MiB is rejected
  before staging and directed to Extract to. Raw names are preserved and
  an overlapping child and parent are not offered twice.
- The native file manager receives paths to temporary copies. Copies stay
  alive for the receiver's asynchronous copy or move and are cleaned up
  on window close. GPUI asks for the native payload once as the pointer
  leaves the window. If staging is not ready then, the next drag of the
  same selection uses the ready copies.
- Tests cover both caps using a many-entry and sparse oversized fixture,
  cancellation, mixed file and folder selection, raw names, and cleanup.
  The GPUI test exercised the actual pointer gesture and native payload
  callback with a selected file and folder.
- Native KWin Wayland copied `root.txt` and `folder/inner.txt` into both
  Dolphin and xxplorer. Both payloads matched the fixture bytes and the
  unselected file was absent from both destination directories. The
  archive still listed all three members, and closing xxtract removed
  the staged directories. Main's file list and selection styling remain
  unchanged from the artboard. The drag preview and file-manager menus
  have no dedicated artboards.

M3 passed locally. Hosted CI remains deferred.

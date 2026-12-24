# plan-extract.md — Extract: every common archive, with a progress dialog and a console

Right-click an archive and get the extract actions people expect from Dolphin and Ark, 7-Zip and
WinRAR:
- **Extract Here**, which avoids a mess of loose files;
- **Extract to "‹name›/"**;
- **Extract To…**;
- **Test Archive**;
- **Open in Archive Browser**.

Extracting opens a **modal dialog** with a **progress bar** and a **black console** that shows
verbose output, line by line. Formats: **7z, RAR, zip, tar.zst, tar.gz** and the other common
ones (§3).

This builds on M6's archive work, and keeps its data-safety model:
- extraction goes to device-local staging;
- the job is journaled;
- the result is published without replacing anything;
- extraction can be undone.

It follows `plan.md`'s rules (AGENTS.md):
- `xx-ops` changes need fault-injection tests.
- Filenames are bytes.
- Only `xx-ui` and `xxplorer` use GPUI.
- Chrome colours come from theme tokens.
- Decisions go in `plan.md` §11 and spike results in `spikes/<name>/RESULTS.md`.

"Tooltip option" in the request is read as **the right-click context menu** (the actions are
menu items). Hover tooltips on the menu items, and on archives in the views, come with it (§2.3).

---

## 0. Map

| Section | What it covers |
|---|---|
| §1 | Goal and non-goals |
| §2 | The context menu: items, ordering, and multi-selection |
| §3 | Formats and how each is read (libarchive, Rust codecs, external fallbacks) |
| §4 | The Extract dialog: progress bar and console |
| §5 | Where output goes: Extract Here's rules, names and conflicts |
| §6 | Safety: hostile archives, bombs, disk space, undo |
| §7 | Passwords, split archives and filename encodings |
| §8 | Module layout and the backend interface |
| §9 | Settings |
| §10 | Testing: the archive corpus, faults and e2e |
| §11 | Milestones E0–E5 (**current: E5**, all but the owner's KWin run; E0–E4 done 2026-12-01) |
| §12 | Open questions |

## 1. Goal

- **Extracting is one click** from the context menu, for any common archive, and does the
  right thing by default: Extract Here never sprays 300 files into `~/Downloads`.
- **You can see what's happening:**
  - a progress bar with bytes, items, rate and time left;
  - a console listing every entry as it's written, with warnings and errors called out;
  - a summary at the end.
- **Data safety beats speed:** nothing appears in the destination until it's complete and
  verified; Cancel leaves nothing behind; Undo puts it all in the Trash.
- **Non-goals for v1:**
  - Editing archives in place (adding or deleting members).
  - Creating RAR files. RAR is proprietary to write; the existing Compress ▸ menu keeps its
    formats.
  - Self-extracting `.exe` archives, `.dmg`, and AppImage or squashfs images. These are
    listed in §12 as later.
  - Mounting archives (kio-fuse or archivemount style).

## 2. The context menu

### 2.1 One archive selected

```
Open                                   (the archive browser, as today, or the default app — S23)
Open with ▸
──────────
Extract Here                           ← top level: the one-click action
Extract ▸
    Extract to "Holiday Photos/"
    Extract To…                        (destination and options dialog)
    Extract Here, Then Move Archive to Trash
    ──────────
    Test Archive                       (integrity check; console only, nothing written)
    Open in Archive Browser            (when Open goes to another app)
Compress ▸                             (existing)
…
```

- **Extract Here** (§5.1) extracts flat when the archive has a single top-level item, and
  into a folder named after the archive otherwise. This is Ark's "autodetect subfolder" and
  the macOS Archive Utility behaviour.
- **Extract to "‹name›/"** always creates the folder. The quoted name is the real folder name
  it will create, with the archive suffix stripped (`xx_ops::archive::folder_name`). It is
  shortened with an ellipsis past 40 characters, and the full name goes in the item's
  tooltip.
- **Extract To…** opens the options dialog (§5.4).
- **Extract Here, Then Move Archive to Trash** trashes the archive only after the output is
  published and verified. The trash is undoable as usual.
- **Test Archive** runs the backend's verify pass (CRCs, decompression) and writes nothing.
  The console shows each member's result.
- The items appear only for files whose **content type** is a supported archive (§3, via
  `MimeDb`, so a `.cbz` or a renamed archive works). For Office documents and EPUBs, which are
  zip-based but not archives to users, they live under Extract ▸ only, with Extract Here off
  the top level.

### 2.2 Several selected

- All archives: **Extract Here** (each by §5.1) and **Extract Each to Its Own Folder**. The
  jobs queue (one dialog lists them all; §4.5).
- A mix of archives and other files: only Extract ▸, acting on the archives in the selection.

### 2.3 Tooltips

- Menu items carry tooltips that explain where output goes, for example "Into ‘Holiday
  Photos/’ here, because the archive has 214 items at its top level". The top-level item
  count is read from the archive's index when cheap (zip, 7z, RAR); for a tar it isn't
  known, so the tooltip says "Into a folder here if the archive holds more than one item".
- Hovering an archive in the views (item tooltips, B15) adds a line with the format, the
  packed and unpacked sizes, and the item count, when the index can be read in under 50 ms.

### 2.4 Elsewhere

- The archive browser's toolbar gets the same Extract Here / Extract To… buttons, plus
  **Extract Selected** for the chosen members.
- The Properties dialog shows an "Archive" row: format, method, encryption and item count.
- Keyboard: no default shortcut (Dolphin has none). The actions are bindable in
  `keymap.toml`.

## 3. Formats and backends

### 3.1 Formats

| Family | Extensions (and MIME) | Read by |
|---|---|---|
| **7z** | `.7z`, `.cb7`, split `.7z.001…` | libarchive (LZMA2, PPMd, BZip2, BCJ2); **encrypted contents or headers → `7z` fallback** (E0) |
| **RAR** (v4 and v5) | `.rar`, `.cbr`, split `.part1.rar` / `.r00` | libarchive (RAR4 and RAR5); encrypted or solid edge cases → `unrar` / `7z` fallback |
| **zip** and its family | `.zip`, `.cbz`, `.jar`, `.war`, `.apk`, `.xpi`, `.epub`*, `.zipx`, split `.z01` | libarchive (Deflate, stored, BZip2, LZMA, XZ, Zstd, ZipCrypto and AES with a password); **Deflate64 → `7z` fallback** (E0) |
| **tar** | `.tar` | libarchive |
| **tar + compression** | `.tar.zst` `.tzst`, `.tar.gz` `.tgz`, `.tar.xz` `.txz`, `.tar.bz2` `.tbz2`, `.tar.lz4`, `.tar.lzma` `.tlz`, `.tar.lz` (lzip), `.tar.Z` | libarchive |
| **single-file compression** | `.zst`, `.gz`, `.xz`, `.bz2`, `.lz4`, `.lzma`, `.lz`, `.Z` | libarchive (raw format): one file named without the suffix |
| **packages** | `.deb`, `.rpm`, `.a` (ar), `.cpio` | libarchive (`.deb` is ar wrapping tar; offered as its data and control members) |
| **disc images** | `.iso` (ISO 9660, Joliet, Rock Ridge; UDF read-only, partial) | libarchive |
| **others** | `.cab`, `.lzh` `.lha`, `.xar`, `.pkg` (xar), `.warc` | libarchive |

\* EPUB and Office files are zip containers. They are extractable from Extract ▸, but they
aren't treated as archives for Open or Extract Here (§2.1).

### 3.2 Why libarchive

- **It's always there on Arch:** `pacman` itself depends on libarchive (3.8.11 on the owner's
  machine), as do Ark, file-roller, mkinitcpio and gvfs. Linking it costs no new install.
  Other distributions ship it everywhere too (it is BSD-licensed).
- **One streaming interface covers every format above:** next header, then read data blocks.
  That interface fits the M6 model as is: libarchive only decodes, and `xx-ops` still writes
  every file itself into staging, with its own path, link and size checks (§6). So the safety
  code is written once, for all formats.
- **It reads RAR, including RAR5.** No Rust crate does this today without the proprietary
  unRAR source.
- **What it can't do** (E0 confirms each):
  - encrypted 7z (AES-256);
  - encrypted RAR (v4 and v5);
  - some RAR5 features (recovery records are ignored; multi-volume RAR5 is supported only
    with every volume present);
  - a few 7z filters.

  For these, §3.3 applies.
- **The Rust codecs from M6 stay for Compress** (zip and tar writing). Reading moves to
  libarchive, unless E0 finds a format where the Rust path is clearly better. Two readers for
  one format would double the safety surface.
- **Binding:** link the system `libarchive.so` through a thin, audited `-sys` binding, either
  `libarchive3-sys` or a small `bindgen` of the dozen calls used. Use the `pkg-config` probe;
  no vendored copy. It lives in a new headless crate, `xx-archive` (§8). E0 decides whether
  `compress-tools` (a higher-level wrapper) is acceptable, or whether its API hides
  the per-entry control §6 needs.

### 3.3 External fallbacks

- **When they're used:** for the cases libarchive can't read (encrypted 7z and RAR, odd
  methods), and only when the tool is installed. The order is the official 7-Zip `7z`, then
  `unrar` for RAR. The owner has `7z`, `7za` and `unrar`.
- **How they run:**
  - The tool extracts into the job's **private staging folder only**, never into the
    destination.
  - xxplorer then walks the staged tree with the same checks as §6 (no links out, no special
    files, sizes against the listing) before publishing.
  - The tool's stdout and stderr stream into the console verbatim, with its command line
    shown first, minus any password.
- **Passwords never go on the command line,** where `/proc/<pid>/cmdline` would show them.
  The password is passed on the tool's stdin, or through a pty when the tool insists on a
  terminal. E0 confirms which works for `7z` and `unrar`.
- **When no tool can do it,** the dialog says which tool would, for example "This RAR is
  encrypted. Install `unrar` (extra/unrar) to extract it", and offers to copy the package
  name. xxplorer never installs anything itself.

### 3.4 Detecting the format

- **Content first:** detection uses magic bytes through `xx-desktop`'s `MimeDb`, then the
  suffix, so renamed and suffix-less archives work.
- **Split sets** are recognised from any volume (`.7z.002`, `.part3.rar`, `.z02`), and the
  whole set is used (§7.2).
- **Compressed tars:** `.tar.gz` and similar are one format, not "a gz containing a tar".
  A lone `.gz` that turns out to hold a tar (`foo.gz` with a tar header inside) is offered as
  a tar after detection.

## 4. The Extract dialog

### 4.1 Layout

```
┌ Extracting “Holiday Photos.rar” ─────────────────────────────────────────── ✕ ┐
│ To  ~/Downloads/Holiday Photos/                                    [Show]   │
│ ████████████████████░░░░░░░░░░░░  62 %   1.9 GB of 3.1 GB   214 of 340 items│
│ 48.2 MB/s · about 25 s left · IMG_4471.CR3                                  │
│ ┌ console ────────────────────────────────────────────────────────────────┐ │
│ │ xxplorer extract · libarchive 3.8.11 · RAR5, solid, 340 items, 3.1 GB   │ │
│ │ ok      DCIM/IMG_4469.CR3                                    24.1 MB    │ │
│ │ ok      DCIM/IMG_4470.CR3                                    23.8 MB    │ │
│ │ warn    DCIM/.thumbs/x.db: modified time out of range; set to now       │ │
│ │ ok      DCIM/IMG_4471.CR3                                    25.0 MB  ▌ │ │
│ └──────────────────────────────────────────────────────────────────────────┘ │
│ [✓] Close when done   [Copy log] [Save log…]    [Pause] [Run in Background] [Cancel] │
└──────────────────────────────────────────────────────────────────────────────┘
```

- **Modal** to the window that started it: an mkit `Dialog` through the overlay, as Properties
  does. The window stays usable once "Run in Background" is pressed.
- **The header line** names the destination exactly. Show opens it once something has been
  published. Until then it is disabled with a tooltip ("appears when done; extracting into a
  hidden staging folder").
- **The progress bar** is mkit `Progress`:
  - Determinate when the total is known from the index (zip, 7z, RAR, iso).
  - For streamed formats (tar.*, single-file), the bar follows compressed bytes read out of
    the archive's size, labelled "1.2 GB read of 1.6 GB", and the unpacked total appears when
    known.
  - Indeterminate only while waiting in the queue ("Waiting for another job on this disk").
- **Rate and time left** use an exponentially smoothed average, with no estimate in the first
  2 s.
- **Buttons:**
  - **Pause / Resume** maps to the job engine's pause.
  - **Cancel** discards the staging. Nothing was published, so nothing is left behind; the
    console says so.
  - **Run in Background** closes the dialog; the job continues in the operations panel and
    the Plasma job notification (B5), and clicking either reopens this dialog with its
    console intact.
- **When it finishes:**
  - The bar fills and the console prints a summary ("340 items, 3.1 GB in 1 min 4 s · 1
    warning").
  - The primary button becomes **Show in Folder**, which selects the output in the view.
  - With **Close when done** checked, a clean success closes the dialog after 1 s; warnings or
    errors keep it open.
  - The checkbox's state is remembered (§9).
- **When it fails:** the console scrolls to the first error, highlighted. The dialog keeps
  **Retry** (with Password… when the cause was a password) and **Close**.

### 4.2 The console

- **Look:** black background and light monospace text (the design's mono font, plan §3.3), with
  4 px padding and rounded to the dialog's inner radius.
  - Colours are new theme tokens, so AGENTS.md's "never hard-code chrome colours" holds:
    `console.background`, `console.text`, `console.muted`, `console.ok`, `console.warn` and
    `console.error`.
  - They go in `design/mkit-tokens.json` and `xx_ui::theme::Palette`, as the folder blues do.
  - Every theme maps `console.background` to near-black (#0b0b0c in dark and light, #000 in
    high contrast), as requested. The text colours are checked for 4.5:1 contrast against it.
- **Lines, one per event, each tagged:**
  - `ok` — a member written (path, size);
  - `skip` — a member not written (a conflict choice, a filter);
  - `warn` — something kept but changed, for example an unrepresentable mtime, a stripped
    setuid bit, or a name re-encoded (§7.3);
  - `error` — a member that failed, or a CRC mismatch;
  - `info` — backend and format details, phases (listing, extracting, verifying, publishing),
    and the final summary.

  External tools' own output goes through verbatim as `tool` lines.
- **Verbose is the default,** because it's what was asked for. One line per member, so a
  100 k-item archive produces 100 k lines. The console is a virtualized `uniform_list` over a
  ring buffer of the last 50,000 lines. The full log is always written to
  `~/.local/state/xxplorer/logs/extract-<time>-<name>.log`; Save log… copies it, and Copy log
  copies what's in the buffer.
- **Following:** the console follows the newest line until the user scrolls up, then shows a
  "Jump to latest" chip. It's selectable text, and Ctrl+C copies the selection.
- **Accessibility:** the console is a `log` role region. Screen readers aren't sent every
  line; they get the progress bar's value and each warning and error.
- **Volume:** lines are batched per frame (§4.4), so a fast extraction of tiny files can't
  flood the UI.

### 4.3 Test Archive

- Uses the same dialog titled "Testing “x.7z”", with no destination line and no Show button.
- The console shows per-member `ok` or `error` from a full decode and CRC check. Nothing is
  written to disk.
- The summary is "No errors found" or "3 of 340 items are damaged", with a list.

### 4.4 Plumbing

- **The job** runs on the `xx-ops` worker thread as today (`ArchiveJob`). It reports a new
  `archive::Event` enum through the existing report callback:

  ```
  Waiting
  Phase(Listing | Extracting | Verifying | Publishing)
  Totals { items: Option<u64>, unpacked: Option<u64>, packed: u64 }
  Entry { path, size, outcome: Ok | Skipped(reason) | Warning(text) | Failed(text) }
  Progress { packed_read, unpacked_written, items_done }
  ToolOutput { stream: Stdout | Stderr, line }
  Done(Summary) | Failed(error)
  ```

  It extends today's `Progress` enum; the operations panel keeps reading the subset it uses.
- **Delivery:** events go through a bounded channel to the UI. The UI drains it once per
  frame, appending console lines and coalescing progress.
- **Log file:** every event is also appended to the job's log file on the worker side, so the
  log is complete even if the UI drops lines.

### 4.5 Several jobs

- One dialog per job. A second extraction started while one is running opens its own dialog,
  stacked, as Dolphin does. With "Extract Each to Its Own Folder" on 20 archives, one dialog
  lists the queue (name, state, a mini bar each) above the console of the selected job.
- Jobs on the same device run one at a time (M4's `Reservation`). Others show "Waiting".

## 5. Where output goes

### 5.1 Extract Here

Let `top` be the archive's distinct first path components:

| Archive contents | Result |
|---|---|
| One folder at the top (`photos/…`) | that folder, here |
| One file at the top | that file, here |
| Several items at the top | a new folder named after the archive (§5.2), containing them |
| A single-file compression (`notes.txt.zst`) | `notes.txt` here |

This is decided from the index before writing (zip, 7z, RAR, iso). For streamed formats, the
output is staged first and the decision made on the staged tree, which costs nothing extra
because staging is already a separate folder.

### 5.2 Names

- **The folder name** is the archive's name without its archive suffixes:
  - `Holiday Photos.tar.zst` becomes `Holiday Photos`;
  - `x.part1.rar` becomes `x`;
  - `x.7z.001` becomes `x`.

  This extends `xx_ops::archive::folder_name`.
- **If that name exists,** the default is a new name, `Holiday Photos (2)`. Extract Here
  never merges into, or overwrites, something that was there before. Extract To… offers
  merge (§5.3).

### 5.3 Conflicts

- **Extract Here and Extract to "‹name›/" never conflict:** they always publish a new name
  (§5.2).
- **When extracting into an existing folder** (Extract To… with "into this folder" or
  "merge"), conflicts go through M4's conflict dialog: overwrite, skip, rename or merge
  folders, with "apply to all". Each choice is logged in the console as `skip` or `warn`.
  Done 2026-12-23 (EXT-MERGE): the archive is extracted to "‹name› (extracted)" there, whose
  contents a journaled move then puts in place. The emptied folder goes. If the move is
  interrupted or a question isn't answered, what is left is in that folder.
- **Publishing stays no-replace:** a member's final rename never replaces a file it didn't
  ask to. An overwrite moves the old file to the Trash first, so it's undoable, as M4's
  overwrite already does.

### 5.4 Extract To…

The options dialog (Ark's "Extract to…", 7-Zip's "Extract Files…") has:

- **Destination:** the folder picker (the xxplorer portal UI or the built-in chooser),
  defaulting to the archive's folder, with recent destinations listed.
- **Create a subfolder named:** the editable name from §5.2, on by default.
- **Existing files:** ask (default), overwrite, skip, or rename.
- **Only extract:** all members, or the archive browser's selection.
- **Afterwards:**
  - open the destination;
  - move the archive to the Trash;
  - close the dialog when done.
- **Password:** a field, shown when the archive is encrypted.
- **Filename encoding:** for zips without the UTF-8 flag (§7.3); Auto, or a list.

The last-used values are remembered (§9).

## 6. Safety

**Hostile archives.** Every member path goes through `normalized_path` (as M6 does):
- No absolute paths.
- No `..` that leaves the root.
- No NULs.
- Depth ≤ 128.
- Length < 4096.

On top of that:
- **Links:** symlinks are created only if their target stays inside the output once resolved
  against the member's folder; otherwise they're skipped with a `warn`. Hard links must point
  to a member already written in this job.
- **Special files:** devices, FIFOs and sockets are skipped with a `warn`.
- **Permissions:** setuid, setgid and sticky bits are stripped (`warn`), the umask applies,
  and owners aren't restored (this isn't root).
- **Writes are anchored:** to the staging folder's fd, with `O_NOFOLLOW` and no-replace
  creation (`renameat2(RENAME_NOREPLACE)`), so a member can't write through a symlink created
  by an earlier member.

**Archive bombs and disk space:**
- **Before extracting,** the declared unpacked size (when known) is compared with free space
  on the destination. If it doesn't fit, the dialog says so before writing anything ("Needs
  14.2 GB; 9.8 GB free on Home").
- **While extracting,** the job stops if the written size passes the declared size by more than
  1% (a lying header), or if the overall expansion ratio passes 1000:1 past 1 GB written. It
  then asks to continue ("This archive is expanding far beyond its size…").
- **Disk full** (`ENOSPC`) fails the job cleanly. Staging is discarded, and nothing is
  published.

**Crashes and undo** (from M6):
- Jobs are journaled. After a crash, the next start offers to resume (fully staged output is
  reused) or discard.
- Undo (Ctrl+Z) moves the published output to the Trash after verifying it's unchanged.
- "Then Move Archive to Trash" undoes as one step with the extraction.

**Verification:** CRCs are checked where the format has them (zip, 7z, RAR, xz, zstd frames),
during extraction. A mismatch marks the member `error`, and the job ends as "failed with
errors". By default the good members are still published, with an "N damaged files" banner
and the console list. The setting `publish_damaged = false` publishes nothing instead.

## 7. Passwords, split archives and encodings

### 7.1 Passwords

- An encrypted archive (or member) prompts once, in the dialog, with "Show password" and
  "Remember for this session".
- A wrong password re-prompts; three wrong attempts end the job with a clear error.
- The password lives in memory only (zeroed after use, never logged or put in the console),
  is passed to libarchive with `archive_read_add_passphrase`, and goes to external tools
  through stdin or a pty (§3.3).
- Archives with encrypted headers (7z `-mhe`, RAR `-hp`) prompt before listing, and the
  browser shows a lock until then.

### 7.2 Split archives

- Any volume is recognised as part of its set (`.7z.001…`, `.partN.rar`, `.rNN`, `.z01…`).
  The set is read through libarchive's multi-file reader (`archive_read_open_filenames`).
- The menu acts on the set, and the dialog header names it: "Holiday.7z (4 volumes)".
- A missing volume is caught before extracting, with the console naming the missing file.
- The output is named after the set (§5.2).

### 7.3 Filename encodings

- Zip names without the UTF-8 flag are decoded as CP437 by default, as the zip spec says.
- When that gives implausible names (a heuristic: high bytes that are valid Shift-JIS, GBK or
  CP1251 text), the console warns. Extract To… offers the encoding, and the archive browser
  previews names in the chosen one.
- Names that are still invalid are kept **as bytes** (filenames are bytes), never replaced
  with U+FFFD, so the files are written byte-for-byte as the archive names them.

## 8. Module layout

```
crates/
  xx-archive/            NEW, headless: the backend interface and its implementations
    src/lib.rs           Backend trait, Format detection, Entry/Event types
    src/libarchive.rs    the libarchive reader (FFI behind a safe wrapper; the only unsafe code)
    src/external.rs      7z / unrar fallbacks: process control, output parsing, passwords
    src/volumes.rs       split-set discovery
    src/encoding.rs      zip name decoding
  xx-ops/src/archive.rs  EXISTING: staging, safety checks, journal, publication, undo; reads
                         through xx-archive instead of per-format code (writing stays Rust)
  xx-ui/src/extract/     NEW UI module
    mod.rs               the Extract dialog entity: owns one job's events and state
    console.rs           the console widget (ring buffer, uniform_list, follow mode, copy)
    options.rs           the Extract To… dialog
    menu.rs              context-menu items and tooltips (§2), called from shell's open_menu
```

**The backend interface:**

```rust
pub trait Backend {
    fn probe(&self, archive: &Path) -> Option<Capability>;       // can it read this, how well
    fn open(&self, set: &Volumes, password: Option<&Secret>) -> Result<Box<dyn Reader>>;
}
pub trait Reader {
    fn next_entry(&mut self) -> Result<Option<EntryHeader>>;     // path bytes, kind, size, mode, mtime, link
    fn read_data(&mut self, buf: &mut [u8]) -> Result<usize>;    // current entry's data
    fn packed_position(&self) -> u64;                            // for progress on streams
}
```

- `xx-ops` drives a `Reader` and does all writing.
- External tools implement a different, staged-tree path, because they write themselves. Their
  output is then validated by the same checks before it can be published.
- Tests can substitute a fault-injecting `Reader` (§10), as `xx-du`'s `Fs` trait does.

## 9. Settings

These are `[archives]` keys in `config.toml`, plus an "Archives" block in the settings pane's
Files & folders section. The settings backlog's S23 ("Open archives as folders") folds in here.

| Key | Default | Values |
|---|---|---|
| `open` | `"browse"` | `browse` (the archive browser), `app` (the default application) — S23 |
| `extract_here` | `"smart"` | `smart` (§5.1), `folder` (always a subfolder), `flat` (never) |
| `console` | `"verbose"` | `verbose` (a line per member), `summary` (warnings, errors and phases only) |
| `close_when_done` | `false` | bool, remembered from the dialog's checkbox |
| `trash_archive_after` | `false` | Extract Here's default for "then move the archive to Trash" |
| `publish_damaged` | `true` | publish good members when some fail CRC (§6) |
| `external_tools` | `"auto"` | `auto` (use `7z`/`unrar` when libarchive can't), `never` |
| `zip_encoding` | `"auto"` | `auto`, or an encoding name (§7.3) |

## 10. Testing

**Corpus** (`crates/xx-archive/tests/corpus/`):
- Small archives of every format in §3.1.
- Generated at test time with the system's tools where possible (`bsdtar`, `7z`, `zip`,
  `zstd`, `xz`, `lz4`, `cpio`, `ar`), so nothing binary needs checking in.
- RAR (v4 and v5, solid, encrypted, multi-volume) can't be created without the proprietary
  `rar`, so a handful of small RAR fixtures are checked in from libarchive's own test suite.
  It is BSD-licensed; record the provenance in the corpus README.
- Each fixture has an expected tree (names as bytes, sizes, modes, link targets).

**Unit and integration tests:**
- Every format extracts to its expected tree, through libarchive and, where installed,
  through the fallbacks.
- Extract Here's rules (§5.1) on single-folder, single-file and many-item archives.
- Naming and conflicts (§5.2–5.3).
- Hostile archives: zip-slip (`../`), absolute paths, symlink escapes (direct and chained),
  hard links to outside, device files, setuid bits, an 8 GB zip bomb (a zero-filled stream),
  and a header lying about size.
- Encrypted: right password, wrong password, and encrypted headers.
- Split sets: complete, and with a missing volume.
- Filename encodings: CP437, Shift-JIS, and invalid bytes kept as bytes.

**Fault injection** (AGENTS.md: `xx-ops` changes need it):
- A `Reader` that fails mid-entry (EIO, truncated data, CRC error).
- A writer that hits `ENOSPC` on the Nth write.
- A crash between staging and publication (journal recovery resumes or discards).
- Cancel at each phase.

In every case, the destination has nothing new until a successful publication.

**UI (GPUI tests):**
- The console's ring buffer at 100 k lines (memory bounded).
- Follow mode and "Jump to latest".
- Copy.
- The dialog's buttons in each state.
- Close when done only on a clean success.

**e2e:** `scripts/e2e/extract-*.sh`, on the private headless labwc and bus:
- Right-click an archive, then Extract Here; check the output tree.
- The dialog appears with its console. OCR the console's first `ok` line, and check its
  background is near-black by pixel sampling.
- Cancel leaves nothing.
- Undo trashes the output.
- Test Archive reports the damaged member of a corrupted fixture.

All of it runs in the scratch home; nothing touches the owner's files.

**Manual (owner-approved):** a real multi-GB RAR5 and 7z from the owner's media archive, on
KWin, with the console scrolling and Run in Background.

## 11. Milestones

**Current: E5.** This is planned work, ordered after the current milestone in `plan.md` §9
unless the owner reprioritises.

### E0 — Spikes (2–3 days) — done 2026-12-01

**Outcome:** `spikes/extract-libarchive/RESULTS.md`, `spikes/extract-external/RESULTS.md`. The
system libarchive 3.8.11 reads every common format through the crate's own binding
(`crates/xx-archive`), after two fixes: a per-thread UTF-8 locale for names, and named formats
instead of `format_all` (mtree read text files as manifests). Gaps for the 7-Zip fallback:
encrypted 7z, Deflate64 zip, encrypted RAR. 7-Zip takes passwords on stdin. libarchive is as
fast or faster than 7-Zip except on 7z (2.5× slower; 7-Zip is multithreaded).

1. **`spikes/extract-libarchive`:**
   - Bind the system libarchive and read every corpus format.
   - Record what reads, what needs a password, and what fails: RAR5 solid, encrypted, and
     multi-volume; 7z with BCJ2, PPMd and AES; zip AES; iso UDF.
   - Compare speed against today's Rust zip, tar and 7z readers on large archives.
   - Decide between `libarchive3-sys` or bindgen, and `compress-tools`.
2. **`spikes/extract-external`:**
   - `7z` and `unrar` on encrypted 7z and RAR.
   - Feeding the password without argv (stdin or pty).
   - Exit codes and output formats, for the console's `tool` lines.
   - Behaviour when writing into a staging folder.
3. **Exit:** both RESULTS.md files, the backend decision in `plan.md` §11, and the §3.1 table
   corrected to match what was measured.

### E1 — `xx-archive` and the reading path (1 week) — done 2026-12-01

**Outcome:** `xx-ops` reads every format through `xx_archive::Reader` on the pinned file
descriptor; the M6 Rust readers are gone (writing stays Rust).
- **Single pass for streamed formats:** a `.tar.zst` or `.tar.gz` is no longer decompressed
  twice. The catalog validates members as they arrive, and listing first happens only when it's
  cheap (indexed formats, plain tar), which is also when the free-space check runs.
- **Safety additions:** special files are skipped with a note (the whole archive used to be
  refused), setuid/setgid/sticky bits are stripped with a warning, and links pointing outside
  are skipped rather than failing the job. An expansion guard stops at 1000× the archive's
  size past 1 GiB (`ReadOptions::expansion_limit`).
- **Interface changes:** typed reader errors (`archive::reader_error`); `ReadOptions` (password,
  zip charset) live in memory only; the journal's extract format is optional, so RAR and ISO
  journals work.
- **Tests (`crates/xx-ops/tests/extract.rs`):** 15 formats from the installed tools; stored
  RAR4 and RAR5 built in the test; single compressed files; hostile paths; links out,
  specials and setuid; a bomb; passwords missing, wrong and right; an encrypted 7z (reported
  as needing the fallback); damage; disk-full. Every existing archive test still passes.

- The backend trait, the libarchive reader, format and split-set detection, and encodings.
- `xx-ops` reads through it.
- §6's checks extended (symlink containment, special files, setuid, bomb guard, free-space
  check).
- Corpus and fault-injection tests.
- **Exit:** every §3.1 format extracts correctly through `xx-ops`. Every hostile and fault
  test passes, and today's zip, tar and 7z tests still pass.

### E2 — The context menu and output rules (3–4 days) — done 2026-12-01

**Outcome:**
- **Menu:** Extract Here sits next to Open with, with Extract ▸ holding Extract to “name/”,
  Extract To…, Extract Here Then Move Archive to Trash, Test Archive, and Open in Archive
  Browser. Several archives get Extract Each to Its Own Folder. Office files and EPUBs appear
  under Extract ▸ only.
- **`archive::Placement`:** `Exact`, `Unique` ("name (2)") and `Smart` (Extract Here: one item
  at the top lands as itself, several go into a folder). Placement is journaled, so the final
  name is recorded in the job's "ready" record, and reconcile, undo and recovery use it.
- **Moving the archive to the Trash** happens after a successful publish, through the undoable
  trash history.
- **Double-click:** opens the archive browser for zip/tar/7z/RAR/comic-book archives; other
  extractable files open in their apps.
- **Check:** `scripts/e2e/extract-e2-menu.sh` passes, covering 7z, RAR, zip, tar.zst and tar.gz
  through Extract Here → "tree", "tree (2)"…, then Undo, then Extract to “e/”.
- **Not done:** tooltips on menu items (§2.3). mkit's `MenuItem` has no tooltip API, so it
  needs an upstream change. The quoted name in "Extract to “…/”" already says where output goes.

- §2's items, tooltips and multi-selection.
- §5's Extract Here, naming and conflicts.
- Extract Here, Then Move Archive to Trash.
- Undo.
- **Exit:** the e2e right-click → Extract Here passes for 7z, RAR, zip, tar.zst and tar.gz,
  and Undo trashes the output.

### E3 — The Extract dialog and console (1 week) — done 2026-12-01

**Outcome:**
- **Design first:** `design/ExtractDialog.dc.html`, and six `console-*` tokens in
  `design/mkit-tokens.json` (xxplorer only; near-black in every theme), read through
  `Palette::console`.
- **`crates/xx-ui/src/extract/`:** the dialog (destination, progress with rate and time left,
  console, Close when done, Copy log, Open log, Pause/Resume, Run in Background, Cancel, then
  Show in Folder, Retry and Close), and the console widget (a virtualized ring buffer of
  50,000 lines that follows until scrolled, with "Jump to latest" and the first error
  highlighted).
- **Test Archive:** `archive::test` decodes everything and writes nothing.
- **Logs:** the worker writes the full log to `~/.local/state/xxplorer/logs/`.
- **Cancel from the dialog** discards the job, so nothing is left to resume.
- **Check:** `scripts/e2e/extract-e3-dialog.sh` passes. 100,000 files extract with the console
  following and RSS growing about 10 MiB; the console's sampled colour is exactly `#0b0b0c`;
  Show in Folder selects the output; Cancel publishes nothing and leaves no staging; Test
  Archive reports damage.
- **Found and fixed by the e2e:**
  - The event drain never yielded under a fast job, freezing the window; it's now one batch
    per frame.
  - **libarchive doesn't check gzip's CRC32,** so a `.tar.gz` damaged inside stored data
    tested "ok" and would have extracted corrupted. `xx-ops` now verifies gzip streams with
    `flate2` before publishing and in Test Archive. bzip2, xz, zstd and lzip are checked by
    libarchive's own decoders. lz4 frames without a content checksum can't be checked by
    anyone, which is documented.
- **Different from §4:**
  - The console offers Copy log and Open log instead of selectable text and Save log…;
    GPUI has no selectable text here.
  - One Extract dialog shows at a time; a second extraction replaces it on screen while the
    first continues on its operations card.
  - Clicking a card doesn't reopen its dialog yet.

- **First:** `design/ExtractDialog.dc.html` and the console tokens in
  `design/mkit-tokens.json`, matched before code (AGENTS.md: the design is the source of
  truth).
- Then: the dialog, the console widget, the event plumbing, the log files, Pause/Cancel/Run in
  Background, Test Archive, and the queue view.
- **Exit:**
  - A 100 k-member archive extracts with the console following at the display's frame rate.
  - Memory stays bounded.
  - The e2e dialog checks pass.

### E4 — Passwords, split sets, Extract To… (4–5 days) — done 2026-12-01

**Outcome:**

- **Split sets:** `xx_archive::volumes::discover` finds every style from any volume
  (`.7z.001`, `.partN.rar`, `.rar` + `.rNN`, `.zNN` + `.zip`); the reader opens the whole set
  with `archive_read_open_filenames`. A missing volume fails before anything is staged. Every
  volume name counts as extractable, so the menu offers Extract on any of them.
- **The 7-Zip fallback (§3.3) runs in E4, not E5,** because encrypted 7z needs it:
  - `xx_archive::external` runs `7z` (or `unrar` for RAR without 7-Zip) into the job's private
    staging folder, with the password on stdin.
  - `xx-ops` sends an archive there when libarchive's first header, or the start of the first
    member's data, is unsupported. In a zip it checks the start of every member, because 7-Zip
    stores small files even with `-mm=Deflate64`.
  - Before publishing, the staged tree gets the in-process rules: links that leave are removed
    (7-Zip's own refusals too; it writes a placeholder file for them), devices, FIFOs and
    sockets are removed, setuid bits stripped, and the expansion limit applied.
  - The console shows the tool's output as `tool` lines; its percentage drives the bar.
  - `ReadOptions.no_external` turns it off (for §9's setting).
- **Passwords:** missing and wrong map to typed errors on both paths. The job's host turns them
  into `Progress::NeedsPassword`; the Extract dialog then shows a masked field ("This archive
  is encrypted" or "That password is wrong"), and Enter runs a new job with it. The failed
  job is discarded and its card removed. The password is never journaled or logged.
- **Extract To… (§5.4):** `crates/xx-ui/src/extract/options.rs`, with destination (Browse… is
  the portal's folder chooser, plus recent destinations), "Create a folder for the contents"
  and its name, the password field when `archive::probe` finds encryption, the filename
  encoding for zips, and Afterwards: open the destination (selects the output), move the
  archive to the Trash, close the progress window. Choices are remembered for the session.
- **Extract Selected:** the archive browser selects members (click, Ctrl+click; double-click
  opens a folder) and has Extract Here, Extract To… and Extract Selected (n)…. The selection
  is `ReadOptions.only` and is journaled in `Recipe::Extract`, so a resumed job extracts the
  same members. Unselected hard-link targets are skipped with a note.
- **Checks:**
  - `crates/xx-ops/tests/extract.rs`: encrypted 7z, encrypted-header 7z, Deflate64 zip and an
    encrypted split 7z through 7-Zip, with missing and wrong passwords; links out dropped on
    the 7-Zip path; `probe`; Extract Selected on both paths; a reopened job keeps its
    selection.
  - **The exit's argv check:** `the_password_never_reaches_a_command_line` reads every
    `/proc/<pid>/cmdline` while 7-Zip extracts a 256 MiB encrypted archive, finds 7-Zip's,
    and asserts the password isn't in any.
  - `scripts/e2e/extract-e4-password.sh`: Extract Here on an encrypted-header 7z asks, says a
    wrong password is wrong, and extracts with the right one; neither the log nor the job
    journal contains it.
  - `scripts/e2e/extract-e4-extract-to.sh`: Extract To… on an AES zip, with the folder renamed
    and the password typed; "Open the destination" selects the output.
  - `scripts/e2e/extract-e4-selected.sh`: the browser's Extract Selected extracts one file in
    its folder and nothing else.
- **Found and fixed:** selecting a just-published item in the current folder was dropped when
  the watcher hadn't listed it yet; the selection now waits for it.
- **RAR (added after E5's first pass):** there's no free RAR writer, so the tests build RAR
  themselves from the RAR 5.0 technote. `rar5_encrypted` uses AES-256-CBC with
  PBKDF2-HMAC-SHA256 and a password check; `rar5_volumes` makes `.partN.rar` sets and
  `rar4_volumes` makes `.rar` + `.rNN` sets. `unrar` and 7-Zip accept all of them.
  - `encrypted_and_split_rar_extract`: encrypted RAR with a missing, wrong and right password;
    both split styles from a middle volume; a missing volume publishes nothing.
  - `unrar_takes_the_password_on_stdin` closes spike E0.2's open question. unrar reads the
    password from stdin; its "password is incorrect" maps to `WrongPassword`, or to
    `PasswordRequired` when none was given.
  - `scripts/e2e/extract-e4-rar.sh` drives it from the menu: Shift+F10 ▸ Extract Here on an
    encrypted RAR (password typed in the dialog), `set.part2.rar` and `s7.7z.002`.
    `scripts/e2e/make-rar5.py` writes the RAR fixtures.
- **Different from §5.3–5.4:**
  - Extract To… never merges into an existing folder: with "Create a folder" off it places
    the contents as Extract Here does, and a taken name still gets "(2)". So there is no
    "Existing files" choice yet, and M4's conflict dialog isn't used.
  - The filename encoding isn't offered in the archive browser.

- §7 and §5.4, and the archive browser's Extract Selected.
- **Exit:** encrypted 7z, RAR and zip, and split 7z and RAR sets, extract from the menu, with
  the password never in argv (checked by reading `/proc/<pid>/cmdline` in a test).

### E5 — Fallbacks, settings, polish (3–4 days) — done 2026-12-01 except the KWin run

**Outcome:**

- **External tools:** wired in E4 (above). Without 7-Zip, what libarchive can't read fails
  with "… Install 7-Zip (the 7zip package) to extract it"; Settings → Archives says whether
  7-Zip is installed.
- **§9 settings:** `xx_core::config::ArchivePrefs`, the `[archives]` keys, all eight, read
  and written like `[files]` (only changed keys, comments kept). They have their own
  **Archives** tab in Settings rather than a block in Files & folders, which is full.
  - `open`: double click and Enter open the archive browser or the default application
    (settings backlog S23, now done).
  - `extract_here`: `smart` or `folder`, for the menu and the browser's Extract Here.
  - `console = "summary"` hides per-file and tool lines in the dialog; the log keeps them.
  - `close_when_done` is the dialog's checkbox, saved when changed.
  - `trash_archive_after` makes plain Extract Here move the archive to the Trash, and is the
    default of Extract To…'s checkbox.
  - `publish_damaged` (new in `xx-ops`): in zip, 7z and RAR, where each member has its own
    checksum, a damaged member is removed and listed as `error`, and the rest is published
    with a warning. A broken compressed stream (tar.gz) still publishes nothing.
  - `external_tools = "never"` sets `ReadOptions.no_external`.
  - `zip_encoding` is the default for Extract To…'s encoding list.
- **Shortcut sheet (B20):** Extract Here, Extract To… and Test Archive are actions now, with
  sheet labels. They have no default keys (Dolphin has none), so they appear in the sheet once
  bound.
- **Found and fixed:** a chosen zip filename encoding gave every name as unreadable, because
  libarchive builds the converter when the option is set, and that was outside the per-thread
  UTF-8 locale. An unknown encoding is now an error up front.
- **Checks:**
  - `xx-core`: `archives_table_reads_and_saves`.
  - `crates/xx-ops/tests/extract.rs` (21 tests): adds
    `a_damaged_zip_member_is_left_out_when_asked` and
    `legacy_zip_names_follow_the_chosen_encoding` (Shift-JIS and CP437 with the encoding;
    raw bytes kept without it).
  - `scripts/e2e/extract-e5-settings.sh`: the Archives tab, a choice saved to
    `config.toml`, and the summary console.
  - Every `scripts/e2e/extract-*.sh`, `settings-s1-hidden.sh` and `polish-b27-settings.sh`
    pass on headless labwc.
  - `scripts/e2e/m6-archives.sh` was updated for the browser's new buttons. Its Tab order was
    checked on labwc, but the script itself needs KWin and hasn't been run.
- **Real archives, headless (no screen needed):** `cargo run --release -p xx-ops --example
  archive-check`.
  - Test Archive on four real 7z disc images from the owner's raid (2.55 GB packed, 2.91 GB
    unpacked): no damage, about 55 MB/s each.
  - One of them extracted through the app's path matched 7-Zip's own extraction file for file
    and left no staging behind. It took 13.1 s, against 12.3 s for `7z t`.
  - Read only; the output went to the scratch folder and was removed.
- **Real RAR (read-only, from the owner's cb7 project's fixtures):**
  - A compressed (`-m3`), solid RAR5 passes Test Archive.
  - Two solid comic `.cbr` files (RAR5 and RAR4) have a stray byte before the signature. They
    failed as "not an archive", which **found a bug**: libarchive only looks for the signature
    at the start. Fix: "not an archive" now also tries 7-Zip, which searches past a stub (as
    in self-extracting archives). 7-Zip's "Cannot open the file as archive" maps back to
    `NotAnArchive`, so junk is still reported as junk. Both comics now extract identically to
    7-Zip; `archives_after_a_stub_go_to_seven_zip` covers it.
- **KWin run (owner-approved 2026-12-02), stopped:** `m6-archives.sh` started, but when it
  pressed Enter, the active window was the owner's browser, not xxplorer. The keypress went
  there and the run was stopped. The capture was deleted unread beyond that. Real-input runs
  need the desktop left alone while they run. **Guard added:** with `XXPLORER_DRIVE_PID` set
  (`m6-archives.sh` sets it to the test app), `spikes/dnd/drive.py` checks that the active
  window belongs to that process before any click or key, through a KWin script, and stops
  without sending input otherwise.
- **KWin, 2026-12-02 (owner-approved rerun, input guarded):**
  - `scripts/e2e/m6-archives.sh` **passes** on KWin: Enter opens the archive browser, its
    Extract To… extracts, and Compress works. Its OCR match was loosened, since tesseract
    reads "payloadtxt".
  - `scripts/e2e/extract-e5-kwin.sh` (new) ran Extract Here from the menu on real 7z images,
    and the Extract dialog's console streamed per-file lines at about 63 MB/s.
  - **Its first version extracted beside the real archive.** It symlinked the archives into
    scratch, and `--select` resolved the link to the raid folder. That output, verified
    identical to the archive, was moved to the raid's Trash, and a probe file I'd created
    there was removed. The script now copies archives into scratch and checks the shown folder
    before every extraction.
  - The run then stopped twice on focus. Once the guard refused input because the test window
    wasn't active. Once the owner's own xxplorer window became active mid-run; no input went
    to it.
- **Run in Background with a real archive, on the private headless desktop:**
  `scripts/e2e/extract-e5-background.sh OUT ARCHIVE.7z`, run on a copy of a real 620 MB 7z
  disc image.
  - Run in Background closes the dialog while the job card carries on, and the output is
    identical to 7-Zip's (12 files).
  - Watched to the end, the console streams each file and ends with "published as …"
    (715.7 MB in 12.9 s), and the dialog says Done.
- **Not done:**
  - **The same steps on the owner's live KWin session.** Focus kept moving there, so it needs
    a time when nothing else takes focus. The behaviour itself is covered by the headless run
    above and by `m6-archives.sh` on KWin.
  - **A real multi-GB RAR5:** none exists on the owner's drives.
  - **A real multi-GB RAR5:** the owner's drives hold none (only small fixtures).
  - §10's checked-in RAR fixtures from libarchive's test suite. Fetching them is outside what
    AGENTS.md allows. Encrypted and multi-volume RAR are covered by the generated archives
    above; **compressed and solid RAR are not**, because generating them would mean writing a
    RAR compressor.
  - `extract_here = "flat"` (contents straight into the folder): done later, with EXT-MERGE
    (2026-12-23).

- §3.3's external tools wired in, with the "install X" messages.
- The §9 settings and their pane section.
- Docs and the B20 shortcut sheet entries.
- An owner-approved KWin run.
- **Exit:** everything in §10 passes, and the manual run on real multi-GB archives is done.

## 12. Open questions

1. **libarchive or Rust for zip, tar and 7z reading?** The plan moves all reading to libarchive
   (one safety path). E0 may show the Rust readers are faster for big zips. If so, decide
   whether the speed is worth two paths.
2. **Where do the console's colours come from on light themes?** The request is a black
   console. It stays black on every theme (§4.2), as terminals in light themes usually are.
3. **Later formats:** `.dmg` (via `7z`), squashfs and AppImage (`unsquashfs`), self-extracting
   `.exe` (via `7z`), `.zipx` with newer methods (via `7z`). Each is a fallback tool away. Add
   them on request.
4. **Office documents and EPUBs:** keep Extract ▸ for them (useful to developers), but off the
   top level. Confirm.
5. **Should "Extract Here" be the default double-click action for archives?** No. Double-click
   opens the archive browser (or the app, S23), as today.

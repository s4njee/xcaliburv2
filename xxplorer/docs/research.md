# Research — what Windows Explorer has that xxplorer doesn't, and utilities worth building in

Two lists, written 2026-12-02 against the code and the plans: `plan.md` §5 (the Dolphin parity
checklist), `docs/polish-backlog.md` (B1–B27), `docs/settings-backlog.md` (S1–S46),
`docs/share-backlog.md` (N0–N19), `plan-ncdu.md` and `plan-extract.md`.

- **Part 1** is Windows 11 File Explorer features that xxplorer neither has nor plans. Items
  already scheduled somewhere are listed once at the end of Part 1, not repeated.
- **Part 2** is ideas for utilities a file manager could build in, beyond what Explorer, Finder or
  Dolphin offer. They lean on what xxplorer already has: a journaled operation engine with undo, a
  fast disk scanner, archive handling, network mounts, and a preview pane.

Effort is a rough size: **S** a few days, **M** one to two weeks, **L** more. Nothing here is
scheduled. Anything taken up goes through `plan.md` §10/§11 first, as AGENTS.md asks.

---

## Part 1 — Windows Explorer features xxplorer is missing

### Home, navigation and windows

| Feature | What Explorer does | xxplorer today | Suggestion | Effort |
|---|---|---|---|---|
| **Home page** (built 2026-12-03 as My Computer; plan §11) | A start view with pinned folders, frequent folders, Favorites (pinned *files*) and recent files. | Opens on a folder. Recents arrive in M7 as a sidebar entry. | A "Home" location: pinned places, frequent folders (frecency, see Part 2), favourite files, recent files with "Open file location". | M |
| **Pin files** (built 2026-12-03, with My Computer) | "Add to Favorites" works on files as well as folders. | Places hold folders and URLs only. | Favourite files stored as tags or bookmarks Dolphin ignores; shown on Home. | S |
| **Gallery** (built 2026-12-03; plan §11) | One timeline of every photo in the picture folders, by date taken, with a year scrubber. | None. | A Gallery location over chosen folders, sorted by EXIF date, using the thumbnail cache. Pairs with date-taken columns (below). | M |
| **Libraries** | Virtual folders that merge several locations (Music = ~/Music + D:\Music). | None. | Saved multi-folder views; the same machinery as smart folders (Part 2). | M |
| **Duplicate tab, tabs between windows** | Recent Windows 11 adds "Duplicate tab" and moving tabs between windows. | Tabs, no duplicate or tear-off. | "Duplicate tab" in the tab menu; drag a tab out to make a window. | S / M |
| **Commands in the address bar** (built 2026-12-03; plan §11) | Typing `cmd` or `wt` in the address bar opens a terminal in that folder; `shell:` names open special folders. | The location bar takes paths and URLs. | Accept a short list of commands (`term`, `code`, `git gui`) and `xdg:` names (`xdg:downloads`). | S |
| **AutoPlay** | Inserting a drive or phone asks what to do (import photos, open folder). | Plasma's device notifier does this. | Leave it to Plasma. Optionally offer "Import photos" from a camera card (Part 2, import). | — |

### Views and columns

| Feature | What Explorer does | xxplorer today | Suggestion | Effort |
|---|---|---|---|---|
| **Media and document columns** (built 2026-12-03; plan §11) | Dimensions, Date taken, Camera, Length, Bit rate, Artist, Album, Title, Pages, Authors, sortable and groupable. | File-system columns only: modified, created, accessed, size, kind, extension, permissions, owner, group, path. | A metadata column set read off the UI thread and cached by (dev, inode, mtime): EXIF via `kamadak-exif`, audio tags via `lofty`, video duration via `ffprobe`, PDF pages via `lopdf`. | M |
| **"Optimize this folder for"** | A folder can be General, Documents, Pictures, Music or Videos, and each brings its own columns and sort. Explorer also guesses this from content. | One column set for all folders (per-folder views store sort and mode). | View templates by content: a folder that is mostly audio shows Artist/Album/Length; mostly images shows Dimensions/Date taken. Detect on first open, let the user pin it. | S once the metadata columns exist |
| **Column header filters** | In Details view, each header has a drop-down that filters by value: date buckets ("Earlier this week"), kinds, size ranges. | Sort by clicking a header; filter-as-you-type on names. | Header filter menus that build the same query as search (Part 1, Search). | M |
| **Item check boxes** | Optional check boxes for selection. | S25 plans a selection toggle for single-click mode. | Covered by S25 (`select_toggles = always`). | — |

### Properties and metadata

| Feature | What Explorer does | xxplorer today | Suggestion | Effort |
|---|---|---|---|---|
| **Editable details** | The Details pane and Properties ▸ Details edit Title, Tags, Rating, Authors, Comments, and media fields. Several files can be edited at once. | Properties shows general info, permissions, owner, checksums and open-with. Comments and ratings are "later" [M8]. | An editable metadata section for images (EXIF), audio (ID3/Vorbis) and PDFs, multi-file aware ("3 files · Album: (various)"). Writes go through `xx-ops` with undo. | L |
| **Remove properties and personal information** | Strips metadata (GPS, author) from files, or makes clean copies. | None. | "Remove location and personal data" for images and documents, as a journaled job that keeps the originals until it finishes (Part 2, privacy). | M |
| **Previous Versions** | A Properties tab listing earlier versions of a file or folder from restore points and File History; open, copy or restore. | None. | Read ZFS (`.zfs/snapshot`), btrfs/snapper and Timeshift snapshots of the folder's filesystem: list the versions, preview, restore with undo. The owner's home and `tank` are ZFS. See Part 2, "Time travel". | M |
| **Security (ACLs)** | A Security tab edits per-user and per-group access lists. | chmod/chown, recursive and journaled. | POSIX ACLs (`getfacl`/`setfacl` semantics via `posix-acl`/xattrs) and NFSv4 ACLs on ZFS, shown in Properties. | M |
| **Folder icon and picture** | Customize ▸ Change icon / Choose picture. | Not supported. | Read and write Dolphin's `.directory` `Icon=` so both apps agree; offer "Use this image as the folder picture". | S |
| **Transfer details** | The copy dialog's "More details" shows a live speed graph and remaining items. | Job cards with progress and Plasma notifications (B5). | A small throughput sparkline on the job card, useful on slow shares. | S |
| **Conflict compare** | For many conflicts, two columns of files with thumbnails, sizes and dates, ticking which side to keep (or both). | A conflict dialog with overwrite, skip, rename, merge and apply-to-all. | A side-by-side compare for batches over about five conflicts. | M |

### Drives and devices

| Feature | What Explorer does | xxplorer today | Suggestion | Effort |
|---|---|---|---|---|
| **Format** (built 2026-12-03; plan §11) | Right-click a drive ▸ Format (file system, label, quick format). | Mount, unmount, eject, LUKS unlock. | udisks2 `Format` with filesystem choice (ext4, exFAT, NTFS, btrfs) and optional LUKS, behind a typed confirmation. | M |
| **Rename the drive label** (built 2026-12-03; plan §11) | F2 on a drive. | Sidebar rename edits bookmarks, not volume labels. | udisks2 `SetLabel` on a drive's sidebar entry. | S |
| **Drive tools** (built 2026-12-03; plan §11) | Properties ▸ Tools: error checking and Optimize (defrag/TRIM). | None. | SMART health (udisks2 `Ata.SmartGetAttributes`), `fstrim`, and for ZFS/btrfs the scrub status and "start a scrub" via polkit. | M |
| **Phone in the sidebar** (planned in `docs/phone-backlog.md`) | Recent Windows 11 builds show a linked Android phone in the navigation pane. | MTP is "later". | KDE Connect: list paired devices, browse a phone over its SFTP share, and "Send to phone" (B22). | M |
| **Send to** (built 2026-12-03; plan §11) | Send to: compressed folder, Desktop (shortcut), Documents, removable drives, Bluetooth. | Compress, Copy to/Move to. | A "Send to" submenu with mounted removable drives, the other pane, a KDE Connect device, and "Desktop (link)". | S |

### Search

| Feature | What Explorer does | xxplorer today | Suggestion | Effort |
|---|---|---|---|---|
| **Query language** | `kind:=picture datemodified:this week size:>1GB author:x` in the search box, with chips that build it. | M7 plans recursive and content search with type, date and size filters. | Specify one query grammar (Explorer's terms plus `ext:`, `tag:`, `path:`) shared by search, header filters and smart folders, and parse it in `xx-core` with tests. | M |
| **Saved searches** | Save a search as a `.search-ms` file that reruns when opened. | Not planned beyond M7's search. | Saved searches as files in `~/.local/share/xxplorer/searches/`, shown in the sidebar; they become smart folders (Part 2). | S once the query grammar exists |
| **Indexed content search** (Baloo and plocate built 2026-12-04; plan §11) | Windows Search indexes contents (with IFilters for PDF and Office) for instant results. | Searches use Baloo (names, tags, contents) or plocate (names) where they cover the folder. | Use Baloo where it runs. For people without it, xxplorer's own index (Part 2, "Instant search"). | L |

### Integration

| Feature | What Explorer does | xxplorer today | Suggestion | Effort |
|---|---|---|---|---|
| **Cloud file states** | OneDrive icons for cloud-only, available offline and syncing; "Free up space" and "Always keep on this device". | None. | Emblems from Nextcloud's Dolphin overlay socket and from rclone VFS caches, plus "Free up space" where the backend supports it. | M |
| **Source control in the Details pane** | Microsoft has shown a repository's branch, last commit and status in the Details pane (Insider builds, 2023–24). | B24 plans Git emblems. | Extend B24: the preview pane at a repository root shows branch, ahead/behind, and the last commits. | S on top of B24 |
| **Windows keymap** (built 2026-12-03; plan §11) | Ctrl+Shift+N new folder, Alt+P preview pane, Alt+Shift+P details pane, Ctrl+Shift+C copy as path, F4 address history. | M7 plans Dolphin and Finder keymap presets. | Add a third preset, "Windows Explorer", for people switching from Windows. | S |

### Already planned elsewhere (not repeated above)

Folders tree (F7; built 2026-12-03, plan §11), expandable rows, group by, select by pattern, embedded terminal, polkit admin
mode, Baloo, comments and ratings ([M8], plan §5); recursive and content search, tags, recents,
keymap editor ([M7]); network discovery (B23, share N13); Share ▸ (B22); Git emblems (B24);
Activities (B25); folder sizes (S4); hidden items and extensions (S1, S2); check boxes (S25);
thumbnails on network drives (S26, share N18); restore windows at login (S10).

---

## Part 2 — Utilities worth building in

Grouped by what they're for. Each says what it is, why it would matter here, how it could work
on Linux, and roughly how big it is. Ideas that only work well with something xxplorer already
has (the journal, the scanner, the preview pane) are marked **Builds on**.

### Safety and history

**1. Time travel.** A folder's history as a slider. Drag back through ZFS, btrfs/snapper or
Timeshift snapshots and the view shows the folder as it was. Changed files are highlighted, a
diff opens in the preview pane, and Restore copies a version back with undo.
- Why: the owner's home and `tank` are ZFS, and snapshots are usually only reachable from a
  terminal. Explorer's Previous Versions shows a list; a scrubbable timeline is more useful.
- How: ZFS exposes `.zfs/snapshot/<name>/` read-only; snapper keeps `/.snapshots/<n>/snapshot`.
  Map the current path into each snapshot, then compare (dev, inode, size, mtime) to mark
  changes.
- Builds on: the view, the preview pane, `xx-ops` copy with undo. Effort **M**.

**2. "Where did my file go?"** Search the history of everything xxplorer moved, renamed, trashed
or deleted: "report.pdf was moved from ~/Downloads to /mnt/raid6/backup on 12 Nov". Click to
reveal it, or undo that step.
- Why: the job journals already record every operation; nothing reads them for people.
- How: index the journals (`~/.local/state/xxplorer/jobs`) by name and path; a "History" location
  with filter-as-you-type.
- Builds on: `xx-ops` journals and `UndoHistory`. Effort **S–M**.

**3. Operation timeline.** The undo stack as a panel: every operation with time, items and
size, each undoable on its own if nothing since depends on it. Ctrl+Z stays "undo the last one".
- Builds on: `UndoHistory`. Effort **S**.

**4. Integrity watch.** Record a checksum per file in an xattr (`user.xxplorer.blake3` plus mtime
and size), verify a folder on demand or on a schedule, and report silent changes (bit rot, or a
file that changed without its mtime changing). Also import and export `SHA256SUMS` files.
- Why: long-lived archives on a raid (photos, backups) deserve a check ZFS can't do for
  copies on other disks or shares.
- How: BLAKE3 over a thread pool, xattrs where supported, a sidecar file elsewhere; results as a
  job card.
- Builds on: the Properties checksum code. Effort **M**.

**5. Verified copy for important moves.** A "Copy and verify" option (and a default for moves
to removable or network drives): after copying, read both sides back and compare before the job
reports success. Cross-device moves already verify before deleting the source; this extends
that to copies and reports the result.
- Builds on: `tree::verify`. Effort **S**.

### Space and cleanup

**6. Developer clean-up.** Find build output and caches across every project:
- Rust `target/`, `node_modules`, `.gradle`, `__pycache__`, `.venv`, Go and Maven caches, CMake
  build folders, `.next`, Xcode DerivedData;
- each with its size, how long since the project was touched, and a one-click clean (to Trash, or
  the project's own clean command).
- Why: on the owner's machine, `Projects/xxplorer/target` alone was 120 GB, and Disk Usage's
  "Build output & caches" class was 285 GB.
- How: Disk Usage's tree plus project markers (`Cargo.toml` next to `target/`). Sizes come from
  the scan, so nothing is walked twice.
- Builds on: `xx-du` classes, Trash, undo. Effort **S–M**.
- **Done 2026-12-03:** Disk Usage's "Clean up" list tab (`plan.md` §11, `plan-ncdu.md` §6.1).

**7. Duplicates, done properly.** Find identical files by size, then by the first 64 KiB, then by
a full BLAKE3 hash, across folders and drives. Then choose per group:
- keep one and trash the rest;
- replace with hard links (same filesystem);
- or, on btrfs/XFS, deduplicate in place with `FIDEDUPERANGE`, which keeps both names and frees
  the space.

Similar photos (perceptual hash) are an optional second pass.
- Builds on: the Disk Usage scan (sizes are known), `xx-ops`. Effort **M**.

**8. What grew?** Compare today's Disk Usage scan with an earlier cached one: "+42 GB in
`.local/share/Steam`, +9 GB in Downloads since 3 weeks ago", as a list and as a treemap coloured
by growth. `xxdu --compare` already diffs two exports; this puts it in the view.
- Builds on: the scan cache, `xxdu --compare`. Effort **S**.

**9. Clean-up suggestions.** A short, explained list:
- Trash older than 30 days;
- thumbnail caches;
- old files in Downloads;
- installer images (`.iso`, `.AppImage`) not opened in a year;
- duplicate archives next to their extracted folders.

Each is a checkbox with its size, and nothing goes without confirmation; everything is undoable
through Trash.
- Builds on: Disk Usage, Trash. Effort **S**.

### Organising

**10. Rules for folders.** Rules that watch a folder and act, Hazel-style:
- "screenshots in ~/Pictures → ~/Pictures/Screenshots/YYYY-MM";
- "anything in ~/Downloads untouched for 30 days → Trash";
- "`*.torrent` → ~/torrents".

Every rule has a dry run that shows what it would do, runs as a journaled job (so it can be
undone), and is paused with one switch.
- How: inotify (fanotify isn't needed for a user's own folders); a user systemd service so rules
  run while xxplorer is closed; rules in `~/.config/xxplorer/rules.toml`.
- Builds on: `xx-ops` and the undo history. Effort **M–L**.

**11. Smart folders.** A saved query that looks like a folder: "PDFs changed this month in ~/",
"photos from my phone not yet backed up", "files tagged invoice". The view updates live through
inotify.
- Builds on: the Part 1 query grammar, tags. Effort **M**.

**12. Downloads inbox.** New downloads are shown with a suggested destination learned from where
similar files were moved before (by extension, source site from the `user.xdg.origin.url`
xattr Chromium-based browsers set, and name patterns). One click files them away.
- Builds on: the operation journals (2), rules (10). Effort **M**.

**13. Rename studio.** Batch rename with a live preview table. Tokens: counter, date taken (EXIF),
artist/album/track (ID3), parent folder, regex groups, case changes, transliteration. Presets can
be saved, and it is undoable as one job.
- Builds on: the existing batch rename and journaled rename. Effort **M**.

**14. Shelf.** A drop stack at the window's edge: collect files from several folders (drag, or
"Add to shelf"), then drag the whole set somewhere or act on it (compress, send, move). It
survives navigation and tab switches. Like Dropover or Yoink on macOS.
- Effort **S–M**.

**15. Workspaces.** Save the open tabs, split panes and selection as a named workspace per
project ("xxplorer", "taxes 2026"), reopen it from the sidebar or the command palette.
- Effort **S**.

### Moving data

**16. Compare and sync two folders.** In split view, compare the left and right folders by name,
size, mtime or content hash. Show only the differences, then sync one way or both ways as one
journaled job with a preview, like Beyond Compare or FreeFileSync. Useful for backups to the
raid or a USB disk.
- Builds on: split view, `xx-ops` (staging, no-replace publishing, undo). Effort **L**.

**17. Resumable transfers to shares.** Large copies to SFTP or SMB that resume after a dropped
connection: the journal already knows which entries finished. Add delta transfer (rsync's rolling
checksum) for files that changed only a little.
- Builds on: the journal, the share work in `docs/share-backlog.md`. Effort **M–L**.

**18. LAN share link.** Select files, choose "Share on local network", and get a QR code and URL
served by a short-lived HTTP server on the LAN, with an expiry and an optional PIN. It's the
quickest way to get a file to a phone or a colleague without accounts.
- How: a small `hyper`/`axum` server in a helper process, bound to the LAN address, read-only,
  stopped on expiry.
- Effort **S–M**.

**19. Import from a camera or phone.** A card or phone shows "Import photos": new items only
(by hash), sorted into `Pictures/YYYY/MM` by date taken, duplicates skipped, originals optionally
removed after verification.
- Builds on: verified copy (5), date-taken metadata. Effort **M**.

### Working with content

**20. Quick actions.** One-step jobs on a selection, run as cancellable job cards:
- images: resize, convert (to WebP/AVIF/JPEG), rotate losslessly, make a contact sheet;
- PDFs: merge, split, rotate pages, extract images;
- audio and video: convert with presets via `ffmpeg`;
- text: change encoding or line endings.
- Builds on: the job cards, `image`, `lopdf`. Effort **M** for a first set.

**21. Richer previews.** The preview pane and Quick Look for:
- SQLite databases (tables and a few rows);
- JSON, YAML and TOML as collapsible trees;
- CSV as a table;
- hex for binaries;
- archives as a file list (already browsable);
- fonts as a waterfall;
- glTF, OBJ and STL 3D models you can turn with the mouse;
- `.desktop` and `.service` files explained in words.
- Builds on: the preview pane (M5). Effort **S** each, **M** for 3D.
- **Done 2026-12-04:** the `xx-preview` crate and `xx_ui::shell::rich_preview` (`plan.md` §11).

**22. Run a command on the selection.** Type a shell command with `{}` (each file) or `{@}` (all
files), see the output in a panel, keep it as a custom action. It covers everything nobody built
a menu item for, without leaving the window.
- Builds on: the embedded terminal (later [M8]) or a simple output panel. Effort **S–M**.

**23. Paste as a file.** Ctrl+V with an image or text on the clipboard (and no files) creates
`Pasted image 2026-12-02 10.15.png` or `Pasted text.txt` in the current folder, ready to rename.
- Effort **S**.

### Speed

**24. Command palette.** Ctrl+K (or Ctrl+Shift+P) opens a fuzzy list of every action, setting and
recent location: "new folder", "show hidden", "connect to server", "analyze disk usage",
"~/Projects/xxplorer". Typing a path jumps there.
- Builds on: the actions registry and keymap (M7). Effort **S–M**.

**25. Jump by frecency.** Type a fragment ("xxpl", "raid back") anywhere in the location bar or
palette and go to the folder visited most often and most recently that matches, like `zoxide`
(reading its database when installed).
- Effort **S**.

**26. Instant search without an indexer.** xxplorer's own name index, kept current with inotify
on home and on chosen drives. It returns results as you type across millions of files, the way
Everything does on Windows, with Baloo used for content where it runs.
- How: Disk Usage's arena already holds 16 M nodes in about 2 GB; a names-only index with a
  trigram or suffix structure is far smaller.
- Builds on: `xx-du`'s scanner and arena. Effort **L**.

### Privacy and security

**27. Strip personal data.** Remove GPS, camera serials and author fields from images and
documents before sharing, either as copies or in place with undo. "Share ▸" (B22) offers it
automatically for photos with a location.
- Builds on: metadata editing (Part 1). Effort **S–M**.

**28. Vaults.** Encrypted folders with one-click lock and unlock (gocryptfs or fscrypt),
compatible with Plasma Vaults. They show in the sidebar with a lock state and lock on idle.
- Effort **M**.

**29. Permissions doctor.** When something says "Permission denied", explain why:
- which folder on the path lacks the execute bit;
- an ACL entry, a read-only mount, an immutable attribute, or an SELinux/AppArmor label.

Then offer the fix: chmod, or opening it as admin via polkit (M8).
- Builds on: `xx_core::problem` (B7). Effort **S–M**.
- **Done 2026-12-04:** `xx_core::access` and `xx_ui::doctor` (`plan.md` §11); admin mode is still M8.

**30. Secure erase where it means something.** "Delete permanently" on a file is not secure on
SSDs or copy-on-write filesystems. Say so honestly, and offer what does work: deleting an
encrypted vault's key, or erasing a whole removable drive (udisks2 format with zeroing or a crypto
erase).
- Effort **S**.

### Local AI, opt-in, on device

Only if it can run entirely on the machine with no network use, behind a setting that is off by
default.

**31. Search photos by what's in them.** "beach at sunset", "receipts", "the whiteboard". Uses a
CLIP-style image embedding computed in the background into a local index.
- Effort **L**.

**32. Make screenshots and scans searchable.** OCR (Tesseract, already used by the e2e tests)
into the search index, so text inside images is found by name search.
- Effort **M**.

**33. Summaries in the preview pane.** A short summary of a long PDF or text file from a small
local model, cached by content hash.
- Effort **M–L**.

---

## Picks

If only five of these were taken up, in order:

1. **Time travel (1)**: high value on the owner's ZFS machine, little new UI, and nothing else on
   Linux does it well.
2. **Developer clean-up (6)** and **What grew? (8)**: small additions on top of Disk Usage that
   pay for themselves the first time.
3. **Media and document columns** (Part 1), which also unlock folder templates, Gallery, Rename
   studio tokens and camera import.
4. **Command palette (24)** with **frecency jump (25)**: everyday speed for little code.
5. **Compare and sync two folders (16)**: the largest, but the operation engine was built for
   exactly this kind of job.

# xxplorer Mac backlog: a first-class file browser for macOS

*Goal:* someone who lives on a Mac can use xxplorer instead of Finder all day. It looks and behaves
like a Mac app, it never loses something Finder would have kept, and it uses what macOS provides
(Trash, tags, Quick Look, Spotlight, iCloud, Keychain) instead of the Linux equivalents.

*Scope:* everything that is specific to macOS, including packaging and tests. Features missing on
every platform stay in [docs/backlogv2.md](backlogv2.md).

"Today" was checked on 2026-12-13 against the code, and against the release build on an Apple
silicon MacBook Pro with macOS 26.6.2. Items marked **measured** were tried on that Mac. Claims
about macOS APIs that nobody has tried from xxplorer yet are marked **spike**.

**How this relates to the other documents**
- [docs/port-macos.md](../../../xxplorer/docs/port-macos.md) has the build instructions and the detailed porting
  checklist. This file sets the priorities and the order. Tick both when an item ships.
- [docs/phone-backlog.md](phone-backlog.md) covers iPhones on Linux. The Mac version is
  MAC-H6.
- [design/Mac.dc.html](../../../xxplorer/design/Mac.dc.html) is the only Mac design board. MAC-A1 needs more.

**Priorities**
- **P0:** risks losing data or metadata, or blocks other work. Do these before daily use.
- **P1:** you would notice it every day, coming from Finder.
- **P2:** what makes it feel finished.
- **P3:** nice to have, or dependent on a spike that may say no.

**Size** is a rough proposal: S is up to a day, M a few days, L a week or more.

---

## 1. Where it stands

### 1.1 What already works

| Area | State |
|---|---|
| Build | Release `.app` with icon, thumbnail helper and `xxdu`, ad-hoc signed ([scripts/bundle-macos.sh](../../../xxplorer/scripts/bundle-macos.sh)) |
| Window | Native title bar and traffic lights, a basic menu bar, Finder key preset by default |
| Views | Icons, list, columns, tabs, split view, preview pane, xxplorer's own Quick Look with the system's inside for other files (MAC-Q2) |
| Opening | Files open in their default app. Packages open as files, with Show Package Contents |
| File operations | Copy, move, rename, merge, undo and crash recovery, with `F_FULLFSYNC`, no-replace renames and case-only renames on APFS |
| Clipboard and drag | File URLs on the pasteboard, shared with Finder. ⌘⌥V moves. GPUI supports dragging out |
| Extended attributes | Quarantine, resource forks, FinderInfo and other attributes survive a copy (**measured**) |
| Volumes | Startup disk and drives in the sidebar, live; open, rename, unlock and eject (MAC-E1) |
| Servers | SMB and NFS through NetFS, with the system's sign-in dialog |
| File types | Built-in table of common types, then the types installed apps declare, with Finder's kind names (MAC-Q3) |
| Tests | 923 pass and 2 fail on the Mac (two tests at a time; a busy Mac can time out others). Both failures come from installed tool versions ([docs/port-macos.md](../../../xxplorer/docs/port-macos.md)) |

### 1.2 What is wrong today

These are the gaps that matter most. Most are Linux implementations still running on a Mac, where
they quietly do nothing or write files that no Mac app reads.

1. ~~**Copies lose metadata, silently (measured).**~~ Fixed by MAC-F1 on 2026-12-13. Copies lost
   the creation date, ACL, and hidden and locked flags. Copying to an exFAT drive didn't work at all.
2. ~~**Copies aren't clones (measured).**~~ Fixed by MAC-F2 on 2026-12-13. A 10 GB copy on the same
   disk now takes under 0.1 s and no measurable space. On the way, a worse bug turned up and was
   fixed: files that macOS had compressed were copied as zeros, and the job reported success.
3. ~~**The Trash isn't the Mac's Trash.**~~ Fixed by MAC-F3 on 2026-12-13. Items went to
   `~/Library/Application Support/Trash`, where Finder didn't show or empty them.
4. ~~**Tags aren't Finder tags.**~~ Fixed by MAC-S1 on 2026-12-14. xxplorer wrote `user.xdg.tags`,
   which no Mac app reads, and ignored Finder's tags.
5. ~~**Open With is empty.**~~ Fixed by MAC-S2 on 2026-12-14. It listed Linux `.desktop` apps, and
   "always use" wrote a `mimeapps.list` that macOS ignores.
6. ~~**Cloud files aren't recognised.**~~ MAC-C1, 2026-12-13: thumbnails, searches, checksums and
   scans leave online-only files alone. Checked on real iCloud Drive files.
7. ~~**No thumbnails for PDF, video, HEIC, RAW or Office files.**~~ Fixed by MAC-Q1 on
   2026-12-14. Those came from Linux thumbnailer programs.
8. **No notifications, Dock progress, sleep prevention or wake handling.** All of them went through
   D-Bus.
9. ~~**No Spotlight.** The index backends are Baloo and plocate, so every search walks the disk.~~
   Fixed by MAC-X1 on 2026-12-14.
10. **Linux wording and leftovers.** About says "A file manager for KDE Plasma", Settings offers
    Plasma's fonts and accent, and tags "show in Dolphin". Files are written to shared folders
    under generic names (`Application Support/user-places.xbel`, `Caches/thumbnails`).

### 1.3 Already in the toolkit, not used yet

The pinned GPUI (0.3.5) implements these on macOS, and xxplorer doesn't call them. They are the
cheapest wins in this backlog: `set_dock_menu`, `add_recent_document`, `set_document_path` (the
title bar's proxy icon), system notifications, `on_system_sleep` and `on_system_wake`,
`register_url_scheme`, and trackpad pressure and pinch events.

---

## 2. Decisions to make first

| # | Question | Recommendation |
|---|---|---|
| D1 | Where does Mac code live? | Native bridges in `xx-sys` behind small traits, with Linux and Mac implementations. `objc2` crates only, matching the versions already in the workspace. Headless crates stay free of AppKit. |
| D2 | Which macOS versions? | macOS 14 and later. Use newer features (Liquid Glass, FSKit) only when present. |
| D3 | Apple silicon only, or Intel too? | Apple silicon only. Add a universal build if someone asks. |
| D4 | Trash: the system's or our own? | The system's, through `NSFileManager.trashItem`. Keep our journal for undo. The spike in MAC-F3 decides how Put Back works. |
| D5 | Quick Look: Apple's panel or ours? | Ours stays on Space because it has zoom, code and rich previews. Hand types we can't draw to `QLPreviewView` inside it (**spike**), and offer Apple's panel as a setting. |
| D6 | Thumbnails: Quick Look or our helper? | `QLThumbnailGenerator` first, our helper as the fallback. No freedesktop cache on a Mac. |
| D7 | SFTP without Linux FUSE | Spike two options that need no kernel extension: an FSKit module, and a loopback NFS server. macFUSE only as a last resort. |
| D8 | Which libarchive? | Bundle 3.8 or later. Apple's 3.7.4 rejects a RAR5 fixture that 3.8 reads. |
| D9 | FFmpeg and libvips for Convert | Use Homebrew's when present. Cover common images and H.264/HEVC with ImageIO and VideoToolbox so Convert works on a clean Mac. |
| D10 | Distribution | Developer ID, notarised DMG and a Homebrew cask. Not the App Store: its sandbox can't host a general file manager. |
| D11 | Admin operations | An `SMAppService` helper with a short, fixed list of operations. Never a shell, never `sudo`, never a password in an argument. |

**Rules for every item**
- Anything that writes goes through `xx-ops`, with fault-injection tests.
- Linux behaviour doesn't change. Both platforms' tests stay green.
- File names are bytes. Compare them the way the volume does (MAC-F5), never by lowercasing.
- Nothing downloads a cloud file unless the user opened, copied or asked for it (MAC-C1).
- A feature that can't work on a Mac is hidden, not shown broken.

---

## 3. Stories

### F — Files and data safety

Do this epic first. The rest is polish if a copy loses information.

| ID | Pri | Size | Story | Done when |
|---|---|---|---|---|
| MAC-F1 ✅ | P0 | M | **Keep all metadata on copy and cross-volume move:** creation date, ACLs, flags (hidden, locked), folder metadata. *Done 2026-12-13, see below.* | A fixture with each of these is unchanged after copy, move, overwrite, resume and undo, and its ACLs match `cp -Rp`. Anything the destination can't store is listed in the job's result. |
| MAC-F2 ✅ | P0 | M | **APFS clones** with `fclonefileat` for copies within a volume, falling back to the current copy. *Done 2026-12-13, see below.* | A 10 GB copy finishes at once and uses no space. The free-space check counts clones as free. Cancel, resume and fault-injection tests cover clones. |
| MAC-F3 ✅ | P0 | L | **The system Trash.** Trash through `NSFileManager`, show `~/.Trash` and each volume's `.Trashes`, restore, Put Back, empty, and undo. *Done 2026-12-13, see below. Still to check by hand with Finder.* | An item trashed in either app shows in both. Undo restores it. Items already in the old `Application Support/Trash` are offered a one-time move. Volumes without a Trash warn before deleting. |
| MAC-F4 ✅ | P0 | S | **Locked files.** Trash, rename, move and overwrite of a file with the Locked flag. *Done 2026-12-13, see below.* | xxplorer asks, as Finder does, then unlocks and continues. It never fails with "Operation not permitted" and no explanation. |
| MAC-F5 ✅ | P1 | M | **Case and Unicode rules per volume.** Ask each volume whether it ignores case. Compare names in normalised form for conflicts, sorting, type-ahead, filter and search. *Done 2026-12-14, see below. SMB still to check by hand.* | `Foo` and `foo`, and the composed and decomposed forms of `é`, behave like Finder on APFS, case-sensitive APFS, exFAT and SMB. Paths keep their original bytes. |
| MAC-F6 ✅ | P1 | S | **AppleDouble and `.DS_Store`.** Keep system files (`._*`, `.DS_Store`, `.localized`, `.Spotlight-V100`) out of sight even when hidden files are shown, unless asked. Keep `._*` with its file on FAT, exFAT and SMB. | Moving or deleting a file on exFAT takes its `._` partner along. An option stops leaving them behind on network and USB volumes. *Done 2026-12-14, see below. SMB still to check by hand.* |
| MAC-F7 ✅ | P1 | M | **File coordination.** Use `NSFileCoordinator` when changing items in iCloud Drive and other File Provider folders. | Renaming or moving an open Pages document in iCloud doesn't create a conflict copy or break the open window. *Built 2026-12-14, see below. Still to check with Pages and iCloud Drive itself.* |
| MAC-F8 ✅ | P1 | S | **Purgeable space.** Show the free space macOS would make available for important use. | The status bar, Computer view and copy check agree with Finder's "available" figure. *Done 2026-12-14, see below.* |
| MAC-F9 ✅ | P1 | S | **Protected items.** Recognise system-protected files (SIP, the sealed system volume) and explain them. | Actions that can't work are disabled, with a reason in the permissions doctor. *Done 2026-12-14, see below.* |
| MAC-F10 ✅ | P2 | M | **Finder aliases:** create (⌘⌃A, and ⌘⌥-drag), open, show original (⌘R), repair. | Aliases made by either app work in the other, show the arrow badge, and open after the original moves. *Done 2026-12-14, see below.* |
| MAC-F11 ✅ | P2 | S | **Localised folder names.** | With macOS in German, Downloads shows as in Finder, and the path bar can show the real name. *Done 2026-12-14, see below.* |
| MAC-F12 ✅ | P3 | M | **File versions.** Browse and restore saved versions of a document (`NSFileVersion`). | Versions of a TextEdit file are listed in Get Info and can be restored as a copy. *Done 2026-12-14, see below.* |
| MAC-F13 ✅ | P1 | M | **Fast copies of many small files.** Each file waits for three full disk flushes, about 9 ms each (**measured**): Firefox's 110 files took 3.3 s, even as clones. `cp -c` took 0.03 s. Use `F_BARRIERFSYNC` (0.6 ms) between files, which keeps writes in order, and one full flush before publishing. | 10,000 small files copy in seconds. A power-cut test shows that the journal never lists a file whose data isn't on disk. *Done 2026-12-14, see below.* |
| MAC-F14 ✅ | P1 | S | **Conversions onto exFAT and FAT.** The last step needs a rename that never replaces, which these volumes refuse (**measured:** error 45), so a converted file can't be published there. | A conversion onto an exFAT stick works, or says so before it starts. An interrupted one leaves no empty file. *Done 2026-12-14, see below.* |

**MAC-F1 as built** (`xx-ops/src/native.rs`, tests in `native/tests.rs`)
- The top item's lock and any "deny delete" rule are applied after publishing, because they would
  block the rename. The journal holds them, so a crash in between can't lose them.
- ACLs follow `cp -p`: a copy keeps its own rules and takes on what the new folder hands down.
  `cp -c` keeps no ACL.
- Moving a locked item to another volume is refused before anything is copied, until the user
  agrees (MAC-F4). Locked items inside a moved folder go with it.
- Undo unlocks the copy to put it in the Trash.
- Files that macOS compressed stay compressed in a clone, and are copied uncompressed to another
  volume.
- Locks only root can set aren't copied, and the job says so.
- Still open, and not specific to the Mac: a read-only folder (no write permission for its owner)
  can't be copied, because the publishing rename needs that permission.

**MAC-F2 as built** (`native::clone`, `native::can_clone`)
- Each file is cloned into the job's private stage, so journaling, resume, undo and publishing work
  as before. A clone arrives with its source's lock, which is removed until the copy is published.
- The free-space check leaves out items that will be cloned. The system and data volumes share a
  device number, so it compares mount points.
- A cloud file that isn't downloaded is never cloned. The clone would have no data of its own.
- Holes are trusted only in uncompressed, downloaded files on APFS. Compressed files report one big
  hole, which is how they came to be copied as zeros.

**Found while measuring: MAC-F13**, below.

**MAC-F3 as built** (`xx-ops/src/trash/system.rs`, `Trash::system`)
- Items go in through `NSFileManager.trashItem`. It renames the item, never replaces anything, and
  adds the time to a name that is taken.
- **Put Back works by macOS's own notes.** About two seconds later macOS records where an item came
  from (`ptbL` and `ptbN` in the Trash's `.DS_Store`). Finder reads those, and so does our Restore.
  Until they are there, xxplorer remembers by itself.
- **Measured:** macOS keeps only one Trash folder's notes waiting, and loses them if the app trashes
  something on another disk first. xxplorer waits up to 3 seconds before it changes disk, and sorts a
  mixed selection by disk. Quitting within about 2 seconds still loses them. Undo isn't affected.
- **No permission is needed to trash or undo.** Only *listing* `~/.Trash` needs Full Disk Access.
  Without it the Trash view says so and opens the right page of System Settings.
- macOS picks the name in the Trash, so the journal can't know it beforehand. After a crash the item
  is found by its inode, or on FAT by looking through that disk's Trash.
- A disk whose Trash was never used looks like one that can't have any, until you ask macOS to create
  it. Disks that really have none (read-only, most shares) ask before deleting, whatever the settings.
- Items in xxplorer's old Trash are offered for a move, in the Trash view. Each goes back to its old
  place for a moment, so that Put Back knows it. If that place is gone, it moves without a Put Back.
- Empty files on FAT and exFAT get a new inode number with each rename. The identity checks allow for
  that now, for copies and moves too.

**MAC-F4 as built** (`xx-ops/src/locked.rs`, `Job::unlock`, `Trash::unlocking`,
`ErasePlan::unlocking`)
- The engine refuses a locked item before it changes anything. The user's answer goes into the
  journal, and only then is the item unlocked. It is locked again where it ends up, and also after a
  failure, Skip, Discard, resume or Undo.
- A rename, move or overwrite asks at once if the window it started from is still active. Otherwise
  its card in Operations has a "Review locked item" button. A name conflict is asked about first.
- Trash and Delete ask even when confirmations are off, because some items are locked. Deleting and
  emptying the Trash also count locked items inside folders, and delete nothing without a yes.
- An item stays locked in the Trash. Restore and Undo don't ask.
- Only the Locked flag (and append-only) is ever lifted. An access rule, an administrator's lock, a
  system file or a locked *folder* around the item is explained instead.
- Trashing has no journal. A crash in the moment between unlocking and locking again can lose the
  lock, never the file.
- "Move the original to the Trash" after converting or extracting doesn't ask. A locked original
  stays where it is, with a message.

**MAC-F5 as built** (`xx_core::names`, `tree::scan`, `tree::copy_walk`)
- **Measured:** all six formats tried (APFS and HFS+ with and without case, exFAT, FAT) take composed
  and decomposed "é" for one name. HFS+, exFAT and FAT give the decomposed form back, whichever was
  written. `pathconf(_PC_CASE_SENSITIVE)` tells case apart on each.
- **It lost files before.** A folder with `Foo` and `foo`, copied to a disk that ignores case, kept
  only the second, and the job reported success. The plan now refuses such a folder and names both
  items. A share that doesn't say it ignores case is caught during the copy. Linux copying to FAT had
  the same bug and the same fix.
- Moving a folder with an accented name to HFS+, exFAT or FAT always failed after the copy, because
  the names were compared byte for byte before removing the original. Fixed.
- Renaming several items at once follows the disk's rules for which name is free.
- Filter, type-ahead and search match either way of writing an accent. On the Mac, accents only break
  ties when sorting, so "Übung" is with the U's, as in Finder. On Linux the order is unchanged.
- A typed path takes the spelling on disk (`/users` opens `/Users`), and Tab completion ignores case
  where the disk does.

**MAC-F6 as built** (`hidden::system_file`, `Dir::items`, `Dir::drop_mark`, `without_companions`)
- **Measured:** on exFAT and FAT the system itself moves, renames and deletes `._name` along with
  `name`. So the work was in what xxplorer does around it.
- Copying a folder off such a disk no longer leaves `._name` files on a Mac disk: their contents are
  attributes of the copy there. A `._name` without its owner, or whose contents aren't what macOS
  writes, is copied as a file. Undo no longer takes the new ones for changes to the copy.
- Two copies that used to fail: a folder with such an odd `._name`, and an item with a damaged
  resource fork (under 286 bytes), which exFAT refuses. The fork is reported as not kept.
- Ctrl+H no longer shows macOS's own files. **Settings > Files > System files** brings them back.
- **Settings > USB drives and shares** turns "._" files off (`files.companion_files`). Tags, comments
  and download warnings then stay behind, so Gatekeeper doesn't check an app copied that way. A real
  resource fork is still copied, because in old files it is the content.
- macOS gives each new folder and each renamed file a `._` file that only says which app made it. With
  the option off, xxplorer removes those again; the system doesn't bring them back.

**MAC-F7 as built** (`xx-ops/src/coordinate.rs`)
- In a cloud folder, a rename, move, overwrite, Trash or delete first asks the apps that have the item
  open to make way, and then tells them where it went. That includes items in a folder being moved.
- A copy, or a move to another disk, first has those apps save their changes, so the copy has them.
- **Measured** (macOS 26): neither a plain rename nor the system's own Trash call tells other apps
  anything. A claim costs about 3 ms, so files outside the cloud aren't claimed.
- Claiming both names of a rename that only changes case tells the app its document was deleted.
  Only the old name is claimed.
- The job card says "Waiting for another app to let go" and can be cancelled. Trash and delete give up
  after 30 seconds with a message. A claim is held for 20 seconds at most, so that a system call
  which asks for the same item can't hang.
- The tests open documents in a pretend app and look at what it is told.
- **Not checked:** Pages with a document in iCloud Drive. Changing tags or permissions isn't
  coordinated, and neither are new files.

**MAC-F8 as built** (`xx_core::fs::free_space`)
- One function gives the free space for the status bar, the sidebar and Computer, disk usage, and the
  checks before copying, extracting and converting. On APFS it adds what macOS would free for
  something the user asked for.
- **Measured** on the owner's Mac: 1.55 TB plainly free, 1.77 TB with it. macOS takes 14 ms to say, so
  the extra part is remembered for 10 seconds.
- The plain figure no longer wraps on disks over 16 TB, where `statvfs` counts in 32 bits.
- **Not checked:** filling a disk far enough that macOS has to free space during a copy. If it doesn't
  do so in time, the copy stops with "No space left" and can be resumed.

**MAC-F9 as built** (`xx_core::access`)
- Three cases, read from the item's flags and its volume: protected by macOS (`/usr/bin`), needed where
  it is (`/Applications` can't be renamed, but what is in it can change), and on the sealed system
  volume (`/`).
- Cut, Rename, Move to Trash and Move to other pane are greyed out for such items. New folder, New
  file, Paste and Duplicate are greyed out in such folders. The shortcuts and drops say why instead.
- The status bar of such a folder says "Protected by macOS". A click opens the permissions doctor.
- The doctor checks this before the permissions, where it used to say that an administrator could give
  access. Its commands for locked items are now `chflags`, not Linux's `chattr`, and it now sees
  read-only disks and shares on the Mac.
- Nothing is looked up on other disks, which could be slow. Files that only Full Disk Access opens up
  are MAC-P2.

**MAC-F13 as built** (`tree::hand_over`, `tree::order`, `Job::settle`)
- Copied files are handed to the disk one by one, and flushed together: every quarter of a second,
  before a file of 16 MB or more, and at the end. Only then does the journal list them. A power cut
  costs at most that quarter second of copying, or the large file in progress.
- When everything is on one APFS volume, the steps around each item use a barrier, which keeps writes
  in order, and one full flush ends the job. Other disks get full flushes, because a barrier only
  orders writes on its own disk.
- Extracting archives flushes once before publishing, not after each file.
- The copy buffer was always 1 MB, and filling it took longer than copying a small file. It is now as
  large as the file needs, on Linux too.
- **Measured** on the owner's Mac while it was busy: 10,000 small files in one folder take 3.3 s as
  clones and 4.0 s as data. 200 selected files take 1.0 s. On exFAT, 100 files in a folder take 0.9 s,
  but selected files still take 0.2 s each, because each is published by itself.
- **Measured:** barriers are only cheap on the internal disk (0.6 ms against 9 ms). On disk images
  they cost as much as a full flush.
- The power-cut test copies the disk image while a job runs and opens the journal in that copy. Every
  file listed there was whole, in 38 such cuts. A disk image isn't a drive losing power, so a real cut
  hasn't been tried.

**MAC-F14 as built** (`xx_ops::publish_complete`, `finish_publications`)
- Where no rename refuses to replace, an empty file takes the name first and the finished one replaces
  it. If the name is taken, the usual rule applies: a number, skip, or overwrite with Undo.
- Cancelling or failing at that moment removes the empty file. If the app dies there, a note beside
  the finished file says what was going on. The next conversion into that folder, or an Undo, then
  puts the finished file in place. Until one of them runs, the empty file stays.
- An empty file that isn't clearly that claim is never replaced.
- It also makes conversions work on shares that refuse such a rename, on Linux too.
- Tested with real conversions onto exFAT and FAT disk images.
- **Found, not fixed:** a *move* within such a disk claims the name in the same way and keeps no note.
  If the app dies between those two steps, the item keeps its old name, an empty one has the new name,
  and resuming reports a conflict. Nothing is lost.

**MAC-F10 as built** (`xx_core::alias`, `xx-ui/src/shell/alias.rs`)
- Opening an alias goes to the folder or opens the file it leads to. Show original (⌘R) selects that
  item in its own folder, for symbolic links too. Properties shows where an alias leads.
- Make alias (⌃⌘A) puts "x alias" next to each selected item. Dropping with ⌥⌘ held makes aliases in
  the folder dropped on, and the drop menu offers it. Undo takes them away.
- If the original can't be found, xxplorer offers to choose another. The alias stays the same file,
  with its name and tags.
- Aliases show the icon for their original's type and the link badge. Their type is "Alias".
- The system itself writes the contents, and confirms that the results are aliases. Tested on APFS and
  exFAT, with originals that were moved, renamed and deleted.
- Looking for aliases takes one system call per file when a folder is listed (**measured:** 11 µs on
  the busy Mac, so 0.1 s for 10,000 files).
- **Not checked:** opening one of ours in Finder, or one that has to connect to a server first.
- Copying, moving and deleting act on the alias, not on its original. Several aliases opened at once
  go to their apps as they are, so folders among them open in Finder.

**MAC-F11 as built** (`xx_core::localized`)
- Lists, the path bar, tabs, the sidebar and My Computer show folder names in the user's language, for
  folders macOS marks with `.localized`. Folders that bring their own translations work too.
- The names come from the system's own tables. Asking the system instead would need a setting that
  puts its dialogs in the user's language while the rest of xxplorer stays in English.
- The real name is in the path bar's tooltip, and in the path that ⌘L edits. Renaming, copying paths and
  everything else use the real name. The filter finds a folder by either name.
- Nothing is looked up under `/Volumes`, so names on other disks and shares stay as they are.
- Tested with German, Portuguese and Traditional Chinese, without changing the Mac's language.
  **Not checked:** the window itself on a Mac set to another language.

**MAC-F12 as built** (`xx_core::versions`, `UndoHistory::restore_version`)
- Properties lists a document's earlier versions with their dates, the newest first. "Restore a copy"
  puts one next to the document, as "note (2026-12-14 13.55.45).txt". The document isn't touched, and
  Undo takes the copy away.
- Versions that iCloud couldn't merge are marked as conflicts, with the computer they came from.
- Versions that are only in iCloud aren't listed, because showing them would need a download.
- macOS keeps versions read-only in a store whose folders can't be listed. Copies get the document's
  own permissions.
- Tested with versions made through the system, for a file and for a document that is a folder.
  **Not checked:** versions made by TextEdit, and real iCloud conflicts.

### C — iCloud Drive and other cloud folders

Today cloud folders open like any other, and nothing is downloaded by looking at it (MAC-C1).
Badges show what is online only or on its way (MAC-C2).

| ID | Pri | Size | Story | Done when |
|---|---|---|---|---|
| MAC-C1 (done) | P0 | M | **Never download by accident.** Detect dataless items, and turn off automatic materialising for the threads and helper that make thumbnails, previews, searches, checksums, folder totals and disk scans (`setiopolicy_np`). *Done 2026-12-13, see below.* | Browsing, searching and scanning a folder of online-only files transfers nothing. A test watches the dataless flag. |
| MAC-C2 (built) | P1 | M | **Cloud status:** online-only, downloading, uploading, waiting, error. Badges in every view, and a column. *Built 2026-12-13, see below. Not done until it has been compared with Finder on iCloud Drive and one other provider.* | States match Finder's for iCloud Drive and one other provider, and update live. |
| MAC-C3 (built) | P1 | S | **Download Now, Remove Download and Keep Downloaded** in the context menu. *Built 2026-12-14, see below. Not done until it has run on real iCloud files.* | Each changes the state Finder shows, with progress in Operations. |
| MAC-C4 (built) | P1 | S | **Cloud locations in the sidebar:** iCloud Drive, its app folders under friendly names, and `~/Library/CloudStorage`. *Built 2026-12-14, see below. Not done until the app folders and a provider's icon have been seen on the Mac.* | iCloud Drive opens by name, not as `com~apple~CloudDocs`. Dropbox, Google Drive and OneDrive show their names and icons. |
| MAC-C5 (built) | P2 | S | **Copying and deleting cloud items.** Say when a copy must download first and how much. Warn that deleting removes the item from every device. *Built 2026-12-14, see below. Not done until it has run on real iCloud files.* | The job shows a download phase, and cancelling it leaves no partial file. |
| MAC-C6 (built) | P2 | M | **iCloud sharing:** who a folder is shared with, Copy Link, and the system's collaboration sheet. *Built 2026-12-14, see below. Not done until the sheet has been used on a shared folder.* | A shared folder shows its badge and people. The system sheet manages access. |

**MAC-C1 as built** (`xx-core/src/cloud.rs`)
- Code that reads files by itself holds a `no_downloads()` guard, and macOS then refuses the read
  instead of downloading. A check of the dataless flag comes first, so the message is ours and not
  "Resource deadlock avoided".
- **Measured:** neither threads nor programs inherit a thread's setting. Each scan worker takes its
  own guard, `pass_on` hands it to `ffprobe` and `pdfinfo`, and the thumbnail helper turns downloads
  off for itself and everything it starts.
- The search library reads folders on its own threads before our code runs there. So online-only
  folders are kept out of its walk. They match by name but aren't entered. Ignore rules that are
  online only don't apply.
- Opening, copying, converting and extracting still download, as does opening an online-only folder.
- The preview pane, Quick Look, the tooltip and checksums say "Online only. Open it to download it."
- "No thumbnail", "no photo date" and "no details" aren't remembered for an online-only file, because
  downloading changes neither its size nor its date.
- Folder totals count an online-only folder as one that couldn't be read. Its size isn't known.
- **Checked on iCloud Drive** (2026-12-13, macOS 26.6.2, run by the owner): a PNG, a PDF and a text
  file were still online only afterwards. The check compares macOS's own flags before and after:
  `XXPLORER_CLOUD_FOLDER=… cargo test -p xx-ui a_real_cloud_folder -- --ignored --nocapture`.
  Run it in Terminal, because macOS refuses to list iCloud Drive over ssh. Finder showed no Remove
  Download; `brctl evict FILE` makes a file online only once it has uploaded.
- **Measured:** those files had the `compressed` flag as well as `dataless`. Code that looks at
  either must allow for both.
- **Not checked:** a real online-only folder, and any provider other than iCloud Drive. The other
  tests use files that pretend, because only a cloud provider can make real ones.

**MAC-C4 as built** (`xx-sys/src/cloud.rs`, `volumes.rs`, `shell/sidebar.rs`)
- A Cloud section after Favorites: iCloud Drive, then the folders in `~/Library/CloudStorage` by their
  providers' names. Two accounts of one provider show the account too. No section when there are none.
- ⌘⇧I and Go → iCloud Drive open it, as in Finder. Paths, tabs and columns start at "iCloud Drive".
- Finding them only looks at whether the folders exist. macOS asks for permission when one is opened.
- The arrow on the iCloud Drive row lists the folders of apps (Pages, Shortcuts…) under it, by the apps'
  own names. It is closed at first, because macOS asks for permission when they are first listed. If it
  is refused, the arrow closes again and the status bar says why.
- **Measured:** folders the user isn't meant to see have the "hidden" flag, so they are left out.
- Paths inside an app's folder start at the app's name.
- Dropbox, Google Drive and OneDrive show the icon macOS has for their folders.
- Right-click on the section's title → Hide Section. Settings → View → Sidebar brings it back.
- **Looked at** on Linux with pretend folders. **Not checked:** the permission question, the list on the
  real Mac, and a real provider's icon.

**MAC-C3 and MAC-C5 as built** (`xx-sys/src/downloads.rs`, `xx-ui/src/operations/cloud_fetch.rs`)
- Download Now, Remove Download and Keep Downloaded (with a tick) are in the context menu of cloud items.
  They run as cards in Operations, with progress for downloads.
- Keep Downloaded sets the mark Finder sets. Apple doesn't document it (**measured:** the attribute
  `com.apple.fileprovider.pinned#PX`), so a later macOS could change it.
- Copying, archiving and converting download what is missing first, as a phase of the same card with the
  number of files and bytes. A move inside one provider's folder needs no download.
- Cancelling it stops before anything is written at the destination, and gives up the downloads that
  hadn't finished.
- Moving to the Trash and deleting say "This also removes it from iCloud Drive on your other devices."
  The Trash asks for cloud items even where it doesn't ask for others. "Don't ask again" and Settings →
  Files turn that off.
- Tested against a pretend provider, and for the system's refusals on the Mac. **Not checked:** real
  iCloud files, whether the mark alone makes macOS download, and providers other than iCloud. The command
  under MAC-C2 checks the first two with a 40 MB file of its own.

**MAC-C6 as built** (`xx-sys/src/share_sheet.rs`, `xx_sys::cloud::sharing`)
- Shared items have a badge with two people on their icon, in every view. Get Info says who shares the
  item, what the user may do with it and who changed it last. macOS gives only those names to other apps.
- Share… (Manage Sharing… for a shared item) opens the system's share sheet, which for iCloud files
  offers collaboration and lists everyone.
- **Measured:** the system's own "cloud sharing" service refused iCloud Drive. Apple documents it only
  for an app's CloudKit data, so the sheet is the one way for files.
- **Left out:** a Copy Link command of our own. The public call for it publishes a copy of the file to
  anyone with the link. The sheet makes links whose access the user picks.
- **Not checked:** the sheet itself and a really shared folder. Both need someone at the Mac.

**MAC-C2 as built** (`xx-sys/src/cloud.rs`, `xx-ui/src/shell/cloud.rs`)
- States: problem, waiting to upload, uploading, waiting to download, downloading, online only, not
  synced, downloaded. Only the last has no badge. The Cloud status column is in the Columns menu on
  macOS, off at first, and sorts what needs attention first.
- The state comes from `NSURL`'s "ubiquitous item" values. No permission or entitlement is needed,
  and asking downloads nothing.
- **Measured** (macOS 26.6.2, iCloud Drive): about 2 ms per cloud item, however many values are asked
  for. Four threads bring it to 0.7 ms, and more don't help. An ordinary file costs 0.05 ms.
- So only cloud folders are asked about, what is on screen first, then the rest. Online-only badges
  don't wait: the listing already has that flag.
- macOS doesn't announce the start or end of an upload. Items on their way are asked about every
  second, and what is on screen every 5 seconds. A hidden tab asks nothing.
- The preview and the tooltip have a Cloud row with the provider's own error text. Get Info has one
  too, read when it opens.
- Parent folders in column view and the Gallery show the online-only badge and no other.
- A cloud folder shown inside an ordinary one has no badge: Desktop and Documents in the home folder.
- The badges are the owner's blue icons (2026-12-13), redrawn as vectors with slightly heavier lines.
  The dotted cloud for waiting is new, in the same style. "Can't be opened" uses the lock of that
  set, except on the small mark of a list row.
- In list view the badges have a narrow column of their own beside the names, as in Finder. It comes
  by itself in cloud folders, and its header sorts by status. In column view they line up at the right.
- Settings → Appearance → Badges: Blue (the default) or Metal, the owner's brushed metal set drawn as
  outlines, in a pale shade for dark themes and a darker one for light themes.
- **Looked at** on Linux with pretend states: `scripts/e2e/cloud-badges.sh OUT_DIR`.
- **Not checked:** the states next to Finder's, any provider other than iCloud Drive, and real
  uploads and downloads. For the last, in Terminal:
  `XXPLORER_CLOUD_FOLDER=… cargo test -p xx-sys there_and_back -- --ignored --nocapture`.
  It uploads a 40 MB file of its own, removes the local copy, downloads it and deletes it.

### A — Looks and behaves like a Mac app

One bar at the top holds the window buttons and the toolbar, over a sidebar of full height. Everything
here was built and tested on 2026-12-14, but nobody has looked at it on the Mac's own screen yet.

| ID | Pri | Size | Story | Done when |
|---|---|---|---|---|
| MAC-A1 ✅ | P1 | M | **Mac design boards** for list, icons, Get Info, Quick Look, Settings and the sidebar, in light and dark. *Done 2026-12-14: [design/MacViews.html](../../../xxplorer/design/MacViews.html).* | Boards sit in `design/` beside `Mac.dc.html`, and the decisions are in `plan.md` §11. |
| MAC-A2 ✅ | P1 | L | **Unified toolbar and full-height sidebar.** Traffic lights over the sidebar, and the header as the toolbar. Drag, double-click, full screen, tiling and the system's title-bar double-click setting all work. *Done 2026-12-14, see below. To check on the screen: full screen, tiling, the double-click setting.* | Matches the board. No second bar under the title. |
| MAC-A3 ✅ | P1 | M | **Complete menu bar.** All app commands in their usual Mac places: Services, Hide Others, Show All, Cut/Copy/Paste for text, Duplicate, Get Info, Quick Look, Compress, Tags, Sort By, Group, recent folders, Window list, Help search. *Done 2026-12-14, see below.* | Every palette command is in a menu. Items are disabled when they can't apply, show a tick for the current view, and say what Undo will undo. |
| MAC-A4 ✅ | P1 | M | **Full Finder key preset.** Check every binding against Finder. Not yet checked: ⌘D, ⌘⌥I, ⌘Y, ⌘⇧N, ⌘⇧G, ⌘J, ⌘E, ⌘⇧A/U/D/H/O/R, ⌘⌃N, ⌘⇧⌫, ⌥⌘W, ⌘` and the Tab key. Avoid the system's own shortcuts. *Done 2026-12-14: [docs/mac-keys.md](../../../xxplorer/docs/mac-keys.md).* | A table in `docs/` lists each Finder shortcut as same, different or not applicable. A test checks for clashes. |
| MAC-A5 ✅ | P1 | S | **Remove Linux from the UI:** About text, Plasma options, Dolphin mentions, udisks2 messages, KDE menus, Ctrl and "Properties" labels. *Done 2026-12-14, see below.* | A test searches the strings shown on macOS for Plasma, KDE, Dolphin, udisks and systemd. Shortcuts show ⌘⌥⇧⌃. |
| MAC-A6 ✅ | P1 | S | **Follow System Settings:** accent and highlight colour, light/dark/auto, sidebar icon size, scroll bars, click-to-scroll, Reduce Motion, Reduce Transparency, Increase Contrast. *Done 2026-12-14, see below. To check on the screen with an open window.* | Changing each one updates an open window. |
| MAC-A7 ✅ | P1 | S | **Trackpad:** swipe to go back and forward, pinch to zoom icons, force click for Quick Look, inertia and rubber-banding. *Done 2026-12-14, see below. How it feels is to be checked on a trackpad.* | Feels right in all three views on the built-in trackpad and a Magic Mouse. |
| MAC-A8 ✅ | P1 | S | **Dock:** a menu with New Window, recent folders and favourites. Dropping a folder on the icon opens it, and clicking with no window opens one. *Done 2026-12-14, see below. To check with the installed app.* | Works for the installed app. |
| MAC-A9 ✅ | P1 | S | **Title bar proxy icon.** ⌘-click shows the path, and the icon can be dragged. *Done 2026-12-14, see below. Dragging into Terminal is to be checked.* | Dragging it into Terminal or an open panel gives the folder. |
| MAC-A10 ✅ | P1 | M | **Real app and document icons.** Show an app's own icon, custom folder icons, and volume icons. *Done 2026-12-14, see below. `/Applications` is to be compared with Finder.* | `/Applications` shows the same icons as Finder in every view. xxplorer's own icon sets stay available. |
| MAC-A11 ✅ | P1 | S | **Text editing as on a Mac** in rename, search and location fields: ⌥-arrows, Emacs keys, accents by holding a key, IME, dictation, Edit menu commands. *Done 2026-12-14, see below. Japanese input and held keys are to be checked.* | Japanese input and press-and-hold accents work in inline rename. Rename selects the name without its extension. |
| MAC-A12 ✅ | P2 | M | **Window behaviour:** native full screen, Split View, Stage Manager, window cycling, system window restoration, and positions kept across displays. *Done 2026-12-14, see below. Spaces and a second display are to be checked.* | Reopening after a restart restores windows on the right Space. |
| MAC-A13 | P2 | M | **Materials:** vibrancy in the sidebar, and Liquid Glass on macOS 26 (**spike:** what GPUI exposes). *Spike 2026-12-14: not now ([RESULTS](../../../xxplorer/spikes/mac-materials/RESULTS.md)).* | Optional, off with Reduce Transparency, with no drop in scrolling speed. |
| MAC-A14 | P2 | M | **View options like Finder's (⌘J):** Use Stacks or group by kind, date, size or tags, icon size and spacing, and "Always open in list view". *Built 2026-12-14 except grouping by tags and icon spacing. See below.* | Grouping works in list and icon views. Our settings are stored by xxplorer, not in `.DS_Store`. |
| MAC-A15 ✅ | P2 | S | **Haptics and sounds:** the Trash and copy sounds, drop-target feedback. *Done 2026-12-14, see below. To check by ear.* | Follow the system's sound-effects setting. |
| MAC-A16 | P2 | M | **VoiceOver** reads lists, columns, the sidebar, dialogs and job progress. Full Keyboard Access works. *Script written 2026-12-14: [docs/mac-voiceover.md](../../../xxplorer/docs/mac-voiceover.md). Nobody has gone through it yet.* | A written VoiceOver script covers browse, rename, copy, trash and Quick Look. Every step is announced. |
| MAC-A17 | P2 | S | **Language and region formats:** dates, decimal sizes as Finder shows them, and right-to-left layout. *Built 2026-12-14 except right-to-left layout, which GPUI doesn't have. See below.* | Sizes match Finder to the digit for the same file. |

**MAC-A2 and A9 as built** (`xx-ui/src/mac_frame.rs`)
- The title bar is transparent and the header is the toolbar. The window buttons sit over the
  sidebar's top bar, or over the header when the sidebar is hidden.
- Empty parts of both bars move the window; a double click does what System Settings says.
- The folder's icon in the toolbar drags the folder. A right-click or ⌘-click lists those above it.
- `XXPLORER_MAC_LAYOUT=1` draws this layout in a debug build on Linux, with stand-in buttons.

**MAC-A3 and A8 as built** (`menubar.rs`)
- The menus are built from what the front window can do. A test fails if a palette command is in none.
- Undo says what it takes back, from the same journal the undo itself uses.
- No menu item has a key without a modifier (Return, Escape, letters): a menu would take it from a
  text field.
- The Dock menu has New Window, favourites and recent folders.

**MAC-A4 and A5 as built** (`keymap.rs`, `words.rs`)
- `docs/mac-keys.md` is read by a test, so the table can't fall behind the keys. Another looks for clashes.
- The command palette moved to ⇧⌘K, the inspector to ⇧⌘P, disk usage to ⌥⌘U and Search Below to
  ⌥⌘F, as Finder uses their old keys.
- A test reads the sources for Plasma, KDE, Dolphin, udisks, systemd and Ctrl in anything the Mac shows.

**MAC-A6 as built** (`xx-sys/src/appearance.rs`, `plasma.rs`)
- Read at start and again on each of macOS's notifications. Increase Contrast picks the
  high-contrast theme when the theme is System.

**MAC-A7 as built** (`shell/gestures.rs`)
- Two fingers sideways go back or forward when they lift after 110 points. An arrow follows them.
  It follows "Swipe between pages", and gives way where columns themselves scroll sideways.
- A pinch changes the icon size by steps, and zooms in Quick Look. A force click opens Quick Look.

**MAC-A10 as built** (`mac_icons.rs`, `xx-sys/src/icons.rs`)
- Apps, bundles, drives and folders with a pasted icon show theirs in every icon style. The System
  style, called macOS there, has every icon from macOS. A thread of its own draws them once each.
- Folders on a share aren't asked for an icon of their own outside the System style.

**MAC-A11 as built** (`text_keys.rs`)
- All text fields: ⌥ and ⌘ with arrows, ⇧ to select, deleting by word and line, and ⌃A E B F D H K Y T.
  One emoji, or a letter and its accent, counts as one character.
- **Fixed on the way:** ⌘⌫ while renaming moved the file to the Trash. It now deletes text.

**MAC-A12 as built** (`session.rs`)
- **Fixed on the way:** positions were kept per display but not which display, so a window on a
  second one came back on the main one. If the display is gone, the window moves to where it fits.
- macOS's own window state is kept when the app quits, so that windows return to their Space.

**MAC-A14 as built** (`xx-core/src/group.rs`, `Lines` in `shell/views.rs`)
- Group by kind, date or size in lists and icons, on Linux too; off unless chosen, and kept per folder.
  Groups keep their own order and the sort applies inside each. Arrows and the rubber band cross headings.
- ⌘J opens the view options as a menu. "Use these settings for all folders" is "Always open in list view".

**MAC-A15 as built** (`xx-sys/src/feedback.rs`)
- Finder's own sounds for moving to the Trash and emptying it, played through the service that
  follows the sound-effects setting. The trackpad taps when a dragged item reaches a target.

**MAC-A17 as built** (`finder_size` in `entry.rs`, `dates.rs`)
- Sizes are checked against Foundation's own formatter for 20,000 sizes, from a byte to petabytes.
- Dates follow Language & Region. Before, an app opened from the Dock always showed the fallback
  format with a 24-hour clock.

### S — Finder features people expect

| ID | Pri | Size | Story | Done when |
|---|---|---|---|---|
| MAC-S1 | P1 | M | **Finder tags.** Read and write names and colours through `NSURL`. Show coloured dots, the Tags sidebar section, and Finder's own tag names and order (**spike:** there is no public list). *Built 2026-12-14.* | Tags set in either app show in the other, including the colour. Existing `user.xdg.tags` are migrated once, with the user's agreement. |
| MAC-S2 | P1 | M | **Open With.** Apps from Launch Services with icons and versions, the default first, Other…, "Always open with", and Change All for a type. *Built 2026-12-14.* | The list and default match Finder for ten common types. The change applies in Finder too. |
| MAC-S3 | P1 | M | **Get Info (⌘I)** in place of Properties: Kind, Where, dates, tags, comments, Name & Extension, Open With, Sharing & Permissions, Locked, Stationery. Also the inspector for a whole selection (⌘⌥I). *Built 2026-12-14.* | Covers every section Finder has. Comments set here show in Finder (**spike:** Finder may have to write them). |
| MAC-S4 | P1 | S | **Permissions the Mac way:** Read & Write, Read only and so on, ACL entries, and "Apply to enclosed items". The doctor explains ACLs and flags. *Built 2026-12-14.* | ACLs can be viewed, added and removed. Recursive changes keep the ACLs they weren't asked to change. |
| MAC-S5 | P1 | M | **Favourites in the sidebar:** Applications, Desktop, Documents, Downloads, AirDrop, iCloud and Recents. Drag to add and reorder. Import Finder's list once (**spike**). *Built 2026-12-14.* | A new user sees a Finder-like sidebar with nothing missing, not a list of Linux places. |
| MAC-S6 | P1 | M | **Share menu:** AirDrop, Mail, Messages, Notes and share extensions, from the toolbar, context menu and File menu. *Built 2026-12-14. AirDrop to a phone not tried yet.* | A file sent by AirDrop arrives on an iPhone. |
| MAC-S7 | P1 | M | **Services and Quick Actions** for the selected files, in the menu bar and context menu. *Built 2026-12-14. No service has been run on the screen yet.* | A custom Automator service and "New Terminal at Folder" run on a selection. |
| MAC-S8 | P1 | S | **Applications folder:** drag an app in from a disk image, and offer to replace or keep both versions. *Built 2026-12-14. Admin rights are left to MAC-P5.* | Installing by drag works, keeps the app's signature valid, and asks for admin rights when needed (MAC-P5). |
| MAC-S9 | P1 | S | **Recents** from Spotlight's last-used date, and recent folders. Add opened items to the system's recent list. *Built 2026-12-14.* | Files opened in other apps show in Recents. |
| MAC-S10 | P2 | M | **Shortcuts and AppleScript.** Run a shortcut on the selection, offer xxplorer actions to the Shortcuts app, and a small scripting dictionary (selection, current folder, reveal). *Built 2026-12-14. By AppleScript, which Shortcuts can run; no actions of its own there.* | A shortcut can read the selection and open a folder in xxplorer. |
| MAC-S11 | P2 | S | **Rotate, Markup and Create PDF** in the context menu. *Built 2026-12-14.* | A JPEG rotates without losing quality. Several images become one PDF in the order shown. |
| MAC-S12 | P2 | S | **Copy as path, "Copy as file URL", and paste an image or text as a new file.** *Built 2026-12-14. Universal Clipboard not tried yet.* | Works with screenshots and Universal Clipboard. |
| MAC-S13 | P2 | S | **New Folder with Selection** (⌘⌃N), and Finder-style batch rename (replace, add text, format). *Built 2026-12-14.* | One undo step reverts either. |
| MAC-S14 | P2 | S | **Terminal choice:** Terminal, iTerm, Ghostty, Warp and others, found automatically. *Built 2026-12-14; tabs in Terminal and iTerm only.* | "Open in terminal" uses the chosen app, and can open a tab where the app allows it. |
| MAC-S15 | P2 | M | **App details:** version, architecture, signature and notarisation status, size with related files, and an uninstall that lists leftovers before trashing them. *Built 2026-12-14.* | Nothing is deleted without being listed. Everything goes to the Trash. |
| MAC-S16 | P3 | M | **Import from iPhone or iPad:** take a photo or scan into this folder (**spike**: needs the system menu). *Spike done 2026-12-14, not built: [RESULTS.md](../../../xxplorer/spikes/mac-import/RESULTS.md).* | A scan lands in the current folder. |

Built 2026-12-14. None of it has been seen on the Mac's screen yet, only tested without one.

**MAC-S1 as built** (`xx-core/src/tags.rs`, `tags/finder.rs`, `xx-sys/src/{spotlight,tags}.rs`)
- Tags are written as Finder's own attribute plus the old label colour, not through `NSURL`: that
  needs no main thread and leaves the other Finder flags alone.
- There is no public list of tags, so the sidebar shows Finder's favourites, then the tags
  Spotlight knows.

**MAC-S2 as built** (`xx-sys/src/openers.rs`)
- Launch Services gives the apps, the default and the icons. "Always" and Change All set the
  system's own default.

**MAC-S3 and S4 as built** (`shell/properties/get_info.rs`, `xx-sys/src/get_info.rs`,
`xx-ops/src/native/rules.rs`)
- Comments go through Finder, as it keeps them in its own database. macOS asks once for permission.
- Read & Write and so on keep the execute bit: programs stay runnable and folders usable. "Show each
  permission" has the rest. The doctor names access rules that refuse something.

**MAC-S5 as built** (`xx-sys/src/finder_sidebar.rs`, `shell/sidebar.rs`)
- Finder's favourites are read once, when there is no places file yet. "Add Finder's Favorites" in
  the section's menu does it again. The call is deprecated but there is no other.

**MAC-S6 and S7 as built** (`shell/share.rs`, `xx-sys/src/services.rs`, `shell/mac_services.rs`)
- Services come from the system's list, without the ones the user turned off. A selection of more
  than 1,000 isn't offered to them.

**MAC-S8 as built** (`operations.rs`, `shell/file_ops.rs`)
- An app or other package is never merged with one of the same name: Replace puts the old one in the
  Trash first. An open app isn't replaced. Undo takes two steps, the copy and then the old app.

**MAC-S9 as built** (`recents.rs`): Spotlight's last-used date, over 90 days.

**MAC-S10 as built** (`xx-sys/src/scripting.rs`, `assets/macos/xxplorer.sdef`)
- `selected files`, `current folder` and `reveal`. The Shortcuts app reaches them with "Run
  AppleScript". Actions of our own there need App Intents, so Swift in the bundle.

**MAC-S11 as built** (`xx-sys/src/pictures.rs`, `shell/pictures.rs`, in Quick Actions)
- Rotating changes only the mark that says which way is up. A test checks that the picture data in a
  JPEG stays the same to the byte. Markup opens Preview.

**MAC-S12 and S13 as built** (`clipboard_macos.rs`, `xx-core/src/rename/batch.rs`,
`shell/batch_rename.rs`): Undo of New Folder with Selection also removes the folder if it is empty.

**MAC-S14 as built**: Settings lists only installed terminals. "Open in a Terminal Tab" uses the
app's own service, which only Terminal and iTerm have.

**MAC-S15 as built** (`xx-sys/src/app_info.rs`, `shell/uninstall.rs`)
- Get Info has version, processors, signer, Apple's check and related files.
- Related means named exactly after the app or its identifier, in the user's Library. Things in
  `/Library`, and anything with a looser match, are not listed and stay.
- Apple's own apps and apps that are open can't be uninstalled. One Undo brings everything back.

### Q — Quick Look, previews and thumbnails

| ID | Pri | Size | Story | Done when |
|---|---|---|---|---|
| MAC-Q1 | P1 | M | **Thumbnails from Quick Look** for anything macOS can draw: PDF, video, HEIC, RAW, Office, iWork, fonts, 3D, and third-party generators. *Built 2026-12-14. Scrolling not watched on the screen yet.* | Those types show thumbnails without Homebrew. Scrolling a folder of 5,000 photos stays smooth. The dataless rule (MAC-C1) holds. |
| MAC-Q2 | P1 | M | **Quick Look for every type macOS supports** (D5), with video and audio playback. *Built 2026-12-14. Not seen on the screen yet.* | Space on a Keynote, HEIC, PDF or MP4 file shows it. Arrow keys move through the selection. |
| MAC-Q3 | P1 | S | **Types from `UTType`** on top of the built-in table, with the system's kind names. *Built 2026-12-14.* | Types registered by installed apps get the right kind and icon. The Kind column matches Finder. |
| MAC-Q4 | P1 | S | **Media columns and inspector from Spotlight or ImageIO** instead of `ffprobe` and `pdfinfo`. *Built 2026-12-14.* | Dimensions, length, camera and page count show on a Mac without Homebrew. |
| MAC-Q5 | P2 | M | **Gallery view (⌘4):** large preview with a filmstrip and an actions bar. Shares code with backlog v2's large preview. *Restored 2026-12-14 from the old repository, with the strip on the right as the owner wants it.* *Actions bar 2026-12-14; not seen on the screen yet, and no RAW photo was at hand.* | Feels instant with RAW and HEIC photos. |
| MAC-Q6 | P2 | S | **Live Photos and paired files:** treat a HEIC and its MOV, or a RAW and its JPEG, as a pair if the user wants. *Built 2026-12-14, off by default. The list still shows both files.* | Moving one offers to move the other. |
| MAC-Q7 | P3 | M | **Text in images:** select and copy it in Quick Look, using Vision on the device. *Built 2026-12-14. Selecting with the mouse not tried yet.* | Copying text from a screenshot works offline. |

**MAC-Q1 as built** (`xx-sys/src/quick_look.rs`, `xx-ui/src/thumbnails.rs`)
- Quick Look draws first, our helper what it can't (Matroska, say). Text files keep their icons.
- Thumbnails are in `Caches/xxplorer/thumbnails`, pruned to 750 MB when they pass 1 GB. The old
  `Caches/thumbnails` is left alone.
- **Measured,** 8 at a time: 400 JPEGs of 845 KB in 2.8 s; 400 HEICs of 4032 pixels without a
  thumbnail inside in 12 s. A large picture for the gallery takes 0.12 s from such a HEIC.

**MAC-Q2 as built** (`xx-sys/src/quick_look_view.rs`, `shell/native_look.rs`)
- What each side draws, and why: [RESULTS](../../../xxplorer/spikes/mac-quick-look/RESULTS.md).
- Settings ▸ Previews has "Use Apple’s Quick Look", off at first. Apple's panel follows the
  selection, and with several files its arrows go through them.

**MAC-Q3 as built** (`xx-desktop/src/uti.rs`): our table knows a type first, then macOS is asked.
The Kind column says what Finder says, except where that is only "Document". What is a package is
asked too.

**MAC-Q4 as built** (`xx-sys/src/media.rs`): AVFoundation for videos and sounds, ImageIO for
photos, PDFKit for PDFs, Spotlight for Office and iWork. `ffprobe` is still asked about videos
macOS can't play.

**MAC-Q5 as built** (`shell/gallery_view.rs`, `shell/pictures.rs`): Quick Look, Share, Rotate
Left, Markup and Create PDF under the name, where they work. The large pictures of the next two
items and the one before are made ahead. Until one is ready, the strip's small one stands in.

**MAC-Q6 as built** (`xx-core/src/pairs.rs`, `shell/pairs.rs`)
- Same folder and same name but the extension: a photo with a MOV, or with a RAW.
- Settings ▸ View ▸ "Keep pairs together". Then moving or trashing one half asks, with "Take it
  along" ticked. This covers drops, paste, the other pane, New Folder with Selection and the Trash.
- Copying, renaming and deleting permanently don't ask.

**MAC-Q7 as built** (`xx-sys/src/image_text.rs`, `shell/image_text.rs`)
- A picture that stays in Quick Look for a moment is read by Vision on this Mac. If a see-through
  one gives no text, it is read again on white, because Vision puts it on black.
- Drag over the text, or double-click a word, then ⌘C. ⌘A selects all, and "Copy Text" in the
  header copies it all. With no text selected, ⌘C copies the file.
- Selection goes by word. Chinese and Japanese lines have no spaces, so there it goes by line.

### X — Search

| ID | Pri | Size | Story | Done when |
|---|---|---|---|---|
| MAC-X1 | P1 | M | **Spotlight backend** in `xx-search`, next to Baloo and plocate. It answers names, content, kind, dates and tags, and falls back to walking where Spotlight isn't indexing. *Built 2026-12-14, see below.* | Searching the home folder shows first results in under 200 ms. The view says which results came from the index. Hidden and excluded places are still covered by a walk. |
| MAC-X2 | P1 | S | **Finder-style search:** This Mac or the current folder, and tokens for kind, tag and date. *Built 2026-12-14. Not seen on the screen yet.* | The query language and the tokens give the same results. |
| MAC-X3 | P2 | M | **Smart Folders.** Open Finder's `.savedSearch` files and save ours in that format where possible. *Built 2026-12-14. Not tried with a Smart Folder made in Finder.* | A Smart Folder from Finder opens with the same results. Rules we can't express are named. |
| MAC-X4 | P2 | S | **Spotlight comments and metadata** as search terms. *Built 2026-12-14.* | `camera:`, `author:` and `comment:` work from the index. |

As built:

- **Spotlight (X1)** is a backend in `xx-search` next to Baloo and plocate. It goes through the
  MDQuery API in `xx-sys` (`spotlight::stream`), not `mdfind`: `mdfind` prints nothing until the
  whole search is done (0.6–7 s), while the API gives a first batch in 125–190 ms. Results
  stream in batches.
- Spotlight answers when it indexes the folder (`spotlight::knows`: Spotlight has a display
  name for it). Otherwise, and when hidden files are shown, or for queries it can't say
  (`-content:`, `path:`, a name pattern that doesn't start at a word), the search walks. The
  status bar says which: "from the Spotlight index" or "walked: …" with the reason.
- Settings › General › Search index on a Mac: Automatic (Spotlight where it indexes, else a
  walk), Spotlight, or A live search.
- Names go to Spotlight as word starts (`kMDItemFSName == "w*"cdw`). It finds `Q3-report.pdf`
  for "report" but not `myreport.pdf`; a walk finds both. Every result is checked against the
  query before it shows, except content and metadata, where Spotlight is trusted.
- Measured on the MacBook (home folder, 2026-12-14): "report" first results in 175–190 ms
  (3,516 found in 1.7 s); `ext:pdf` 181 ms; `content:invoice` 174 ms; `kind:image
  modified:<7d` 470 ms. This Mac, "report": 36 ms.
- **This Mac or the folder (X2):** on a Mac a bar sits above search results: "Search: This Mac |
  “folder”", then Kind, Tag and Date menus, then Save. This Mac uses Spotlight on every indexed
  volume; where Spotlight can't answer, it says why instead of walking the disk. The choice
  holds for the next search. The menus write the same terms the field takes (`kind:image`,
  `tag:"To do"`, `modified:this-week`) and replace a term of their own key; a typed `-kind:`
  stays. A test checks that picking and typing give the same results.
- **Smart Folders (X3):** Finder's are listed under Searches in the sidebar
  (`~/Library/Saved Searches`), and a `.savedSearch` file opens as a search wherever it is. One
  from Finder runs its own Spotlight query in its own scopes, so the results are Finder's
  (checked: 42,318 files, the same as `mdfind`). The field shows as much of the query as our
  terms can say. The status bar names the rest, such as alternatives (`||`) and attributes we
  have no term for. "User files only" leaves out system files, as Finder does.
- Saving a search on a Mac also writes a Smart Folder Finder opens, when every term has a
  Spotlight equivalent. Otherwise it is saved in xxplorer only, and the notice says why. The
  file carries the query as Finder's "Raw query" row, plus our text (`XxplorerQuery`), so
  xxplorer reopens it exactly as typed. A search saved from This Mac is a whole-Mac Smart
  Folder.
- **Metadata terms (X4):** `comment:`, `author:` and `camera:` (`kMDItemFinderComment`,
  `kMDItemAuthors`, `kMDItemAcquisitionMake`/`Model`). On Linux, `comment:` reads
  `user.xdg.comment`, and the other two match nothing.
- Not checked: the bar and menus on the screen; a Smart Folder made in Finder itself (none
  exist on the MacBook, and making one needs Finder's window); the Mac's volumes besides the
  internal disk.

### D — Disks, images and Time Machine

External drives are done (MAC-E1). Epic D was built 2026-12-15; see "As built" below the
table. Disk Imager still has no UI on any platform ([plan-imager.md](../../../xxplorer/plan-imager.md)).

| ID | Pri | Size | Story | Done when |
|---|---|---|---|---|
| MAC-D1 | P1 | M | **Disk Arbitration:** live mount and unmount events, whole-disk eject, names, icons and kinds. **Done as MAC-E1,** except icons and kinds (MAC-E3). | Ejecting a two-partition USB drive ejects both and says it's safe to remove. A busy disk names the app using it. Nothing polls. |
| MAC-D2 | P1 | S | **Disk images:** open DMG, ISO and sparse bundles, show them under Locations, eject them. *Built 2026-12-15. When hdiutil doesn't ask for a password itself (it can't over ssh), xxplorer asks; see below.* | Double-clicking a DMG mounts it and shows its window. Passwords use the system dialog. |
| MAC-D3 | P1 | S | **Locations section:** computer name, startup disk, external disks, images and servers, each with an eject button and free space. *Built 2026-12-15. Not seen on the screen yet.* | Matches Finder's section and can hide items in Settings. |
| MAC-D4 | P2 | M | **Encrypted volumes:** unlock APFS and Core Storage disks, with the Keychain. **APFS done in MAC-E1,** without the Keychain. *Keychain built 2026-12-15. Core Storage left out: macOS 26 can no longer make it, so there is nothing to test with.* | The password goes through stdin or an API, never an argument. |
| MAC-D5 | P2 | L | **Format** for APFS, exFAT, FAT32 and Mac OS Extended. Fill the safety snapshot from `diskutil` plists and recheck identity before erasing. *Built 2026-12-15, tested on disk images (every format, whole drive and volume); not yet on a real stick.* | The boot disk, its container, Time Machine disks and internal disks are refused. Each format is tested on a spare stick, whole drive and single volume. |
| MAC-D6 | P2 | L | **Disk Imager** on `/dev/rdisk`, with rights through `authopen` (**spike**). *Engine side built 2026-12-15 and tested on a disk image; authopen not tried; no Flash view on any platform.* | An ISO is written and verified on a USB stick. The same refusals as MAC-D5 apply. |
| MAC-D7 | P2 | M | **Make disk images** from a folder: compressed, encrypted or sparse. *Built 2026-12-15. Images open with hdiutil; not opened in Finder (no Finder windows over ssh).* | The image opens in Finder. |
| MAC-D8 | P2 | M | **Disk Usage on APFS.** Count `/System/Volumes/Data` once (**measured:** `/Users` and `/System/Volumes/Data/Users` are the same folder), mark clones, snapshots, purgeable and dataless space, and refuse to clean protected folders. *Built 2026-12-15. The 2 % check on `/` isn't done: over ssh 755 folders can't be read; see below.* | The total for `/` is within 2 % of `diskutil`'s used space, with the difference explained in the view. |
| MAC-D9 | P2 | S | **Mac clean-up rules:** Xcode DerivedData and old simulators, iOS backups, Homebrew and app caches, old DMGs in Downloads. *Built 2026-12-15.* | Sizes are shown first, nothing is preselected that can't be rebuilt, and items go to the Trash. |
| MAC-D10 | P2 | M | **Time Machine:** see backup disks and local snapshots, and browse older versions of a folder to restore from (**spike:** mounting snapshots). *Built 2026-12-15 without a backup disk to try it on.* | An item can be restored from a snapshot without opening Time Machine. |
| MAC-D11 | P3 | S | **Drive health** through `diskutil` and SMART where the drive reports it. *Built 2026-12-15.* | The Drive tab hides what the Mac can't read. |

As built (2026-12-15):

- **Disk images (D2):** opening a `.dmg`, `.iso`, `.cdr`, `.img`, `.sparseimage` or
  `.sparsebundle` attaches it with `hdiutil attach -plist` and opens its first folder (others in
  background tabs). Opening one that is already attached goes to its folders again. An
  encrypted image that hdiutil doesn't prompt for (it fails at once without a desktop session)
  asks for the password in xxplorer, which goes to `hdiutil -stdinpass`, never an argument.
  Images are disks of the image driver (`/IOHDIXController/` in the device path). They sit under
  Locations; ejecting one says "was ejected", with no "safe to remove" notice.
- **Locations (D3):** on a Mac the sidebar's Locations starts with the computer, by its name
  ("sanjee’s MacBook Pro", from `scutil --get ComputerName`), then the startup disk, internal
  and external disks, disk images and servers, in Finder's order. Places has no "My Computer"
  row on a Mac. Settings › General › Locations hides each kind
  (`[sidebar]` computer, hard_disks, external_disks, disk_images, servers).
- **Keychain (D4):** unlocking an APFS volume has "Remember this password in my keychain". The
  password is saved as a generic password ("XXplorer: encrypted volume", account the volume's
  UUID). Next time the volume unlocks with it, and a saved password that no longer works is
  forgotten and asked for. Tested with a keychain file of the test's own, not the login
  keychain (locked over ssh).
- **Format (D5):** the dialog reads `diskutil list`, `apfs list` and `info` plists, `hdiutil
  info` and `tmutil destinationinfo`, and applies the Linux rules: removable drives only, never
  the startup disk (a volume under `/System/Volumes`) or a Time Machine disk (role Backup, a
  destination, or a `Backups.backupdb` folder), disk images only in
  `XXPLORER_FORMAT_ALLOW_LOOP`. A drive is known by its partitions' UUIDs, so another stick in
  the same port doesn't pass for it. APFS, exFAT, FAT32 and Mac OS Extended (JHFS+), whole drive
  (`eraseDisk`, GPT for APFS and HFS+, MBR for the others) or one volume (`eraseVolume`; an APFS
  container's partition goes through `apfs deleteContainer`, which `eraseVolume` asks for).
  APFS isn't offered on one volume of an MBR drive (measured: "Couldn't modify partition map").
  "Format…" is in a removable drive's menu and in My Computer's. Tested on disk images, every
  format, whole drive and volume (`diskutil::tests::formats_disk_images`).
- **Disk Imager (D6):** the engine side only (no Flash view on any platform yet): targets from
  the same diskutil snapshot with the same refusals, and `/dev/rdiskN` opened directly when the
  user owns it, else through `authopen`. Writing and verifying an ISO to a disk image's raw
  device passes. See `spikes/mac-imager/RESULTS.md`.
- **New Disk Image (D7):** a folder's menu has "New Disk Image…" with compressed (UDZO),
  read-only, read/write, sparse bundle and DVD/CD master; optionally AES-128 or AES-256 with a
  password (by stdin). It runs as a job card with progress and Cancel, writes beside the
  folder under a hidden partial name, and names the image when it's done. All five formats,
  encryption and cancel are tested.
- **Disk Usage on APFS (D8):** volumes of one APFS container are one filesystem, so a scan of
  `/` goes through the firmlinks into the data volume. Folders that are firmlinked to `/`
  (`/usr/share/firmlinks`) are skipped at `/System/Volumes/Data`, so each byte counts once.
  Clones: whole copies (`cp -c`) share a clone id, and the first one found counts the blocks;
  a changed clone counts only its own blocks. Files of 1 MiB or more are asked
  (`getattrlistat`). Measured on a test volume with clones: the scan counted 4 KiB more than
  the files added to the volume. iCloud files with no local data are marked. The status bar shows "N used on disk";
  clicking it says where the rest is: other volumes, snapshots and metadata, unreadable
  folders, purgeable space, clones and cloud-only files. Folder sizes elsewhere (Properties,
  `xx_du::total_size`) still count each clone in full. Disk Usage refuses to trash or delete
  macOS's own folders, the top-level folders, the home folder, `~/Library` and the app-data
  folders in it, and anything SIP protects, with the reason. Measured on `/` over ssh (2026-12-15): 81.9 million items in 18.6
  minutes (release build), 1.93 TB counted of the 2.59 TB the container uses, 7,033 clones, 18
  firmlinked folders skipped. **The 2 % check isn't met yet:** without Full Disk Access, 755
  folders can't be read, among them `~/Documents`, `~/Downloads`, the Trash and many caches, so
  the gap can't be told apart. It needs a run from the app with Full Disk Access
  (`cargo test --release -p xx-du --test scan a_whole_mac_volume -- --ignored --nocapture` from
  a terminal that has it).
- **Clean-up rules (D9):** on a Mac, Clean up also finds Xcode device support, simulator caches,
  the simulators themselves (`xcrun simctl delete unavailable`), iPhone and iPad backups,
  Homebrew's downloads (`brew cleanup`), other apps' caches in `~/Library/Caches` (not Apple's)
  and disk images left in Downloads for more than 30 days. Rows that won't come back by
  themselves say "can't be rebuilt". Nothing is preselected, sizes come first, and acting on a
  row moves it to the Trash.
- **Time Machine (D10):** with a backup disk connected, an item's menu has "Older Versions",
  one entry per backup that has it, newest first; picking one shows the copy in its backup
  folder. An item inside a backup has "Restore from DATE", which runs `tmutil restore` to its
  old place, or beside it as "name (restored DATE)" when that is taken. See
  `spikes/mac-time-machine/RESULTS.md`.
- **Drive health (D11):** the Drive tab reads `diskutil info`'s SMART status and the NVMe
  health log macOS passes on (temperature, power-on hours, wear, media errors, spare). There is
  no scrub or trim section on a Mac. A volume whose drive reports nothing (USB sticks, images)
  has no Drive tab. Checked on the MacBook's SSD: Good.
- Not checked: any of it on the screen; a real USB stick (Format, Imager, Locations); authopen;
  the system's password dialog for images; Finder opening the made images; a Time Machine
  disk; Core Storage.

### E — External drives, cameras and other devices

Anything you plug in should show up in the sidebar by itself, say what it is, and be safe to unplug.
Drives work today. Cameras, phones and players that aren't drives don't appear at all. On Linux,
drives go through udisks2 and phones are planned in [docs/phone-backlog.md](phone-backlog.md).
The sidebar rows and the import window should be shared.

| ID | Pri | Size | Story | Done when |
|---|---|---|---|---|
| MAC-E1 | P1 | M | **External drives:** show up at once, open, rename, unlock and eject. Covers MAC-D1 and the first half of MAC-D4. **Done, not yet tried with a real stick.** | Both stories' checks pass with a stick, an SSD and an SD card. |
| MAC-E2 | P1 | S | **Unplugged without ejecting:** a tab inside says which drive is gone, a running copy stops and can be retried, and a half-written file isn't left looking whole. | Pull a stick out during a copy in each direction, plug it back in, and retry: nothing is missing and nothing is damaged. |
| MAC-E3 | P1 | S | **Drive names and icons:** stick, SSD, SD card, disc, disk image or Time Machine disk, with the drive's own icon if it has one. Two drives with one name can be told apart. | Each kind is recognisable without opening it. An image says "ejected", not "safe to remove". |
| MAC-E4 | P2 | M | **Camera cards:** an SD card with a `DCIM` folder offers Import: choose a folder, name by date, skip photos already imported, and eject afterwards. | Importing the same card twice copies only new photos. Pairs (RAW and JPEG, HEIC and MOV) stay together. Every copy is checked before anything is deleted from the card, and only if you asked for that. |
| MAC-E5 | P2 | L | **Cameras on a cable** (PTP) through ImageCaptureCore (**spike:** access prompt, speed with thousands of photos, whether the Photos app takes the camera first). | The camera is in the sidebar, shows thumbnails, and imports like MAC-E4. |
| MAC-E6 | P2 | — | **iPhone and iPad:** MAC-H6 and MAC-S16, built on MAC-E5. | See those stories. |
| MAC-E7 | P3 | L | **Android phones and players** (MTP). macOS has no support for it, so this needs a USB library inside the app (**spike:** `nusb` with our own MTP code, or libmtp). | Browse, copy both ways and rename on two phones from different makers. Pulling the cable ends the copy with a clear message. |
| MAC-E8 | P3 | M | **When a device is plugged in:** for each device, do nothing, open it, or start an import. | The choice is remembered for that device and can be changed in Settings. Default: do nothing. |
| MAC-E9 | P3 | S | **Drives macOS can't write or read:** NTFS is read-only, and ext4 and LUKS can't be opened. | NTFS says it is read-only before a copy is tried. An unreadable drive is listed with the reason, and can still be ejected. |

Formatting is MAC-D5, disk images MAC-D2, the Locations section MAC-D3, exFAT conversions MAC-F14.

**MAC-E1 as built** (`xx-sys/src/drives.rs`, shared with Linux; rows in `shell/devices.rs`)
- Disk Arbitration lists the disks and reports changes. Changes made from other apps show too. Free
  space is still read again every 10 seconds, because nothing reports that.
- `diskutil` mounts, renames, unlocks and ejects, without an administrator. It was chosen over the
  Disk Arbitration calls because it names the program that refuses.
- Eject takes every volume on the drive. Tabs inside any of them move out first, and a job running
  on any of them is asked about.
- Drives that aren't mounted stay in the list: a click mounts them, or asks for the password if
  they're encrypted. The password goes over stdin.
- Hidden: EFI and the system's own partitions, Xcode's simulators, and unmounted internal volumes.
- Rename works for APFS, Mac OS Extended, exFAT and FAT32. Format… is offered since MAC-D5. Hide
  isn't: macOS reuses names like `disk4s1` for the next drive.
- The test makes its own disk image with two volumes, one encrypted, and takes it through rename,
  busy, lock, wrong password, unlock and eject:
  `cargo test -p xx-sys --lib a_real_drive -- --ignored`.
- Passwords saved in the Keychain came with MAC-D4.

**MAC-E2, E3, E4 and E9 as built (2026-12-15)**; the decisions are in `plan.md` §11 of that date.
- E3: `Volume.media` (`xx-sys/src/mounts.rs`) gives each drive a kind, icon and word; Time Machine
  disks are marked in `xx-ui/src/volumes.rs`. Check: `cargo run -p xx-sys --example volumes`.
- E2: `cargo test -p xx-ops --test pulled_drive -- --ignored --test-threads 1` on a Mac.
- E4: the engine is `xx-ops/src/import.rs`, the dialog `xx-ui/src/shell/photo_import.rs`, the
  check `scripts/e2e/e4-photo-import.sh`.
- E9: `xx_ui::volumes::read_only_reason`, and `xx_sys::drives::unreadable` for Linux drives.
- Not tried: any of it with a real stick, card, disc or backup disk, or on the Mac's screen.

### N — Network

| ID | Pri | Size | Story | Done when |
|---|---|---|---|---|
| MAC-N1 | P1 | M | **Test SMB and NFS against real servers:** sign-in, guest, share list, dropped connection, sleep and wake. | The share backlog's checks pass from the Mac against the owner's NAS. A dead server never freezes the window. |
| MAC-N2 | P1 | M | **Bonjour:** nearby Macs and NAS boxes in the sidebar's Network section. | Machines Finder shows appear within five seconds. |
| MAC-N3 | P1 | S | **Wake and network changes** through GPUI's wake event, where Linux uses logind. | After sleep, mounted shares reconnect or show as offline within a few seconds. |
| MAC-N4 | P1 | S | **Keychain** for passwords xxplorer itself asks for. | Nothing is stored in a file. Deleting the Keychain entry causes a new prompt. |
| MAC-N5 | P2 | L | **SFTP** (D7), using the existing SFTP client, `~/.ssh/config`, `known_hosts` and the SSH agent. | An SFTP server opens like a folder and works in other apps, with no kernel extension. "Connect via SFTP…", hidden on the Mac until now, is back in the menus. |
| MAC-N6 | P2 | S | **WebDAV and AFP** through NetFS, and **Share Screen** for Macs that offer it. | `https://` and `afp://` addresses connect. Screen sharing opens the system app or `xv`. |
| MAC-N7 | P2 | S | **Reconnect at login** for chosen servers. | Works without a visible window for each one. |

### H — System integration

| ID | Pri | Size | Story | Done when |
|---|---|---|---|---|
| MAC-H1 | P1 | M | **Be the default file browser.** Handle folders, and "Show in Finder" from other apps (**spike:** the `NSFileViewer` preference and Apple events). Offer it in Settings, with an undo. | "Show in Finder" in a browser selects the file in xxplorer. Turning the setting off restores Finder. |
| MAC-H2 | P1 | S | **Notifications** for finished and failed jobs, through GPUI's API, with Show and Undo buttons. | They appear only when xxplorer isn't in front, and follow Focus. |
| MAC-H3 | P1 | S | **Dock progress and badge** for running jobs, and Finder-style progress on the file itself (`NSProgress`). | A long copy shows on the Dock icon. Another app's download shows progress in xxplorer. |
| MAC-H4 | P1 | S | **Stay awake** during copies and conversions, and tell App Nap that a job is running. | `pmset -g assertions` lists xxplorer during a job and not after it. |
| MAC-H5 | P1 | S | **Quit safely.** ⌘Q, log out and restart wait for running jobs or ask. | Logging out during a copy asks first. The journal resumes it after a forced quit. |
| MAC-H6 | P2 | L | **iPhone and iPad in the sidebar:** photos through ImageCaptureCore, app files (**spike**), storage and battery. | Photos import with originals intact. Anything Apple keeps private is left to Finder, with a button to open it there. |
| MAC-H7 | P2 | M | **Finder extension:** "Open in xxplorer" in Finder's toolbar and menu. | Works from the installed app and can be turned off in System Settings. |
| MAC-H8 | P2 | M | **Open and Save helpers:** an optional way to point another app's open panel at xxplorer's current folder. | Needs Accessibility permission, is off by default, and works in three common apps. |
| MAC-H9 | P2 | S | **Command-line tools:** install `xxplorer` and `xxdu` into the PATH from Settings. `xxplorer PATH` uses the running app. | A second launch from Terminal doesn't start another copy of the app. |
| MAC-H10 | P3 | M | **Widgets or a menu bar item** for jobs, recent folders and free space. | Off by default. |

### P — Permissions, packaging and updates

Today the app is ad-hoc signed, so macOS treats every rebuild as a new app and may ask for
permissions again.

| ID | Pri | Size | Story | Done when |
|---|---|---|---|---|
| MAC-P1 | P0 | S | **A stable signature for development builds,** from a local signing identity if there is one. | Permissions granted once survive a rebuild. |
| MAC-P2 | P1 | M | **Full Disk Access, explained.** A first-run page says what works without it (**measured:** `~/.Trash` and `~/Library/Mail` are refused), opens the right Settings page, and notices when it's granted. | Without access, a folder shows "Allow access…", not an empty list. xxplorer is usable if the user says no. |
| MAC-P3 | P1 | S | **Purpose texts** in `Info.plist` for Desktop, Documents, Downloads, removable and network volumes, and Apple events. | Each prompt says why, and appears only when the folder is opened. |
| MAC-P4 | P1 | M | **Developer ID, hardened runtime, notarisation and DMG.** | A downloaded DMG opens on a clean Mac without a warning. The thumbnail helper and bundled libraries are signed too. |
| MAC-P5 | P2 | L | **Admin rights** (D11) for protected folders, ownership changes and installing apps. | The helper checks who is calling and what for. Every operation is logged and undoable where Linux's would be. |
| MAC-P6 | P1 | S | **Mac folders.** Move `user-places.xbel`, `Trash` and `thumbnails` into xxplorer's own folders. Stop writing `mimeapps.list`. | Nothing is written outside `Application Support/xxplorer`, `Caches/xxplorer` and `Logs/xxplorer`. Existing files are moved once. |
| MAC-P7 | P1 | S | **Install and replace script:** build, replace the installed app safely, keep the old one until the new one starts. | One command updates `~/Applications`. The bundle script no longer needs a manual delete first. |
| MAC-P8 | P2 | M | **Updates:** a Homebrew cask, and signed in-app updates. | An update keeps settings, permissions and running jobs safe. |
| MAC-P9 | P2 | S | **Crash reports** in `Logs/xxplorer`, with an "open folder" button. Nothing is sent. | A forced crash leaves a readable report with the version and commit. |

### Z — Archives and Convert

| ID | Pri | Size | Story | Done when |
|---|---|---|---|---|
| MAC-Z1 | P1 | M | **Bundle libarchive** (D8) and find Homebrew's `7zz` as well as `7z`. | The RAR5 test passes on a clean Mac. |
| MAC-Z2 | P1 | S | **Mac zips.** Merge `__MACOSX` and `._*` entries back into metadata when extracting. When compressing, offer "keep Mac metadata" or "clean for other systems". | A zip of an app extracts with a valid signature. A clean zip has no `._` files on Windows. |
| MAC-Z3 | P1 | S | **Keep quarantine when extracting.** Files from a downloaded archive get the archive's quarantine mark. | Gatekeeper checks an app extracted by xxplorer just as it would one extracted by Finder. |
| MAC-Z4 | P2 | S | **Apple formats:** `.aar`, `.xip`, `.pkg` contents, and `.dmg` contents without mounting if practical. | `.aar` and `.xip` extract with their signatures checked. |
| MAC-Z5 | P2 | L | **Convert without Homebrew** (D9), with VideoToolbox hardware encoding and ImageIO for HEIC, AVIF and RAW. | Common conversions work on a clean Mac. ProRes and HEVC hardware presets appear when supported. |
| MAC-Z6 | P2 | S | **HDR detection that doesn't rely on FFmpeg** (**measured:** Homebrew's 9.0.2 loses HEVC HLG and PQ tags, AVFoundation reads them). | iPhone HDR clips are labelled, and the media test passes with FFmpeg 9.0.2. |

**MAC-Z1 to Z4 and Z6 as built (2026-12-16)**; the decisions are in `plan.md` §11 of that date.
- Z1: `xxplorer/scripts/fetch-libarchive.sh`, then any Mac build; `xx-archive/build.rs` says how.
- Z2, Z3, Z4: `xx-ops/src/archive/mac.rs`; check with `cargo test -p xx-ops --test mac_archives`
  on a Mac.
- Z6: `xx-convert/src/mp4_colour.rs`; `cargo test -p xx-convert --test media hlg_clips`.
- Not tried: a Mac without Homebrew, opening a quarantined app, a signed package or a `.xip`, a
  real iPhone clip. Not done: `.dmg` contents without mounting.

**MAC-Z5 as built (2026-12-16)**: `xx-convert/src/apple.rs` and `src/bin/xx-imageio.rs`; check with
`cargo test -p xx-convert --test apple` on a Mac. The clean-Mac tests search only `/usr/bin:/bin`
(and the helper's folder); the fixtures are made with sips and Homebrew's FFmpeg.
- Photos without libvips: no WebP or JPEG XL (ImageIO doesn't write them), no lossless HEIC/AVIF,
  no colour conversion, box/percent resize, crop or sharpen, no previews; XMP is kept only as its
  IPTC fields; HDR gain maps are dropped.
- Movies without FFmpeg: MP4 and QuickTime sources only; no quality knob (avconvert presets), no
  filters, subtitles, frame-rate change, audio choices or exact sizes; H.265 no smaller than 1080
  lines, H.264 no smaller than 480; ProRes at the source's size.

**MAC-H as built (2026-12-16)**: H2 to H5 and H9 built, H7 as a Service; H1, H8 and H10 not started.
- H4 and H3: `xx-sys/src/activity.rs`; `xx-ui/src/operations/system.rs` follows the job cards.
  Check with `cargo test -p xx-sys --lib activity` (reads `pmset -g assertions`) and
  `cargo run -p xx-sys --example file_progress` (another process's download seen in a folder).
  Foundation hands a subscriber a stand-in whose `fileURL` is empty: the URL is in `userInfo`,
  and a folder must be subscribed with a directory URL. Its paths may say `/var` for
  `/private/var`, so rows match by name inside the folder shown. Foundation has no "moving" kind:
  moves report as copies, as Finder's do.
- H5: `xx-sys/src/quit.rs` adds `applicationShouldTerminate:` to GPUI's app delegate, which has
  none; `xx-ui/src/quit.rs` asks. Paused jobs don't hold up quitting.
- H2: `xx-sys/src/user_notifications.rs` and `xx-ui/src/notices.rs`. Notices with the same
  buttons share a category. Undo after the card is gone makes a new card from the journal.
- H9: `xx-sys/src/cli_tools.rs`, `xx-ui/src/cli_tools.rs`; `cargo test -p xx-sys --lib cli_tools`.
- H7: `xx-sys/src/open_service.rs` and `NSServices` in `bundle-macos.sh`.
- Not tried: a notice on screen (the first asks permission), the Dock drawing, logging out
  during a copy, the menu items and the Service from Finder.
- H1 needs `NSFileViewer` set for the whole account to try, which changes the default app.

**MAC-P2, P3 and P7 as built (2026-12-16)**: P7 is `scripts/install-macos.sh`; P3 is the
Info.plist in `bundle-macos.sh`; P2 is `Kind::Protected` in `xx-core/src/problem.rs`, the retry in
`xx-ui/src/shell/problems.rs` and the card in `xx-ui/src/welcome.rs`. Check with
`cargo test -p xx-core --lib problem` on a Mac, which compares the access check with listing
`~/.Trash` and classifies the real refusal of `~/Library/Mail`.
- Not tried: the prompts themselves (that would mean resetting the account's permissions), the
  bar and card on screen, and a folder opening once access is turned on.

### T — Tests, CI and speed

| ID | Pri | Size | Story | Done when |
|---|---|---|---|---|
| MAC-T1 | P0 | S | **Mac job in CI:** format, clippy, tests and bundle for xxplorer on Apple silicon. Today only `xt` runs on macOS. | A change that breaks the Mac build fails its pull request. |
| MAC-T2 | P0 | M | **Metadata comparison suite:** one fixture with every kind of Mac metadata, checked after each operation against `cp -Rp` or Finder. *Started:* `xx-ops/src/native/tests.rs` covers APFS and exFAT images. | Runs in CI on disposable APFS, case-sensitive APFS, exFAT and HFS+ images. |
| MAC-T3 | P1 | M | **End-to-end checks on a Mac** through Accessibility, with a test socket in place of the D-Bus `Locations` call. | Open, navigate, create, copy, paste, trash, undo, tag and relaunch run from one command, with separate settings and a saved clipboard. |
| MAC-T4 | P1 | S | **Screenshots** of each view in light and dark, compared with the design boards. | One command makes the set, given Screen Recording permission. |
| MAC-T5 | P1 | M | **Speed budgets on Apple silicon:** launch, 100,000-item folder, scrolling at 120 Hz, memory, energy when idle. | The numbers are in `plan.md` §8.1. An idle window uses no measurable CPU. |
| MAC-T6 | P1 | S | **FSEvents under load:** quick create and delete, renames, 50,000 changes. | The listing matches the disk after each run. |
| MAC-T7 | P2 | S | **Version matrix:** the oldest supported macOS and the newest. | Both run before a release. |

---

## 4. Order of work

**M1 — Safe to use every day**
1. MAC-T1 and MAC-T2, so the fixes below are checked as they land.
2. MAC-F1, F2 and F4 (done): copies keep everything and are instant, and locked files are asked
   about. MAC-F13 (done): fast copies of many small files.
3. MAC-F3 (done): the real Trash. MAC-P6 comes next to it: the places list and thumbnails are still
   in folders xxplorer doesn't own.
4. MAC-C1 (done): no accidental downloads.
5. MAC-P1: stop losing permissions on each rebuild.
6. MAC-S1 and S2: tags and Open With. Done 2026-12-14. These were P1, but the old versions wrote
   files no Mac app reads.

*Exit:* every P0, MAC-S1 and MAC-S2 are done, and a week of daily use loses nothing.

**M2 — Feels like a Mac app**
1. The cheap wins from §1.3: MAC-A8, A9, H2 and N3. Then A5 and A6.
2. MAC-A1 to A4: design, toolbar, menus and keys.
3. MAC-Q1 to Q4: thumbnails, Quick Look and file types.
4. MAC-E1 to E3, D2, D3, S3 to S6, and H1.
5. MAC-X1 and X2: Spotlight.
6. MAC-C2 to C4: cloud status.
7. The remaining P1s, ending with P2 to P4: permissions, notarisation and a DMG.

*Exit:* every P1 is done, and a notarised build has been tried by someone who uses Finder all day.

**M3 — First class**
- The P2s. Start with the ones that replace another app: MAC-D5 to D8, N5, Z5, D10, E4, E5 and H6.
- Run the FSKit, snapshot and `authopen` spikes early. Their answers change the plan.

**Later:** the P3s, as wanted.

---

## 5. What macOS doesn't allow

Don't promise these. Each needs a private API or isn't possible:

- **Replacing Finder completely.** Finder still draws the desktop and always runs.
- **Replacing the Open and Save panels** of other apps. MAC-H8 is the closest.
- **Showing other apps' Finder Sync badges** (Dropbox's own ticks, for example). File Provider
  state is the public route.
- **Finder's iPhone sync page** (backups, music and device settings).
- **AirDrop's window of nearby people** inside ours. Only the system's share sheet is public.
- **Writing Finder's window and icon positions** reliably. `.DS_Store` is undocumented.

---

## 6. Checks on a real Mac

CI can't cover these. Note the date and macOS version when each one passes.

| Check | Needs |
|---|---|
| Trash and Put Back, both directions with Finder | Full Disk Access |
| Tags and comments, both directions with Finder | — |
| iCloud Drive: online-only, offline, conflict, shared folder | An iCloud account with a second device |
| One other cloud provider | Dropbox, Google Drive or OneDrive |
| USB: eject, busy, unplugged during a copy (MAC-E1, E2) | A spare stick, exFAT and APFS, and an SD card |
| Camera on a cable and its card (MAC-E4, E5) | A camera |
| Format and Imager | A spare stick that can be erased |
| SMB and NFS: sleep, wake, server restart | The NAS |
| AirDrop, iPhone import | An iPhone |
| Two displays with different scaling, Stage Manager, full screen | An external display |
| VoiceOver, keyboard only, Japanese input | — |
| First launch from a downloaded DMG | A clean user account |

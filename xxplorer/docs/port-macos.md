# xxplorer on macOS

The M9 build runs the existing xxplorer file manager on GPUI’s AppKit and Metal backend.
It includes a native title bar and application menus, Finder-style shortcuts, a file clipboard
shared with Finder, and a sidebar for mounted volumes. The local file operations engine uses
descriptor-relative access and Darwin’s atomic no-replace and exchange renames. Disk Usage uses
the same scanner and export format as Linux.

## Build and open

Use a Mac with Xcode selected and the repository’s Rust toolchain installed. From the workspace
root, run:

```sh
xxplorer/scripts/bundle-macos.sh
open -a "$PWD/target/macos/XXplorer.app" "$HOME"
```

The script fetches libarchive 3.8's source on its first run (`scripts/fetch-libarchive.sh`, into
`xxplorer/third_party/`; CMake must be installed) and builds it into the app, so archives don't
depend on the system's 3.7.4. It refuses a build that links any library from Homebrew. It then
builds the release binaries, creates the app icon and bundle, and signs it for local use. Use `--debug` for an incremental debug build. The optional output directory lets you keep
multiple builds; a bundle already there is replaced. The script prints the resulting app path.

To build and install into `~/Applications` in one step, replacing the app there:

```sh
xxplorer/scripts/install-macos.sh
```

The new app must start (`--version`) before it takes the old one's place, and the old one goes
to the Trash. `--from PATH/XXplorer.app` installs a bundle that is already built. A running
xxplorer keeps the old version until it is quit.

Open the bundle in Finder or use `open -a /path/to/XXplorer.app /path/to/folder` to send a folder
or file to the running app. For command-line use, the bundle has `Contents/MacOS/xxplorer`
(`--select PATH` selects the item in its parent), `Contents/MacOS/xxdu`, and the thumbnail helper.
The bundle’s helper search path includes the Apple silicon and Intel Homebrew prefixes.

Settings, job journals, and session state default to `~/Library/Application Support/xxplorer`.
Caches are under `~/Library/Caches`. xxplorer honors the existing XDG environment overrides for
isolated runs and tests. Public distribution still needs Developer ID signing and notarization.

Bundles are signed with the first "Apple Development" identity in the keychain, so macOS keeps
the permissions you gave xxplorer when you rebuild it. Changing from an ad hoc build asks for them
once more. Without an identity the bundle is signed ad hoc, and each build asks again; signing in
to Xcode with an Apple ID (Settings ▸ Accounts ▸ Manage Certificates) makes one. The certificate's
name, with your email address, can be read in the app: before you give a build to anyone, set
`XX_SIGN_IDENTITY=-` for an ad hoc signature, or name another identity.

Open an application bundle or document package to launch it through macOS. To browse inside a
package, select it and choose **Show Package Contents** from its context menu.

## Checks that run the app

Each of these is one command. They run a build with a test socket
(`crates/xx-ui/src/test_socket.rs`, a feature no released build has), on a disk image with a home,
settings, Trash and clipboard of its own. The window stays behind your others and never takes the
keyboard, and no Accessibility or Screen Recording permission is needed.

- `scripts/mac/e2e.py`: open, navigate, create, copy, paste, trash, undo, tag and relaunch, each
  checked on the disk as well as in the window (MAC-T3). `--keep DIR` saves logs, and a
  screenshot of a check that fails.
- `scripts/mac/shots.py OUT_DIR`: every view in dark and light, beside the design boards in
  `OUT_DIR/index.html` (MAC-T4). Finder's sidebar and tags, the computer's name and recent files
  are your own, so look before you share the pictures.
- `scripts/mac/budgets.py`: the speed budgets of plan §8.1 (MAC-T5). Run it when the Mac is doing
  nothing else.

Keys go to the window as AppKit events, so the way from AppKit on is tested, but not the
system's own handling of the keyboard, VoiceOver, or anything only the active app does.

## Verification and remaining work

The signed arm64 release build launched through Launch Services on macOS 26.6.2. It received
a file-open event in the running process and navigated to the file’s parent. WindowServer
reported windows for xxplorer and standalone Disk Usage. The bundled `xxdu` scanned that folder
and read its ncdu JSON export. The recovery tests exercised interruption after an APFS case-only
rename and a cross-volume move on a disposable APFS image.

The Trash is Finder's own (`xx-ops/src/trash/system.rs`, MAC-F3). Built-in SFTP mounts, Disk Imager device selection, and the Format
dialog’s device backend remain follow-ups. Existing mounted shares can be browsed. SMB and NFS
connections use the system’s NetFS framework. Those connections need testing against real
servers. A Mac build without the fetched libarchive links the system's 3.7.4, warns, and fails
the RAR5 fixture. Homebrew's FFmpeg 9.0.2 loses the HLG and PQ tags of HEVC clips it tags
itself; xxplorer reads them from the file instead (MAC-Z6), but the HDR filter test skips there for
want of `zscale`. Convert works without Homebrew (MAC-Z5): photos through the bundled
`xx-imageio` (ImageIO), movies through `/usr/bin/avconvert`, each only when libvips or FFmpeg is
missing; with FFmpeg, VideoToolbox encoders and presets appear. Running jobs keep the Mac awake, show in the
Dock and ask before quitting; finished jobs notify through the notification centre while
xxplorer is behind (MAC-H2 to H5). "Open in xxplorer" is a Service in Finder's menu, and the app
menu installs `xxplorer` and `xxdu` for Terminal. Choose the archive’s encoding when extracting
ZIP members whose stored names are invalid UTF-8 on APFS.

Priorities and the order of work are in [`backlog.md`](../backlog.md), under the macOS epics. The checklist below
has the porting detail for each area.

---

## 1. Build, toolkit and packaging

- [x] **GPUI platform features.** The macOS backend uses Metal and system fonts. Linux keeps
  its Wayland and X11 features. The GPUI and mkit pins are shared.
- [ ] **mkit components on macOS.** Text input and IME, focus rings, Retina scale and the
  dark/light appearance from `NSAppearance` (`theme::apply` currently takes the Wayland
  appearance).
- [ ] **Window chrome.**
  - `xx-ui/src/csd.rs` draws client-side decorations for Wayland. On macOS, use native
    traffic lights and the inset sidebar from `design/Mac.dc.html`.
  - Drop the custom title bar, minimise, maximise and close buttons, and window moves from the
    header.
- [x] **The menu bar.** File, Edit, View, Go, Window, and Help expose xxplorer actions.
- [ ] **Keymap.**
  - The Finder preset (plan §7) maps Cmd-style keys onto Super/Ctrl. On macOS, Cmd is primary.
  - Check every `KeyBinding` in `shell/mod.rs`, `workspace.rs`, `shell/folder_tree.rs`,
    `shell/inline_rename.rs`, `palette.rs` and `diskusage`.
  - Check clashes with system shortcuts: Cmd+Space, Cmd+Tab, Cmd+H (hide app, not "show
    hidden"), Cmd+Q, Cmd+M, F11 (Show Desktop), F7 and F9 (media keys).
- [ ] **Bundle, signing, notarisation.**
  - [x] Locally signed `.app` bundle with an alternate folder association.
  - Hardened runtime, Developer ID signing, notarisation, and a DMG.
  - Gatekeeper must accept it without the right-click → Open dance.
- [ ] **Privacy permissions (TCC).** Reading Desktop, Documents, Downloads, removable volumes
  and network volumes each prompt once. Full Disk Access is needed for `~/Library/Mail` and
  other protected folders.
  - Listing, thumbnails, Disk Usage, search and the Gallery must show "Allow access" instead
    of failing silently.
  - `xx_core::problem` (B7) needs a "macOS privacy settings" cause.
- [x] **PATH for helper programs.** The bundle adds `/opt/homebrew/bin` and
  `/usr/local/bin`. These integrations look programs up by name:
  - `ffprobe` and `pdfinfo` (`xx-meta/src/tool.rs`);
  - `7z` and `unrar` (`xx-archive/src/external.rs`);
  - `code` and `git` (`xx-desktop/src/address.rs`);
  - `zpool` (`xx-sys/src/format.rs`).
- [ ] **Single instance.** `xx-sys/src/dbus.rs` (the D-Bus name, the `Locations` call that the
  e2e checks use, and `org.freedesktop.FileManager1`) has no macOS counterpart.
  - [x] Launch Services forwards reopen and open-file events to the running bundle.
  - Expose `Locations` some other way for tests (a socket, or AppleScript).
- [ ] **Command line.** `xxplorer PATH`, `xxdu` and `xximg` come with App menu ▸ Install
  Command-Line Tools…. Left: `xxplorer PATH --select`.

## 2. Filesystem behaviour (`xx-core`, `xx-ops`, `xx-du`, `xx-watch`)

- [ ] **Case-insensitive volumes.**
  - The default APFS volume ignores case and keeps the case you typed. Renaming `a.txt` to
    `A.txt` must work (a two-step rename on some filesystems).
  - Conflict detection in copy, move and extract must treat `Foo` and `foo` as the same file
    (`xx-ops/src/tree.rs`, `mutations.rs`).
  - The tests need a case-insensitive fixture volume (`hdiutil create -fs "Case-sensitive
    APFS"` and the default).
- [ ] **Unicode normalisation.**
  - APFS ignores normalisation but keeps whichever form was used; HFS+ stores NFD.
  - Natural sort, type-ahead, filters, search and "same name" checks must compare normalised
    forms. Paths stay bytes.
- [ ] **Atomic renames.**
  - Linux `renameat2` flags (`RENAME_NOREPLACE`, `RENAME_EXCHANGE`) map to `renamex_np`
    (`RENAME_EXCL`, `RENAME_SWAP`).
  - Check every use in `xx-ops` (journal, undo, conflict "keep both").
- [ ] **Durability.**
  - On macOS, `fsync` doesn't reach the disk platter; `fcntl(F_FULLFSYNC)` does.
  - The operations journal (`xx-ops/src/journal.rs`) and every "write temp then rename" path
    must use it where the plan promises data safety. Fault-injection tests run on both
    systems (plan §6.5).
- [ ] **Clones.** Copies on APFS should use `clonefile`/`fclonefileat` (instant, copy-on-write)
  where Linux uses `copy_file_range` or `FICLONE`.
  - Free-space checks before a copy must count clones as free.
  - Disk Usage must not count cloned blocks twice in "on disk" totals.
- [ ] **Metadata calls.** `statx` with `DONT_SYNC` and `getdents64` (`xx-du/src/fs.rs`, the
  parallel totals in `xx-du/src/total.rs`) don't exist on macOS.
    On macOS the scanner uses a directory stream and descriptor-relative `fstatat`.
  - Birth time (`st_birthtime`) exists on macOS: the Created column and Properties get it for
    free.
- [ ] **Mount table.**
  - `/proc/self/mountinfo` (`xx-sys/src/mounts.rs`, `xx-du/src/mounts.rs`) becomes
    `getfsstat`.
  - "Same filesystem" must see the firmlinks: `/System/Volumes/Data` appears inside `/`, and
    Disk Usage must not count it twice.
  - ZFS and btrfs are rare on macOS.
- [ ] **Free space.** `statvfs` ignores purgeable space. Use
  `NSURLVolumeAvailableCapacityForImportantUsageKey` for the "free" in the status bar, My
  Computer and the copy pre-flight.
- [ ] **Watching.**
  - `notify` uses FSEvents on macOS: events are combined, arrive late and name paths, not
    inodes.
  - `xx-watch` and `Shell::apply_updates` assume inotify-style per-entry events and `Rescan`.
    Check renames, quick create-then-delete, and the listing staying correct under load.
- [ ] **Hidden items.**
  - Besides dotfiles, macOS hides items with the `UF_HIDDEN` flag (`chflags hidden`), and
    Finder hides `/bin`, `/usr`, `/Volumes` and the like.
  - A `.hidden` file isn't a macOS convention.
  - Settings backlog S1 rules: add the flag, keep the patterns.
  - `.DS_Store`, `._*` (AppleDouble on FAT and exFAT) and `.localized` should count as hidden
    by default.
- [x] **Packages.** Open recognized packages such as `.app`, `.bundle`, `.photoslibrary`, and
  `.pages` through macOS. **Show Package Contents** opens a single selected package in xxplorer.
  Folder sizes, Disk Usage, and search still see package directories and their contents.
- [ ] **Aliases and symlinks.** Finder aliases (bookmark data) aren't symlinks. Resolve them
  for Open and the folder tree, and show the alias emblem.
- [ ] **Extended attributes.**
  - `com.apple.quarantine` must be kept on copies; Gatekeeper relies on it.
  - Finder tags live in the `com.apple.metadata:_kMDItemUserTags` attribute.
  - Resource forks (`..namedfork/rsrc`) must survive copy, move and archive.
  - [x] Copies and moves keep all of these, plus creation dates, ACLs and flags, or the job
    says what was lost (`xx-ops/src/native.rs`, MAC-F1). Archives are still open.
- [x] **Trash.** `~/.Trash` and each volume's `.Trashes`, through `NSFileManager`, so Finder's
  "Put Back" works (`xx-ops/src/trash/system.rs`, MAC-F3). Restore, Empty Trash, Undo and the
  Trash view use it too. Listing it needs Full Disk Access.
- [ ] **Ownership and permissions.**
  - macOS ACLs (`chmod +a`) and flags (`uchg`, `schg`, `hidden`) belong in Properties ▸
    Permissions next to the mode bits.
  - Recursive changes (`xx-ops/src/attributes.rs`) must keep ACLs.
  - Changing the owner needs admin rights: there is no polkit, so use Authorization Services
    or a privileged helper.
- [ ] **Byte filenames.** Paths from macOS APIs are UTF-8 and normalised. Check every
  `OsStr` byte path in tests against names in NFC and NFD.

## 3. Desktop integration (`xx-desktop`, `xx-sys`, `xx-thumb`)

- [ ] **Folders.** The XDG base directories and `user-dirs.dirs` (`xx-desktop/src/xdg.rs`,
  `kind_icons::special_folders`) map to:
  - config in `~/Library/Application Support/xxplorer`;
  - caches in `~/Library/Caches/xxplorer`;
  - state in `~/Library/Application Support/xxplorer/state`;
  - the user folders (Desktop, Documents, Downloads, Movies, Music, Pictures, Public) at
    fixed names.
  - Migrate nothing: Mac users start fresh.
- [ ] **Applications and file types.** `.desktop` files, `mimeapps.list` and shared-mime-info
  (`xx-desktop/src/apps.rs`, `xx-core` MIME) become Launch Services and `UTType`:
  - Open With lists come from `LSCopyApplicationURLsForURL`;
  - the default app is `LSSetDefaultRoleHandlerForContentType`;
  - icons come from `NSWorkspace.icon(forFile:)`.
  - The Open With dialog, the MIME default in Properties, and the B11 menus all change.
  - [x] Common file types are recognized from a built-in table (`xx-desktop/src/mime_builtin.txt`),
    because macOS has no shared-mime-info database.
- [ ] **Launching.** `xx-desktop/src/launch.rs` (`spawn_detached`, xdg-activation tokens in
  `xx-sys/src/activation.rs`, `open_terminal`) becomes `NSWorkspace openURLs:withApplicationAtURL:`.
  - Terminal is Terminal.app or the user's choice (iTerm, Ghostty).
  - In the address bar, `term` opens Terminal.app, `code` opens "Visual Studio Code" through
    `open -a` when `code` isn't on `PATH`, and the `xdg:` names map to the macOS folders.
- [ ] **Places and the sidebar.**
  - `user-places.xbel` (Dolphin's places file) and the GTK bookmarks become Finder's sidebar
    favorites. There is no public API: read `com.apple.LSSharedFileList` where possible,
    otherwise keep xxplorer's own list.
  - Use the Favorites, Locations and Tags sections from the design.
- [ ] **Recent files.** `recently-used.xbel` and KDE's activity database (`xx-desktop/src/recent.rs`)
  become Spotlight's `kMDItemLastUsedDate` and the shared file lists.
- [ ] **Search.**
  - The content search (`xx-search`) works anywhere.
  - Baloo (plan M8) becomes Spotlight: `NSMetadataQuery` or `mdfind`.
  - Saved searches could map onto Smart Folders.
- [ ] **Tags.** Finder tags (§2) instead of, or synced with, xxplorer's own tags database
  (`xx-core/src/tags.rs`). The Mac design has a Tags sidebar section.
- [ ] **Thumbnails.**
  - The freedesktop thumbnail cache (`~/.cache/thumbnails`, MD5 URIs in `xx-thumb`) and the
    external thumbnailers become `QLThumbnailGenerator`, with Quick Look's own cache.
  - Thumbnails on network volumes stay opt-in (plan §6.3); `fs::on_network_mount` needs macOS
    `f_fstypename` values (`smbfs`, `nfs`, `afpfs`, `webdav`, `macfuse`).
- [ ] **Quick Look.** Space opens xxplorer's own preview today (plan §6.10). On macOS,
  `QLPreviewPanel` is the native one; decide, record it in plan §11, and keep the keyboard
  behaviour.
- [ ] **Clipboard, drag and drop.**
  - `wl-clipboard-rs` and the Wayland data-device code in `xx-sys/src/clipboard.rs` become
    `NSPasteboard` (`public.file-url`).
  - Dragging out uses `NSFilePromiseProvider` for items that don't exist yet (archive
    members).
  - Cut and paste: Finder has no "cut"; it uses Cmd+Option+V to move. Decide which.
- [ ] **Progress and notifications.**
  - The Plasma job view (`xx-sys/src/jobview.rs`, `xx-ui/src/plasma.rs`) becomes
    `NSProgress` (Finder-style file progress) and a Dock badge.
  - Notifications (`xx-sys/src/notifications.rs`) become `UNUserNotificationCenter`.
- [ ] **KDE service menus.** `shell/service_menus.rs` reads KDE `.desktop` service menus. Finder
  Quick Actions and Services are the counterpart; list them through `NSServices`, or leave
  them out.
- [ ] **Network.**
  - gvfs, kio-fuse, sshfs and rclone mounts (`xx-sys/src/network*`) don't exist.
  - SMB, NFS and WebDAV mount through NetFS (`NetFSMountURLAsync`) into `/Volumes`.
  - The built-in SFTP mount uses `fuser`, which needs macFUSE (a kernel extension the user must
    approve). Consider File Provider instead.
  - Discovery (B23) uses Bonjour (`NWBrowser`) instead of Avahi.
  - Passwords go to the Keychain instead of KWallet or Secret Service.
- [ ] **Devices.**
  - udisks2 (`xx-sys/src/udisks.rs`) becomes Disk Arbitration: mount, unmount and eject
    (`DADiskUnmount` with the whole-disk option, then `DADiskEject`), with "busy" dissenters
    reported like `udisks::is_busy`.
  - LUKS unlock becomes encrypted APFS unlock (`diskutil apfs unlockVolume`, with the
    passphrase passed through stdin, never on the command line).
- [ ] **Admin rights.** Linux asks polkit (`pkexec`). On macOS: Authorization Services, or an
  `SMAppService` privileged helper for repeated use. Never use `sudo` in a shell, and never put
  a password in an argument.

## 4. Views and features

- [ ] **The Folders tree (F7).** Its roots are Home and Root (`xx_core::folder_tree::FolderTree::new`).
  - On macOS: Home, "Macintosh HD" (`/`), and each volume in `/Volumes`.
  - Hide `/System`, `/private`, `/cores` and `/Volumes/…/.Spotlight-V100`.
  - F7 is a media key on Mac keyboards; pick another default.
- [ ] **My Computer.** Becomes "Computer" with Locations; drive kinds from Disk Arbitration
  (internal, external, disk image, network).
- [ ] **Properties.**
  - Finder's Get Info fields: kind from `UTType`, "Where", tags, comments
    (`kMDItemFinderComment`), the "Locked" flag, and Sharing & Permissions with ACLs.
  - Parallel folder totals (`xx_du::total`) need the §2 metadata call and must count clones
    and firmlinks correctly.
- [ ] **Media columns.** `xx-meta` works as is apart from §1's `PATH`. Spotlight already has most
  values (`kMDItemPixelHeight`, `kMDItemDurationSeconds`, `kMDItemAuthors`, `kMDItemNumberOfPages`):
  reading those first is faster.
- [ ] **Archives.**
  - `__MACOSX/` and `._*` entries in zips are AppleDouble data: hide them when listing and
    extracting, or merge them back into extended attributes as `ditto` does.
  - Making archives: decide whether to write AppleDouble for metadata.
- [ ] **Disk Usage (`xx-du`, `xxdu`).** Firmlinks, APFS snapshots (Time Machine local
  snapshots take space that no file shows), purgeable space, and clones (§2). The treemap must
  not offer to delete `/System` or snapshot contents.
- [ ] **Disk Imager (`xx-image`, `xximg`).**
  - Write to `/dev/rdiskN` (raw: much faster than `/dev/diskN`) after `diskutil unmountDisk`.
  - Get privileges through `authopen` (the system's tool for opening a device as admin), not
    udisks `OpenDevice`.
  - Eligibility comes from `diskutil info -plist` (§9) instead of the udisks snapshot.
- [ ] **Extract.** The external `7z` and `unrar` come from Homebrew (§1 `PATH`). Mac zips,
  quarantine, and Apple's `.aar`, `.xip` and `.pkg` are handled (MAC-Z2 to Z4).
- [ ] **The settings pane.** Remove options that only mean something on Linux (KDE service
  menus, Plasma jobs, `.hidden` files, the `remember_hidden` wording), and add the macOS ones
  (show the `UF_HIDDEN` flag, package handling).

## 5. Format (Format… dialog; `xx_sys::format`, `xx-ui/src/shell/format.rs`)

The Linux path is udisks2 for FAT32, exFAT, NTFS, ext4, Btrfs and XFS, and `pkexec zpool create`
for ZFS. It was verified on two real USB sticks on 2026-12-03 (plan §11). The macOS plan step is
`Step::Diskutil`. What remains:

- [ ] **The filesystem list.** It is APFS, exFAT and FAT32 (`Filesystem::MACOS`).
  - Decide whether to add Mac OS Extended (Journaled), `JHFS+`, for older Macs and Time
    Machine on older systems.
  - NTFS can't be written by macOS.
- [ ] **The arguments.**
  - The code builds `diskutil eraseDisk APFS NAME GPT /dev/diskN` for a whole drive and
    `diskutil eraseVolume APFS NAME /dev/diskNsM` for a volume.
  - exFAT and FAT32 use the `MBR` scheme for a whole drive.
  - Check each on macOS 14 and 15: the personality names (`APFS`, `ExFAT`, `FAT32`), `MBR`
    against `MBRFormat`, and FAT32 name rules (upper case, 11 characters).
- [ ] **Eligibility.** Today the safety rules are fed by the udisks2 snapshot. Fill
  `format::Snapshot` from `diskutil list -plist` and `diskutil info -plist DEVICE` instead:
  - `Internal`, `RemovableMedia` or `Ejectable`, `WholeDisk`, `ParentWholeDisk`, `Size`,
    `VolumeName`, `FilesystemType` and `MountPoint`;
  - the bus: `BusProtocol` (`USB`, `SD`/`Secure Digital`);
  - serial and identity from `IORegistry` (`DADiskCopyDescription`:
    `kDADiskDescriptionDeviceGUIDKey`, `kDADiskDescriptionMediaUUIDKey`).
- [ ] **APFS containers.**
  - An APFS volume (`disk5s1`) lives in a container (`disk5`), a synthesised disk backed by a
    physical store (`disk4s2`).
  - "Whole drive" must mean the physical disk (`disk4`), never the synthesised container.
  - Erasing one APFS volume with `eraseVolume` leaves the container's other volumes alone; say
    so in the confirmation.
  - `diskutil apfs deleteVolume` against `eraseVolume`: pick one and test both outcomes.
- [ ] **Never offer** the boot disk, its APFS container (Macintosh HD, Data, Preboot, Recovery,
  VM), the Recovery partition, Time Machine destinations (`tmutil destinationinfo`) or disk
  images that are mounted read-only. Keep the existing rules: removable only, and refuse
  anything mounted at a system path.
- [ ] **Identity recheck.** The same serial, size and volume UUID, read again right before the
  erase. `/dev/diskN` numbers are reused after a replug, exactly like `/dev/sdX`.
- [ ] **Privileges.**
  - `diskutil eraseDisk` on an external drive works for an admin user without `sudo` on
    recent macOS; verify this.
  - For a standard user it fails: say so instead of prompting through a shell.
- [ ] **Progress and cancel.** `diskutil` prints progress lines (`[ 0%..10%..`). Parse them for
  the dialog. A full (zero-filled) format is `diskutil secureErase 0 /dev/diskN`, which is
  slow; offer it only for a whole drive.
- [ ] **Encryption.** `diskutil apfs encryptVolume`, or `eraseVolume APFS NAME -passphrase`
  (an encrypted APFS volume) is the macOS counterpart of LUKS. Pass the passphrase on
  stdin (`-stdinpassphrase`), never on the command line.
- [ ] **After the format.** Disk Arbitration mounts the new volume by itself under
  `/Volumes/NAME`. Tell the user where (the Linux dialog reports the mount point).
- [ ] **ZFS.** OpenZFS on macOS exists but is rare: leave it out of `Filesystem::MACOS`.
- [ ] **Linux follow-ups that apply on Mac too.**
  - A USB ZFS pool must be exported before unplugging, and Eject should do that.
  - A blank drive has no sidebar entry; My Computer's "Format a Drive…" covers it.

## 6. Tests and checks

- [ ] **Unit tests.** Every headless crate's tests must pass on macOS (`cargo test --workspace`).
  - Tests with Linux-only assumptions (`/proc`, `statx`, `inotify`, `/run/media`, mountinfo
    parsing on live data) need `cfg(target_os = "linux")` or a macOS twin.
  - `xx-sys/tests/udisks_fake.rs` and the fake Plasma bus are Linux-only.
- [ ] **End-to-end checks.** `scripts/e2e/*.sh` use labwc, grim, tesseract, wayland-scanner,
  the uinput and Wayland virtual input helpers (`spikes/dnd`), `qdbus6` and a private D-Bus.
  - macOS equivalents: `screencapture`, `cliclick` or AppleScript System Events for input,
    and the `Locations` replacement from §1.
  - Each needs the Accessibility and Screen Recording permissions granted to the terminal.
- [ ] **Format on a real Mac.** Erase a spare USB stick with each filesystem, whole drive and
  volume. Check the boot disk and an APFS container are refused (`diskutil list` before and
  after).
- [ ] **Performance budgets** (plan §8.1) measured again on Apple silicon:
  - first paint of a 100k-entry folder;
  - Disk Usage on `~` with firmlinks;
  - thumbnails through Quick Look.
- [ ] **Accessibility.** AccessKit's macOS adapter (`NSAccessibility`). Check VoiceOver reads the
  tree (`Role::Tree`/`TreeItem`), the list, the dialogs, and the Format confirmation.

## 7. Where Linux, macOS and Windows part

Callers expect the same of all three sides, so a change on one is a reason to look at the others.
`cfg(unix)` is Linux and macOS. `cfg(not(target_os = "linux"))` is macOS and Windows, which is
rarely what is meant.

| What | Linux | macOS | Windows |
|---|---|---|---|
| Copy, move, rename, undo and their journals | `xx-ops/src/{tree,journal,undo,mutations}.rs` | the same, with `native.rs` | `xx-ops/src/windows/`, with journals of its own |
| The Trash | `xx-ops/src/trash.rs` | `trash/system.rs` | `windows/trash.rs`, `windows/shell.rs`: the Recycle Bin |
| Settings, state and cache folders | `xx-core/src/paths.rs`, XDG | the same file, `~/Library` | the same file, known folders |
| Names as bytes | bytes | bytes, UTF-8 | UTF-16, kept by `xx-core/src/path_codec.rs`; new names are checked in `windows_path.rs` |
| Dates from files | `xx-core/src/dates.rs` | the same | the same: `SystemTime` begins in 1601 there |
| “Why?” | `xx-core/src/access.rs` | the same, with flags | `access_windows.rs` |
| Watching a folder | `xx-watch`, inotify | FSEvents | `xx-winapi/src/folder_watch.rs` |
| A second start, and what tests ask | `xx-sys/src/dbus.rs`, D-Bus | Launch Services, and a test socket | a pipe, `xx-winapi/src/instance_pipe.rs` |
| Clipboard | `xx-sys/src/clipboard.rs` | `clipboard_macos.rs` | `clipboard_windows.rs` |
| Secrets | Secret Service | Keychain | Credential Manager, `xx-winapi/src/secrets.rs` |
| Words on screen | `xx-ui/src/words.rs`: `on_linux`, `pick` | `pick` | `on_windows`, `bin` |

Calls to Windows itself are all in `xx-winapi`, as those to Linux and the Mac are in `xx-sys`.

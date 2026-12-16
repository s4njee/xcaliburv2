# xxplorer Windows port backlog

*Scope:* a read-only audit of commit `c53afb2` plus the working-tree files as they are on disk. The audit takes working-tree source and recorded test results as evidence, with uncommitted changes treated as provisional. No build or runtime tests were run for this document. Proposed Windows behaviour still needs to pass the corresponding tests on Windows.

---

## 1. Executive summary

### 1.1 Verified source baseline

- **The product is Linux/KDE-Wayland first, by design.** [AGENTS.md](../../../xxplorer/AGENTS.md) and [plan.md](../../../xxplorer/plan.md) §1 describe a Dolphin replacement on KDE Plasma Wayland. §1.2 lists "macOS and Windows builds" as **v1 non-goals**. The current milestone is M6/M7 (§9), plus M8 polish pulled forward. The owner now wants Windows parity, which contradicts §1.2. WIN-001 tracks updating the plan to reflect that direction.
- **There is no Windows code.** Across `crates/`, there is no `cfg(windows)`. There is one `cfg!(target_os = "macos")`, in [crates/xx-sys/src/format.rs](../../../xxplorer/crates/xx-sys/src/format.rs). `std::os::unix` is imported in about 65 source and test files, and `rustix::`/`libc::` are used in 36 files. Paths are persisted as raw Unix bytes (`as_bytes`/`from_vec`) in about 56 files.
- **The macOS evidence is a checklist, not a port.** [docs/port-macos.md](../../../xxplorer/docs/port-macos.md) says "Nothing is ported yet." The only macOS code is `xx_sys::format`'s `Step::Diskutil` and `Filesystem::MACOS` argument builder. It is unit-tested and has never been run on a Mac. [design/Mac.dc.html](../../../xxplorer/design/Mac.dc.html) is a mockup for M9 (optional, post-1.0). **No macOS support exists to regress.** What can regress is the unit-tested diskutil builder and the seam assumptions in port-macos.md.
- **CI is Linux only.** [.github/workflows/ci.yml](../../../xxplorer/.github/workflows/ci.yml) runs fmt, clippy and test on `ubuntu-24.04` with toolchain `1.98.0` (matching [rust-toolchain.toml](../../../xxplorer/rust-toolchain.toml)), plus cargo-deny. The vendored mkit's own CI ([third_party/mkit/.github/workflows/ci.yml](../../../xxplorer/third_party/mkit/.github/workflows/ci.yml)) builds the **mkit workspace** on `windows-latest`. That is the only evidence that the GPUI/mkit stack compiles for Windows, and it says nothing about xxplorer's use of drag-out, clipboard, AccessKit or client-side decorations (CSD).
- **No Windows design board.** [design/](../../../xxplorer/design/) has Linux boards (Main, ContextMenu, MyComputer, Gallery, DiskUsage, ExtractDialog, ConnectToServer, Flash/FlashTo) and Mac.

### 1.2 Likely first failure points, in the order a Windows build would hit them

1. **Linux-only crates are not target-gated.**
   - `wl-clipboard-rs`, `wayland-client`, `wayland-protocols`, `fuser` and `gio` (which needs glib through pkg-config) in [crates/xx-sys/Cargo.toml](../../../xxplorer/crates/xx-sys/Cargo.toml).
   - `wayland-protocols-wlr = "0.3"` and the Wayland crates in [spikes/Cargo.toml](../../../xxplorer/spikes/Cargo.toml). This crate is a workspace member.
   - `zbus` and `rustix` as direct dependencies of [crates/xx-ui/Cargo.toml](../../../xxplorer/crates/xx-ui/Cargo.toml) and [crates/xxplorer/Cargo.toml](../../../xxplorer/crates/xxplorer/Cargo.toml).
2. **Unix-only APIs fail to compile.**
   - `rustix::fs` calls (`statx`, `renameat_with` with `NOREPLACE`/`EXCHANGE`, `ioctl_ficlone`, `copy_file_range`, `l*xattr`, `flock`) in [crates/xx-ops/src/tree.rs](../../../xxplorer/crates/xx-ops/src/tree.rs), [crates/xx-ops/src/lock.rs](../../../xxplorer/crates/xx-ops/src/lock.rs) and [crates/xx-du/src/fs.rs](../../../xxplorer/crates/xx-du/src/fs.rs).
   - `setrlimit` in [crates/xx-thumb/src/helper.rs](../../../xxplorer/crates/xx-thumb/src/helper.rs).
   - `std::os::unix::{ffi::OsStrExt, fs::MetadataExt}` throughout.
3. **Native libraries fail to link.**
   - `#[link(name = "archive")]` in [crates/xx-archive/src/ffi.rs](../../../xxplorer/crates/xx-archive/src/ffi.rs) expects a system libarchive.
   - `rusqlite = "~0.41.1"` without `bundled` expects a system SQLite (CI installs `libsqlite3-dev`).
4. **Wrong runtime behaviour once it compiles.**
   - [crates/xxplorer/src/main.rs](../../../xxplorer/crates/xxplorer/src/main.rs) canonicalizes CLI paths with `std::fs::canonicalize`. On Windows that returns `\\?\C:\…` verbatim paths, which leak into display and path comparisons.
   - Single instance is D-Bus only (`xx_sys::dbus::Remote::find`). Without a bus the app logs a warning and runs multi-instance.
   - `xx_desktop::xdg` and scattered `XDG_*` lookups (frecency, keymap, pinned, searches, tags, gallery) fall back to `~/.config`-style paths.
5. **Data model.** `xx_core::Entry` has `owner/group: Option<u32>` and `mode: u32` (POSIX). Identity is dev+inode. Journals serialize paths as Unix bytes (`tree::Bytes`).

### 1.3 Unsettled dependencies and exact pins

| Item | State | Action |
|---|---|---|
| `gpui-pre =0.3.5`, `gpui-pre-platform =0.3.5` with `["wayland","x11"]` | Exact pins as policy requires. The Windows backend's coverage of xxplorer's needs (`external_drag_payload`, `ExternalPaths`, `open_url`, AccessKit, IME, CSD hit-testing) is **unverified**. | WIN-B07 spike. Fix upstream, as for mkit. |
| mkit `rev 11a9106…` = `MKIT_REV` in [scripts/fetch-mkit.sh](../../../xxplorer/scripts/fetch-mkit.sh) | **Builds actually use a local, gitignored [.cargo/config.toml](../../../xxplorer/.cargo/config.toml) `[patch]`** onto vendored mkit, waiting on PRs #3–#8. B2 tooltips need `tooltip-stable-id` ([docs/polish-backlog.md](polish-backlog.md)). A clean Windows clone would build different UI. | WIN-003: land the PRs and bump the rev before Windows CI. |
| `rusqlite ~0.41.1`, `zip ~9.2.0`, `sevenz-rust2 ~0.20.1` | Tilde ranges, locked by `Cargo.lock`. The exact-pin policy covers the GPUI family only. | Keep. Add `bundled` SQLite for Windows only (WIN-B04). |
| System libarchive | Unversioned (3.8.11 on the owner's machine). Plan-extract §3.2 says "no vendored copy". | Decision D5, WIN-B05. |
| External tools: `ffprobe`, `pdfinfo`, `7z`, `unrar`, `baloosearch6`, `plocate`, `zpool`, `pkexec`, `systemd-run`, `umount`, `diskutil` | Looked up by name on Linux. | Windows equivalents per story. Resolve absolute paths. |
| New Windows crates (proposal) | `windows` / `windows-sys`, `embed-resource` | Pin `windows` to **exactly the version GPUI resolves on Windows** (one COM type universe). Add them to deny.toml. |

### 1.4 Portable pieces to keep, not fork

- **xx-core:** natural sort, fuzzy, history, keymap presets (including `Preset::Explorer`), `config`/`toml_edit`, `problem`.
- **xx-search:** query grammar.
- **Headless engines:** [crates/xx-preview](../../../xxplorer/crates/xx-preview), [crates/xx-meta](../../../xxplorer/crates/xx-meta) (apart from `tool.rs` path lookup), [crates/xx-gallery](../../../xxplorer/crates/xx-gallery), and [crates/xx-image](../../../xxplorer/crates/xx-image) `detect`/`sums`/`engine` over a sink.
- **xx-du:** the arena, treemap and ncdu code, plus the existing `xx_du::fs::Fs` trait seam.
- **xx-watch:** [crates/xx-watch](../../../xxplorer/crates/xx-watch) is built on `notify` (ReadDirectoryChangesW on Windows), and `Change::Rescan` already models overflow.
- **xx-ops:** planning, journal, undo, conflict and merge logic above the `Dir`/`PinnedDir` primitives.
- **xx-sys:** `xx_sys::nfs` (pure-Rust ONC RPC) and `Server::parse_typed`, which already accepts `\\server\share`.
- **All of xx-ui.** One UI codebase, no fork.

---

## 2. Platform reality

| Concern | Linux (in-tree implementation) | macOS (evidence) | Windows (this backlog) |
|---|---|---|---|
| Toolkit | gpui-pre Wayland/X11, CSD ([crates/xx-ui/src/csd.rs](../../../xxplorer/crates/xx-ui/src/csd.rs)) | Checklist only | Spike WIN-B07, chrome decision D2 |
| Clipboard/DnD | ext-data-control (`xx_sys::clipboard`), GPUI drag | Checklist | OLE `IDataObject` (WIN-D*) |
| FS primitives | `renameat2`, `FICLONE`, `statx`, xattrs, `flock` | Checklist (`renamex_np`, `F_FULLFSYNC`) | Win32/NT handle APIs (WIN-O*) |
| Desktop integration | XDG, D-Bus, udisks2, GVfs, systemd scopes | Checklist | Shell/COM, named pipes, CM, WNet (WIN-S/H/N) |
| CI | ubuntu-24.04 | none | proposed windows job (WIN-CI01) |

---

## 3. Feature-parity ledger

Status key: **Impl** = code in tree. **Obs** = recorded evidence (e2e script, spike RESULTS or test). **Partial** = slice built, remainder open. **Plan** = plan or mockup only. "Future" items are not parity-blocking because Linux doesn't ship them either.

| # | Feature family (Linux source) | Linux status / evidence | Windows story or spike |
|---|---|---|---|
| F01 | Windows, tabs, split view, session restore (`xx_ui::workspace`, `xx_core::session`, SQLite BLOB paths) | Impl. Obs: [scripts/e2e/m3-workspace.sh](../../../xxplorer/scripts/e2e/m3-workspace.sh) | WIN-C01, WIN-X01, WIN-CI03 |
| F02 | Navigation: back/forward/up, breadcrumb, location bar with completion, history per visit (`xx_core::history`), address-bar commands and `xdg:` names (`xx_desktop::address`), mouse back/forward (B3) | Impl. Obs: m1 and polish e2e scripts | WIN-P01, WIN-S02, WIN-S07, WIN-X04 |
| F03 | Keyboard: Dolphin, Finder and Windows Explorer presets, shortcut editor, command palette, frecency | Impl. Obs: m7-keymap, m7-palette | WIN-X05, WIN-C02 |
| F04 | Views: list, icon, columns, Folders tree F7, column config, zoom, per-folder view, sorting, hidden rules S1, type-ahead, filter, rubber band, spring-loading B9, tooltips, emblems, relative dates, media/document columns | Impl. Obs: m2, polish-b*, folders-tree, media-columns | WIN-L01, WIN-P04, WIN-P05, WIN-V04, WIN-Q07 |
| F05 | Settings and theming: `config.toml` hot reload, 6 themes (Blackbird, dark-chrome…), follow Plasma accent/scale (B13), kind icon sets, system icon theme | Impl. Obs: polish-b13, b27, theme-blackbird, kind-icons | WIN-C04, WIN-X02, WIN-X03, WIN-S05 |
| F06 | File-op engine: copy, move, link, duplicate, staging + no-replace publish, journal, crash recovery, undo, conflicts/merge/keep-both, free-space preflight, Skip-all, AttributeJob | Impl. Obs: `xx-ops` tests (ENOSPC/EIO/EACCES/SIGKILL), m4-ops, m4-merge. **Open on Linux:** 50 GB USB kill-9 run | WIN-O01–O13 |
| F07 | Trash: freedesktop trash, view columns (B8), restore, empty, undo | Impl. Obs: polish-b8, trash-move | WIN-T01–T05 |
| F08 | New folder/file/templates, inline rename (B4), batch rename | Impl. Obs: polish-b4, m4-ops | WIN-O11, WIN-O13 |
| F09 | External file clipboard, both directions with Dolphin | Impl. Obs: m4-clipboard, [spikes/dnd/RESULTS.md](../../../xxplorer/spikes/dnd/RESULTS.md) | WIN-D01, WIN-D02 |
| F10 | Drag and drop: internal, in, out | Impl. Obs: spikes/dnd, polish-b9 | WIN-D03, WIN-D04, WIN-D05 |
| F11 | Thumbnails: out-of-process helper with rlimits, freedesktop cache shared with Dolphin, `.thumbnailer` programs, folder previews | Impl. Obs: m5-thumbnails, m5-dolphin-thumbnails | WIN-V01, WIN-V02 |
| F12 | Preview pane/inspector, Quick Look (Space), syntax highlighting, Markdown, rich previews (`xx-preview`: SQLite, JSON/YAML/TOML, CSV, hex, 3D, unit explainers), `ffprobe` media | Impl (rich previews 2026-12-04, recent). Obs: m5-preview-tour, rich-previews | WIN-V03 |
| F13 | Properties tabs (General, Permissions with chmod/chown recursive, Checksums), parallel folder totals, MIME default | Impl. Obs: properties-tabs, m6-properties | WIN-V05, WIN-O10 |
| F14 | Permissions doctor (`xx_core::access`, `xx_ui::doctor`) | Impl (2026-12-04, recent). Obs: permissions-doctor.sh | WIN-V06 |
| F15 | Search: filter-as-you-type, query language, content search, saved searches, Baloo/plocate index backends | Impl (index 2026-12-04, recent). Obs: m7-search, search-index | WIN-Q01, WIN-Q02 |
| F16 | Tags (`user.xdg.tags` + `tags.toml`), tag sidebar, Recent (`recently-used.xbel` + KActivities) | Impl. Obs: m7-tags, m7-recent | WIN-Q03 (D4), WIN-Q05 |
| F17 | Places (`user-places.xbel`), pinned files, My Computer, Gallery | Impl. Obs: polish-b12, my-computer, gallery | WIN-Q04, WIN-Q06 |
| F18 | Open / Open with (with icons) / set default, executables policy (S24), terminal, KDE service menus, shared-mime-info + magic, systemd-scope launching | Impl. Obs: m1, open-with-icons, polish-b11 | WIN-S03–S08 |
| F19 | System FM: single instance, `org.freedesktop.FileManager1` (opt-in claim), `--select/--new-tab/--new-window`, D-Bus activation, `smb/nfs/sftp` scheme handler (N10) | Impl. Obs: m1-xdg-open, m1-dbus-cli | WIN-S01, WIN-S02, WIN-S09, WIN-N08 |
| F20 | Job progress in Plasma tray (B5), notifications, resume/network-change recheck (`xx_sys::wake`) | Impl. Obs: polish-b5, `jobview_fake` | WIN-S10, WIN-S11 |
| F21 | Devices: udisks2 mount/unmount/eject with busy reporting, LUKS unlock, free space, drive label rename, Format, Drive tools (SMART/fstrim/scrub), USB ZFS pools | Impl. Obs: format-drive (2 real sticks), drive-tools, `udisks_fake`. **Open on Linux:** manual removable/LUKS verification | WIN-H01–H08 |
| F22 | Network: Connect to Server, SMB through GVfs, NFS **read-only** through GVfs, native SFTP over FUSE, share picker, favourites/recent servers, sign-in with GVfs-stored passwords, disconnect, dropped connection (N9), friendly names, FUSE/gvfs mount discovery | Impl (N6/N7/N9/N10 2026-12-04, recent). Obs: `network_mounts` tests, share-*.sh, [spikes/shares/RESULTS.md](../../../xxplorer/spikes/shares/RESULTS.md). **Open:** SMB on `mars` | WIN-N01–N08 (SFTP = D3) |
| F23 | Send to: drives, other pane, Desktop link, KDE Connect, Bluetooth | Impl. Obs: send-to.sh, `kdeconnect_fake` | WIN-S12 |
| F24 | Archives/Extract: libarchive + 7z/unrar fallbacks, passwords, split sets, encodings, console, Test; Compress zip/tar.* | Impl E0–E5. Obs: [crates/xx-ops/tests/extract.rs](../../../xxplorer/crates/xx-ops/tests/extract.rs), extract-e*.sh. **Open:** owner KWin run | WIN-A01–A05 |
| F25 | Disk Usage: view, `xxdu` app, ncdu JSON, scan cache, Clean up tab | Impl D0–D5. Obs: du-view, xxdu-standalone. **Open:** owner checks | WIN-U01–U04 |
| F26 | Disk Imager: [plan-imager.md](../../../xxplorer/plan-imager.md) | **Partial: I0/I1 headless engine only.** I2 is current. No udisks plumbing, no UI (`xx_image` isn't a dependency of xx-ui), Flash boards are mockups only | WIN-I01 (headless tests); WIN-I00 and WIN-I02 become parity work if Linux gains the corresponding feature |
| F27 | Diagnostics: `XXPLORER_LOG`, B7 error/offline alerts, About with commit | Impl. Crash log path in §8.3 not confirmed in code | WIN-K04 |
| F28 | Accessibility: AccessKit roles; AT-SPI exported Details on KWin | Partial. Orca/Accerciser unverified ([spikes/m2-a11y/RESULTS.md](../../../xxplorer/spikes/m2-a11y/RESULTS.md)) | WIN-X06 |
| F29 | Test hooks: D-Bus `Locations`, private-bus e2e, design screenshot scripts | Impl | WIN-S01, WIN-CI03 |
| F30 | Install: [assets/](../../../xxplorer/assets/) `.desktop`, D-Bus services, `install-local.sh` | Impl. AUR package planned | WIN-K01–K03 |

**Future (tracked, not parity):**
- [docs/phone-backlog.md](phone-backlog.md) PH0–PH16.
- Polish B22–B26.
- Shares N11–N19.
- Settings S4–S41 except those marked Done.
- Embedded terminal.
- polkit admin mode.
- Comments/ratings.
- Expandable rows and group-by. I didn't find these in code, so they aren't claimed.
- Imager I2–I5.

Each of these gets a Windows story when it ships on Linux.

---

## 4. Windows behaviour requirements

Every row is a constraint that the stories must meet and a test that has to prove it. "Unverified" marks assumptions that the named test or spike settles.

| Behaviour | Requirement and approach | Unverified tradeoff | Test |
|---|---|---|---|
| Long and verbatim paths | Do I/O with `\\?\` forms (std adds these for long absolute paths). Display without the prefix. The app manifest declares `longPathAware`. | Shell APIs (`ShellExecuteExW`, `IFileOperation`, `SHParseDisplayName`), `CreateProcess` working directory and external tools may still cap at MAX_PATH even with the registry opt-in. Each call site must degrade with a named error. | T-PATH-01: 300- and 32,000-character trees through copy/trash/open/extract/search/DU |
| UNC and drive-relative names | Parse `\\server\share`, `\\?\UNC\`, `C:foo` (per-drive cwd), `\foo`. Refuse `\\.\` device paths in user input. `cwd.join` in main.rs must not mis-resolve. | — | T-PATH-02: argv table test |
| UTF-16 and `OsStr` | Never `as_encoded_bytes` for persistence (its encoding is unspecified). The Windows path codec is UTF-16 code units, which keeps unpaired surrogates. Display is lossy with a marker. | — | T-NAME-01: an unpaired-surrogate file survives list/rename/copy/journal/undo |
| Reserved names and ADS | Validate new names: CON, PRN, AUX, NUL, COM¹–⁹, LPT¹–⁹ (with and without extension), trailing dot or space, `:<>"/\|?*`, control characters. Existing such names (made through `\\?\`) must stay operable. A `:` is never parsed as a stream from user input. | Exact reserved-name behaviour varies by Windows build. Test both rules. | T-NAME-02 |
| Case sensitivity | Default NTFS is case-insensitive. Per-directory case sensitivity (`FILE_CASE_SENSITIVE_INFO`) must be queried. Equality uses `CompareStringOrdinal(ignoreCase)`, which follows NTFS upcase, not Unicode folding. Case-only rename must work: `a.txt`→`A.txt` is the same file, not a conflict. | FAT/exFAT/SMB case-only rename may need two steps. | T-CASE-01..04 on NTFS, case-sensitive dir, FAT32, exFAT, SMB |
| Sharing and access failures | Map 5/32/33 and others. Name the holder through Restart Manager. Retry Defender/indexer transient locks with bounded backoff. A read-only attribute is not an ACL denial. | Restart Manager may not see services or other sessions. | T-LOCK-01: a handle held without `FILE_SHARE_DELETE` |
| Reparse points | Open with `FILE_FLAG_OPEN_REPARSE_POINT`. Never traverse symlinks, junctions or mount points in delete/DU/search/merge. Treat cloud placeholders, AppExecLinks and WSL links as opaque. Never hydrate a placeholder for thumbnails, content search, hashing, gallery or DU. | Detecting placeholders by attribute (`RECALL_ON_DATA_ACCESS`) needs a OneDrive test machine (manual). | T-REPARSE-01: junction loop. T-CLOUD-01 is manual. |
| Volume and file identity | Identity = volume serial + `FILE_ID_128` (`GetFileInformationByHandleEx(FileIdInfo)`) + size, mtime and ctime. FAT and some SMB IDs are weak, so tighten rechecks. Use `\\?\Volume{GUID}\` across letter changes. | — | T-ID-01: rename-swap TOCTOU |
| Atomic no-overwrite | Publish with `FileRenameInfoEx` and no replace (or `MoveFileExW` without `REPLACE_EXISTING`). **No `RENAME_EXCHANGE`**, so a confirmed overwrite becomes a journaled quarantine→publish→cleanup. | `ReplaceFileW` atomicity is not assumed. The quarantine must recover at every crash point. | T-OPS-01: kill at each step |
| Cross-volume moves | `ERROR_NOT_SAME_DEVICE` routes to the existing copy, verify, quarantine and delete path. | — | T-OPS-02 |
| Durability | `FlushFileBuffers` on the file and the directory handle. Removable FAT with write caching and SMB are recorded as "can't confirm", like GVfs `cached_writes`. | Directory flush semantics differ by filesystem. | T-DUR-01: power-cut simulated by VHDX detach |
| Undo journal and Recycle Bin | Use `IFileOperation` with `FOFX_RECYCLEONDELETE` on an STA worker. Record the recycled item through `PostDeleteItem` for undo. Don't parse `$Recycle.Bin` `$I/$R` as a primary format. | Pre-detecting "this item will be deleted permanently" (network, oversize) is unproven. Must ask, never silently delete. | T-TRASH-01..05 |
| Watcher overflow and renames | ReadDirectoryChangesW overflow must surface as `Change::Rescan`. Renames come as old/new pairs. Watching a removed directory, SMB buffer limits. | `notify`'s Windows overflow mapping is unverified. | T-WATCH-01: 50k creates burst |
| Native shell | `ShellExecuteExW`, `SHAssocEnumHandlers`, `SHOpenWithDialog`. Default apps can't be set programmatically (UserChoice is protected). | — | T-SHELL-01..04 |
| COM apartments | Clipboard, drag-drop and `IFileOperation` need STA threads with message pumps. GPUI's own OLE init on the UI thread is unverified. Heavy COM runs on dedicated STA workers, never blocking the UI. | — | WIN-B07 spike, T-COM-01 |
| Virtual objects | `FileGroupDescriptorW`/`FileContents` streams (Outlook, browsers, zip folders) feed staged job sources. | — | T-VIRT-01 |
| Drive and share removal, flaky SMB | Release handles on `DBT_DEVICEQUERYREMOVE`. Cancel blocked I/O (`CancelSynchronousIo`). Keep N9 behaviour (watches added off-thread already). | — | T-REMOVE-01: Dismount-VHD mid-copy. T-SMB-01: share drop |
| Removable-disk imaging, UAC | Follow-on only. Elevated writer helper per operation, lock and dismount every volume, refuse system/fixed disks. App runs `asInvoker`. | — | WIN-I00 |
| Secrets | xxplorer stores none, as on Linux. SMB "Remember" uses a Credential Manager entry consumed by the SMB client. DPAPI is not needed unless D3 adds stored SFTP secrets. | — | T-SEC-01: scan process command lines and logs for the password |
| Config and migration | Config and roaming-safe data in `%APPDATA%\xxplorer`. State, journals, cache and logs in `%LOCALAPPDATA%\xxplorer`. Versioned schemas. | — | T-MIG-01 |
| Offline | Offline shares, offline placeholders and BitLocker-locked volumes show B7 alerts, not hangs. | — | T-OFF-01 |
| DPI, input, UIA | PerMonitorV2, mixed-DPI moves, IME, AltGr collisions, XButtons, UIA via AccessKit. | — | WIN-X02..X06 |
| Mark of the Web | Preserve `Zone.Identifier` on copy. Propagate it from an archive to extracted files. Launch only through ShellExecute so SmartScreen applies. | — | T-MOTW-01 |
| NTLM leakage | Never resolve remote UNC targets or icons from `.lnk`/`.url`/`desktop.ini` during passive listing, preview or thumbnailing. | — | T-LEAK-01: SMB capture shows no outbound auth |

---

## 5. Epics and stories

Priority: **P0** blocks Alpha, **P1** blocks Beta, **P2** blocks parity/GA, **P3** is follow-on. Effort (proposal): S ≤ 3 days, M ≤ 2 weeks, L ≤ 4 weeks, XL > 4 weeks.

### E0 Governance

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| WIN-001 | Amend [plan.md](../../../xxplorer/plan.md) §1.2/§9/§11 for the Windows port. Link this backlog and its release gates. | P0 | S | — | §11 records the Windows port decision and links to this ledger and §7. |
| WIN-002 | Decision register D1–D20 (§8), each closed before its gate. | P0 | S | 001 | Each decision has a §11 row with an owner role. |
| WIN-003 | Land mkit PRs #3–#8, bump `MKIT_REV` and `rev` together, drop the local `[patch]` need. | P0 | M | — | A clean clone without [.cargo/config.toml](../../../xxplorer/.cargo/config.toml) builds. B2 tooltips render. Linux CI green. |

### E1 Build and dependency gating

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| WIN-B01 | Move wl-clipboard-rs, wayland-*, fuser, gio, zbus and Linux rustix features under `[target.'cfg(target_os="linux")']` (or `cfg(unix)` where macOS applies). Exclude or gate the `spikes` member on Windows. | P0 | M | 003 | `cargo tree --target x86_64-pc-windows-msvc` lists none of them. The Linux `cargo tree -e normal` resolution set is unchanged. |
| WIN-B02 | Per-crate `sys/{unix,windows}.rs` seams. One headless `xx-winapi` crate holds the audited Win32/COM unsafe code. No GPUI in it. | P0 | M | B01 | The GPUI rule in [AGENTS.md](../../../xxplorer/AGENTS.md) still holds (`cargo tree -i gpui-pre` shows only xx-ui and xxplorer). |
| WIN-B03 | Pin `windows`/`windows-sys` exactly to the version GPUI resolves. Add Windows targets to deny.toml `[graph]`. | P0 | S | B07 | `cargo tree -d --target …windows…` shows one `windows` version. cargo-deny passes. |
| WIN-B04 | SQLite `bundled` for Windows only. | P0 | S | B01 | Builds on a clean runner. SQLite version logged in About. |
| WIN-B05 | libarchive for Windows (D5): pinned version and codecs, `#[link]` made target-conditional, licence inventory. | P0 | L | D5 | All [crates/xx-archive](../../../xxplorer/crates/xx-archive) tests pass on Windows. `archive_version_string` equals the pin. |
| WIN-B06 | Windows `cargo check/test` allowlist, growing to the full workspace. Candidates for first (unverified): xx-watch, xx-preview, xx-image. | P0 | M | B01 | The CI allowlist only grows. The full workspace is green at Alpha. |
| WIN-B07 | Spike `spikes/win-gpui/RESULTS.md`: the xx-ui shell window on pinned gpui-pre. Check drop-in, drag-out, `open_url(file://)`, text clipboard, IME, CSD hit-test and Snap, AccessKit to UIA, OLE init. | P0 | M | B01 | RESULTS lists a verdict per capability, with an upstream-patch plan for any gap. |
| WIN-B08 | Resource and manifest: icon, version info, `longPathAware`, PerMonitorV2, `asInvoker`, supportedOS. | P0 | S | B06 | `mt.exe`/sigcheck dump shows each entry. |

### E2 Path and identity model

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| WIN-P01 | `xx_core` Windows path helpers: display vs I/O form, UNC, drive-relative, device-path refusal, name validation. | P0 | M | B02 | T-PATH-01/02 and T-NAME-02 pass. No `\\?\` is visible in the UI. |
| WIN-P02 | `same_name` with per-directory case query, used by conflicts, keep-both, merge, extract and rename. | P1 | M | P01 | T-CASE-01..04. |
| WIN-P03 | Windows `Stamp`/identity (volume serial + `FILE_ID_128` + times), with a weak-identity flag. | P0 | M | B02 | T-ID-01. Recheck refuses a swapped file. |
| WIN-P04 | Entry metadata: attributes, reparse tag, owner SID. `owner/group/mode` become optional on Windows. Attribute and Owner columns. | P0 | M | P03 | List columns render. Sorting is stable. Linux Entry tests unchanged. |
| WIN-P05 | Hidden rules: HIDDEN and SYSTEM attributes, dotfile rule per D11. | P1 | S | P04 | The S1 settings e2e equivalent passes. |
| WIN-P06 | Reparse and placeholder policy across ops, DU, search, thumbnails and meta. | P0 | M | P04 | T-REPARSE-01. A placeholder hydration counter stays at 0 (manual T-CLOUD-01). |

### E3 Persistence and configuration

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| WIN-C01 | Tagged path codec replacing raw-byte persistence: journal `tree::Bytes`, session BLOBs, views, frecency, tags, pinned, searches, servers, DU cache, gallery index. | P0 | L | P01, R02 | Linux golden fixtures are byte-identical. T-NAME-01 round trip. |
| WIN-C02 | One `dirs` seam (Known Folders on Windows) replacing scattered `XDG_*` reads. | P0 | M | B02 | The location table in §4 holds. Linux paths unchanged (test). |
| WIN-C03 | Schema versions and migration with backup. Clear downgrade refusal. | P1 | M | C01 | T-MIG-01: an alpha→beta upgrade keeps settings, session and pending jobs. |
| WIN-C04 | Windows settings surface: hide Linux-only options (service menus, Plasma, `.hidden` wording), add Windows equivalents. | P1 | M | C02 | Every Settings page is reviewed. No dead toggles. |

### E4 File-operation engine ([crates/xx-ops](../../../xxplorer/crates/xx-ops))

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| WIN-O01 | Windows `Dir`/`PinnedDir`: handle-relative (D13), no-follow, staging `.xxpart-*` marked hidden and not indexed. | P0 | XL | P03, C01 | The existing ops test suite, ported, passes on NTFS. |
| WIN-O02 | No-replace publish and folder claims, with FAT/SMB quirk detection. | P0 | L | O01 | T-OPS-01. Never overwrites. |
| WIN-O03 | Confirmed overwrite through journaled quarantine. | P0 | L | O02 | Kill at every step recovers. One of old or new is always under a recoverable name. |
| WIN-O04 | Durability and the "can't confirm" flag. | P0 | M | O01 | T-DUR-01. |
| WIN-O05 | Copy fidelity: times including creation, attributes, ADS including `Zone.Identifier`, sparse, EFS warning, ACL policy (Explorer: inherit on copy, keep on same-volume move), dropped-metadata report. ReFS block cloning optional. | P0 | L | O01 | T-MOTW-01. Fidelity matrix per filesystem. |
| WIN-O06 | Cross-volume move. Quota-aware free space with cluster rounding. | P0 | M | O02 | T-OPS-02. Preflight refuses before the first write. |
| WIN-O07 | Win32 error taxonomy, holder names, bounded transient retry. | P0 | M | O01 | T-LOCK-01. "Skip all N like this" works. |
| WIN-O08 | Permanent delete: read-only handling after confirmation, no reparse follow. | P0 | M | P06 | T-REPARSE-01: the target outside the tree is untouched. |
| WIN-O09 | Create link: symlink when allowed, else `.lnk` shortcut. Undo. | P1 | M | O02 | Behaviour asserted with and without Developer Mode. |
| WIN-O10 | AttributeJob on Windows: journaled recursive attribute edits. ACL edits per D10. | P1 | M | O01 | Retry/Skip after a crash, as in [crates/xx-ops/tests/attributes.rs](../../../xxplorer/crates/xx-ops/tests/attributes.rs). |
| WIN-O11 | New file from ShellNew and the Templates known folder. | P1 | S | S04 | The New ▸ menu lists system templates. |
| WIN-O12 | Port the fault-injection suite: Win32 codes, TerminateProcess resume, `flock`→`LockFileEx`, non-inheritable handles. | P0 | M | O01 | ENOSPC/EIO/EACCES analogues and kill-resume pass in CI. |
| WIN-O13 | Inline and batch rename on Windows, including case-only. | P1 | S | P02 | T-CASE-02. |

### E5 Recycle Bin and undo

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| WIN-T01 | `Trash` seam. Windows backend on an STA worker with no shell UI. Record the recycled item. | P0 | L | O01, B07 | T-TRASH-01. Undo restores the original path. |
| WIN-T02 | Recycle Bin view (original location, date deleted), restore, empty with our confirmation. | P1 | L | T01 | B8 columns equivalent. T-TRASH-02. |
| WIN-T03 | No-recycle destinations ask "Delete permanently?". | P0 | M | T01 | T-TRASH-03 on SMB and an oversize item. Never silent. |
| WIN-T04 | Persistent undo with Windows identities across restart. | P1 | M | T01, C03 | Ctrl+Z after restart passes (m4-ops equivalent). |
| WIN-T05 | Explorer interop both ways. | P1 | S | T02 | T-TRASH-04/05. |

### E6 Listing and watching

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| WIN-L01 | Streaming listing without a per-entry open. | P0 | M | P04 | Benchmark B-LIST meets the budget. |
| WIN-L02 | Watcher verification: overflow, renames, deletion and prompt release of watched handles. Extend the test to SMB when that backend lands. | P0 | M | L01 | T-WATCH-01 passes locally at Alpha. Closing a watch releases its handle. WIN-H03 verifies physical eject, and WIN-N01 verifies SMB. |
| WIN-L03 | Network refresh fallback and cancellable blocked I/O. | P1 | M | L02 | T-SMB-01: the UI stays responsive (frame-time probe). |
| WIN-L04 | Volume info and free space. Mount-point detection replaces `st_dev`. | P0 | S | P03 | Status bar free space matches `GetDiskFreeSpaceExW`. |

### E7 Shell integration

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| WIN-S01 | Single instance over a per-user, per-session named pipe with a DACL, remote clients rejected, foreground handoff. `Locations` hook. Own pipe for `xxdu`. | P0 | M | C02 | m1-dbus-cli equivalent passes in under 100 ms. A second user's process can't connect. |
| WIN-S02 | CLI: `--select/--new-tab/--new-window`, `file:` UNC, drive-relative. | P0 | S | P01, S01 | argv table test. |
| WIN-S03 | Open, Open with (with icons), Choose another app. Show the current default. No programmatic default setting. | P0 | L | B07 | T-SHELL-01..03. |
| WIN-S04 | Kind and MIME mapping (D20): associations, friendly type name, PerceivedType, content sniffing. | P1 | M | D20 | The Kind column and archive detection agree with the Linux fixtures. |
| WIN-S05 | Shell icons for Open with and the "System" icon style. | P1 | M | S03 | Screenshot test at 100% and 200%. |
| WIN-S06 | Executables policy for PE/script types. ShellExecute only. Never `cmd /c` with untrusted arguments. | P1 | S | S03 | The S24 e2e equivalent passes. SmartScreen appears for a MOTW-marked exe (manual). |
| WIN-S07 | Terminal (wt → PowerShell → cmd), address-bar commands, `shell:` Known Folder names. | P1 | S | S03 | Each command opens in the folder. Tools resolved to absolute paths. |
| WIN-S08 | Spike, then implement, shell context-menu verbs (equivalent of KDE service menus, D8). | P2 | L | D8 | Static verbs plus at least one IExplorerCommand handler invoked. A crashing handler doesn't kill the UI. |
| WIN-S09 | Opt-in, reversible "Open folders with xxplorer" (per-user verb). Revert restores Explorer. | P2 | M | K01 | Registry diff is exactly as documented. Uninstall removes it. |
| WIN-S10 | Taskbar progress, toasts with actions. In-app job cards unchanged. | P1 | M | K01 | B5/N9 equivalence tests. |
| WIN-S11 | Resume and network-change recheck. | P2 | S | N03 | The share banner clears after resume. |
| WIN-S12 | Send to: drives, other pane, Desktop shortcut (`.lnk`), Bluetooth (Windows' own sender). KDE Connect spike. | P2 | M | O09 | send-to equivalent passes. KDE Connect verdict recorded. |

### E8 Clipboard and drag-and-drop

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| WIN-D01 | File clipboard: CF_HDROP, Preferred DropEffect, Shell IDList, text. Cut and paste handshake with Explorer. | P0 | L | B07 | m4-clipboard equivalent with Explorer, both directions, copy and cut. |
| WIN-D02 | Virtual-file paste and drop into the job engine. | P1 | L | D01, O02 | T-VIRT-01 (Outlook manual, browser image automated). |
| WIN-D03 | Drop in from Explorer, Explorer modifier semantics or the Dolphin-style menu setting, spring-loading. | P0 | M | B07 | B9 equivalent passes. |
| WIN-D04 | Drag out to Explorer, browsers and mail. Record the drop effect. | P1 | L | B07 | Upload into a browser and drop into Explorer both verified. |
| WIN-D05 | Integrity-level (UIPI) drag message. | P2 | S | D03 | Dragging to an elevated app shows an explanation. |

### E9 Thumbnails, preview and metadata

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| WIN-V01 | Thumbnail helper under a Job Object (512 MB, 20 s CPU, kill-on-close, low priority, no error dialogs). | P0 | M | B06 | A malicious-image fixture kills the helper, not the UI. |
| WIN-V02 | Shell thumbnail providers inside the helper's STA. Cache decision D7. Network and cloud off by default. | P1 | L | V01, D7 | Video, PDF and Office thumbnails appear. No hydration. |
| WIN-V03 | Quick Look, inspector and rich previews on Windows. | P1 | M | V01 | m5-preview-tour and rich-previews equivalents. |
| WIN-V04 | xx-meta tool lookup through PATHEXT, identity cache key. | P1 | S | P03 | media-columns equivalent. |
| WIN-V05 | Properties: size on disk, attributes, effective access, native "Advanced security…" (D10), checksums, folder totals. | P1 | L | U01, D10 | properties-tabs equivalent. |
| WIN-V06 | Permissions doctor Windows causes (ACL, read-only, sharing, Controlled Folder Access, protected locations, offline, locked BitLocker). | P2 | L | O07 | One fixture per cause, each with the right explanation. |

### E10 Search, tags, places, recents

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| WIN-Q01 | Search walker volume-type skip. No placeholder hydration. Long paths. | P0 | M | P06 | [crates/xx-search/tests/search.rs](../../../xxplorer/crates/xx-search/tests/search.rs) passes on Windows. |
| WIN-Q02 | Windows Search index backend. Auto falls back to a walk. Indexer state shown. | P2 | L | Q01 | search-index equivalent. Results marked "from index". |
| WIN-Q03 | Tags per D4, with reverse index and colours. | P2 | M | D4 | m7-tags equivalent. Fidelity across filesystems reported. |
| WIN-Q04 | Places file, Known Folder defaults, optional Quick Access import (spike). | P1 | M | C02 | polish-b12 equivalent. |
| WIN-Q05 | Recent from the Windows Recent `.lnk` folder, with no network resolution. Honour privacy settings. | P2 | M | P01 | m7-recent equivalent. Recent turned off in Windows means empty. |
| WIN-Q06 | Saved searches, frecency, palette, pinned files, My Computer (drives and mapped shares), Gallery (Pictures and Camera Roll). | P1 | M | C02, H01 | my-computer and gallery equivalents. |
| WIN-Q07 | Folders tree roots: This PC, drives, Home. | P1 | S | H01 | folders-tree equivalent. |

### E11 Devices

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| WIN-H01 | Volumes, bus type, arrival and removal. | P1 | M | B02 | A USB stick appears within 2 s (CI uses a VHD). |
| WIN-H02 | Mount and unmount mapping: offline/eject; letterless volumes explained. | P2 | S | H01 | Documented substitution test. |
| WIN-H03 | Safe eject with handle release and veto reporting. | P1 | M | H01, L02 | T-REMOVE-02: the veto names the process. |
| WIN-H04 | BitLocker To Go unlock through the system UI. LUKS shown as unreadable (spike). | P2 | M | H01 | A locked stick unlocks. The passphrase never touches xxplorer logs. |
| WIN-H05 | Drive label rename (elevated helper only if required). | P2 | S | K01 | Label rename equivalent. |
| WIN-H06 | Format (D9): FAT32/exFAT/NTFS, typed confirmation, identity recheck, system disk refused. ext4/Btrfs/XFS/ZFS shown as unavailable with a reason. | P2 | L | D9, K01 | format-drive equivalent on two sticks. |
| WIN-H07 | Drive tools: health, Optimize, Check (D9). | P2 | M | D9 | drive-tools equivalent. |
| WIN-H08 | USB ZFS pools: detect and explain. OpenZFS-on-Windows spike. | P3 | S | — | Message shown. Nothing written. |

### E12 Network

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| WIN-N01 | SMB Connect to Server: sign-in sheet, guest, Remember through Credential Manager, wrong-password loop. | P1 | L | S01 | share-n3-n4-n8 equivalent. T-SEC-01. |
| WIN-N02 | Share picker; NFS exports through `xx_sys::nfs`. | P1 | M | N01 | share-picker equivalent. |
| WIN-N03 | Disconnect, dropped and recovered connections. | P1 | M | L03 | N8/N9 equivalence. |
| WIN-N04 | Safe copies onto SMB: share probe ported, quirks recorded. | P1 | M | O02 | [crates/xx-ops/examples/share-probe.rs](../../../xxplorer/crates/xx-ops/examples/share-probe.rs) passes against Samba and Windows SMB. |
| WIN-N05 | NFS read-only through the Windows NFS client when present; otherwise instructions, never an auto-install. | P2 | M | N02 | share-nfs equivalent on Pro/Enterprise. |
| WIN-N06 | SFTP per D3: host-key dialog, OpenSSH config and agent, writes through the job engine. | P2 | XL | D3 | m6-network equivalent, including a staged copy onto SFTP. |
| WIN-N07 | Existing mounts as Network places (mapped drives, WebDAV, WinFsp/rclone, sync roots). | P2 | M | H01 | Each kind appears. |
| WIN-N08 | Opt-in `smb:`/`nfs:`/`sftp:` URL handlers per user. | P2 | S | K01 | N10 equivalent. Removed on uninstall. |

### E13 Archives and Extract

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| WIN-A01 | libarchive reader with wide names and code-page options. | P0 | L | B05 | [crates/xx-ops/tests/archives.rs](../../../xxplorer/crates/xx-ops/tests/archives.rs) and [extract.rs](../../../xxplorer/crates/xx-ops/tests/extract.rs) pass on Windows. |
| WIN-A02 | Extraction safety: `..\`, `C:\`, `\\?\`, UNC, ADS, reserved names, case collisions, no reparse creation, MOTW propagation. | P0 | M | A01, P01 | A hostile-archive corpus produces nothing outside staging. |
| WIN-A03 | 7z.exe and unrar.exe fallbacks. Password through stdin verified. | P1 | M | A01 | extract-e4-password equivalent. The password never appears in a command line. |
| WIN-A04 | Compress on Windows (UTF-8 zip flag). | P1 | S | A01 | Round trip with Explorer's zip folder. |
| WIN-A05 | Extract dialog, console, Test, split sets: end-to-end. | P1 | S | CI03 | extract-e2..e5 equivalents. |

### E14 Disk Usage

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| WIN-U01 | Windows `xx_du::Fs`: batched directory info, allocated size, hard links counted once, no reparse following, online-only class. | P1 | L | P06 | [crates/xx-du/tests](../../../xxplorer/crates/xx-du/tests) pass. Totals reconcile with fixtures. |
| WIN-U02 | Volume boundaries. System areas handled. Deleting OS-protected paths refused. | P1 | M | U01 | The `C:\Windows` delete action is disabled (test). |
| WIN-U03 | `xxdu` on Windows over pipe IPC. ncdu JSON surrogate policy. | P2 | M | S01, C01 | xxdu-standalone equivalent. Export→import is identical. |
| WIN-U04 | Clean-up classes for Windows developer trees. | P2 | S | U01 | Tests in [crates/xx-du/src/devclean.rs](../../../xxplorer/crates/xx-du/src/devclean.rs) extended. |

### E15 Disk Imager

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| WIN-I01 | Run the headless `xx-image` tests on Windows. | P1 | S | B06 | All I1 tests pass. |
| WIN-I00 | Windows imager feasibility spike: elevated writer, volume lock and dismount, identity, and refusal to write to system disks. | P3 → P2 if Linux I3 ships before GA | L | I01 | Record disposable-drive safety and verification results before implementing the corresponding Windows workflow. |
| WIN-I02 | Port each shipped Linux imager entry point, Flash view and standalone app as applicable. | P3 → P2 if the matching Linux UI ships before GA | XL | I00 | End-to-end runs on disposable drives cover target identity, removal, cancellation, write verification and safe refusal. A spike alone does not satisfy the parity gate. |

### E16 UI chrome, DPI, input, accessibility

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| WIN-X01 | Chrome per D2: caption buttons, drag regions, Snap Layouts. | P0 | M | B07, D2 | Snap flyout appears on maximize hover. Design screenshots reviewed. |
| WIN-X02 | DPI and text scaling (B13 equivalent), mixed-DPI moves. | P1 | M | X01 | Screenshots at 100–200%. Nothing blurry. |
| WIN-X03 | Light/dark, accent, contrast themes. | P1 | M | X01 | Live switching test (polish-b13 equivalent). |
| WIN-X04 | IME, AltGr, Alt key, XButtons, touchpad zoom, touch. | P1 | M | B07 | Japanese IME rename. Polish AltGr+A doesn't trigger a shortcut. |
| WIN-X05 | Keymap defaults (D11). Reserved Win+ combinations excluded. | P1 | S | D11 | Every preset applies cleanly (existing GPUI test, run on Windows). |
| WIN-X06 | UIA: Narrator, NVDA, Accessibility Insights on list, tree, dialogs and menus. Keyboard-complete operation. | P1 | L | B07 | FastPass shows no critical failures. A scripted screen-reader walk is recorded. |
| WIN-X07 | Font fallback (CJK, emoji, RTL names). | P2 | S | B07 | Glyph fixture screenshot. |

### E17 Packaging and release

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| WIN-K01 | Per-user installer (D6) with xxplorer, its thumbnailer and an AUMID shortcut. Include xxdu and the narrowly scoped elevated helper once their Windows stories are done. | P1 | L | D6 | Installs without UAC. The helper prompts only for format and drive tools. |
| WIN-K02 | Authenticode on all binaries, timestamped, CI signing in a protected environment, SBOM. | P1 | M | K01 | `signtool verify /pa` passes on every artifact. |
| WIN-K03 | Upgrade keeps data and pending journals. Uninstall removes binaries and registrations and keeps user data unless the user opts out. | P1 | M | K01, C03 | T-INST-01..03. |
| WIN-K04 | Panic hook, local logs, local-only minidumps, redacted "Save diagnostics". | P1 | S | C02 | A forced panic writes a log. Nothing is uploaded. |
| WIN-K05 | winget manifest. | P3 | S | K02 | — |

### E18 CI and validation

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| WIN-CI01 | Windows job: pinned image, 1.98.0-msvc, fmt/clippy/test `--locked`, cargo-deny with Windows targets. | P0 | M | B06 | Required check on PRs. |
| WIN-CI02 | Filesystem matrix and failure injection on VHDX and SMB (§6.2). | P1 | L | CI01 | The matrix runs nightly. Results archived. |
| WIN-CI03 | UI e2e harness: `Locations` pipe plus a pinned UIA driver, ports of [scripts/e2e](../../../xxplorer/scripts/e2e). | P1 | L | S01, X06 | At least the m1/m3/m4/m5/m7 equivalents green. |
| WIN-CI04 | Clean-VM installed and signed smoke, including an upgrade from the previous gate build. | P1 | M | K02 | T-INST-* recorded with artifact hashes. |
| WIN-CI05 | Benchmarks (§6.4), with a >10% regression gate. | P2 | M | CI01 | Baselines recorded on the reference VM. |
| WIN-CI06 | Fuzz targets: path parser, `.lnk`, archive names, xbel/toml, argv. | P2 | M | CI01 | 1 CPU-hour per target with no crash before GA. |

### E19 Non-regression

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| WIN-R01 | The Linux CI job stays a required check on every port PR. | P0 | S | — | Never red on main. |
| WIN-R02 | Golden Linux persistence fixtures (journals, session, views, tags, frecency, DU cache) from the pre-port code. | P0 | M | — | Fixtures written by the pre-port code recover and load after the port. |
| WIN-R03 | Owner reruns Linux e2e and the dogfood checklist at each gate (KWin, private bus). | P0 | S | — | Run log in [docs/dogfood.md](../../../xxplorer/docs/dogfood.md). |
| WIN-R04 | macOS: keep the `xx_sys::format` diskutil tests passing and update [docs/port-macos.md](../../../xxplorer/docs/port-macos.md) where seams change. Optional headless `cargo check` on macOS. This does not claim macOS support. | P2 | S | B02 | Tests green. Checklist cross-references the new seams. |

---

## 6. Validation plan

### 6.1 Build and CI (proposal)

- **Targets.** `x86_64-pc-windows-msvc` is primary. `aarch64-pc-windows-msvc` builds in CI from Beta and ships at GA only if D1 confirms a test machine.
- **Runner.** A pinned GitHub Windows image label (for example `windows-2025`), with the toolchain from [rust-toolchain.toml](../../../xxplorer/rust-toolchain.toml) and `--locked`.
- **No scripts from untrusted trees.** Fixtures are built by checked-in PowerShell that runs from `scripts/win/` with explicit paths.

### 6.2 Filesystem, share and failure matrix (WIN-CI02)

| Axis | Cases |
|---|---|
| Volumes | NTFS (default), NTFS with a case-sensitive directory, ReFS/Dev Drive (where the image allows), FAT32, exFAT. All as VHDX attached by the CI admin; the app itself runs `asInvoker`. |
| Shares | `\\localhost\share` (Windows SMB), Samba on a Linux VM or container, a share with no recycle bin, a guest share, a read-only share |
| Paths | Over 260 characters, about 32k, unpaired surrogates, reserved names created through `\\?\`, trailing dot or space, ADS, junction loop, symlink to outside the tree |
| ACL | Deny-write via `icacls`, deny-delete, inherited vs explicit, read-only attribute |
| Failure injection | Small-VHDX disk full; `Dismount-VHD` mid-copy and mid-publish; SMB service stopped or firewalled mid-copy; a handle held without share-delete; TerminateProcess at journal checkpoints; Defender-style lock simulated by a delayed-close handle |
| Invariants (all cases) | No partial file under the final name; the journal recovers; undo is correct; no silent permanent delete |

### 6.3 Accessibility, shell interaction, install, privacy, input safety

- **Accessibility.** UIA tree snapshot tests (role, name, state for list rows, tree items, dialogs), Accessibility Insights FastPass, and Narrator/NVDA manual scripts per gate.
- **Native shell.** Open, Open with, Choose another app, Recycle Bin interop, clipboard and drag-drop with Explorer, Edge/Chrome upload, Outlook attachment drop (manual), toasts.
- **Install lifecycle.** Fresh VM install → launch → copy → recycle → restore → upgrade → uninstall. Assert `%APPDATA%`/`%LOCALAPPDATA%` are preserved, registrations are removed, and Explorer settings are untouched (registry diff).
- **Privacy.** No network calls without a user action (an outbound-connection monitor during the smoke run). No telemetry. Logs contain no file contents. Windows' recent-files privacy setting is honoured.
- **Defensive input.** Hostile archives, `.lnk`/`.url` with remote UNC (T-LEAK-01), malicious images in the helper, oversized `desktop.ini`, argv injection to `.bat` tools.

### 6.4 Proposed benchmarks

These are targets, not measurements. Measure them on a reference Windows 11 x64 VM with Defender on, and record the baseline at Beta.

| Benchmark | Proposed gate |
|---|---|
| Cold start to first painted folder | Plan §8.1 budget (< 200 ms), or an owner-accepted deviation recorded in §11 |
| 100k-entry NTFS folder first paint / fully sorted | < 100 ms / < 800 ms (§8.1) |
| Local copy throughput vs `CopyFile2`/robocopy | Within 10% (Linux uses 5% vs `cp`; Defender variance justifies the proposal) |
| Recycle 10k files | Baseline at Beta; ≤ 10% regression after |
| Watcher latency | Change visible ≤ 250 ms |
| DU scan of `C:\Users` | Baseline at Beta; ≤ 10% regression |
| Idle CPU | ~0%; no timers when nothing changes |

### 6.5 Non-regression and macOS

- **Linux:** WIN-R01..R03 on every gate.
- **macOS:** only WIN-R04. The diskutil builder stays tested and port-macos.md stays accurate. No macOS runtime claim is made.

### 6.6 Deliberate Windows substitutions and their user-visible equivalence tests

| Linux mechanism | Windows substitute | Equivalence test |
|---|---|---|
| freedesktop Trash | Recycle Bin through `IFileOperation` | Trash → visible in Explorer's Recycle Bin → restore in xxplorer → Ctrl+Z after restart |
| ext-data-control clipboard | OLE CF_HDROP + DropEffect | Cut in xxplorer, paste in Explorer moves the file, and the reverse |
| `org.freedesktop.FileManager1` | None (other apps call Explorer). Opt-in verb WIN-S09. | Documented gap. "Open folders with xxplorer" verb opens xxplorer at the folder |
| D-Bus single instance | Named pipe | Second launch `--select X` opens a tab in under 100 ms with X selected |
| systemd scopes + xdg-activation | ShellExecuteEx + AllowSetForegroundWindow | Launched app is focused and survives xxplorer exit |
| mimeapps.list default | OS default-app dialog | Changing the default opens the system chooser. Properties shows the new handler |
| KDE service menus | Shell verbs (D8) | A registered verb (for example 7-Zip) appears and runs |
| freedesktop thumbnail cache / `.thumbnailer` | Helper + shell providers (D7) | A video/PDF/Office thumbnail appears; a malicious image doesn't crash the UI |
| Plasma job view | Taskbar progress + toast | A 10 s copy shows taskbar progress; completion toast when unfocused |
| udisks2 mount/eject | CM eject + handle release | Eject while showing the drive succeeds, or names the blocker |
| LUKS unlock | BitLocker To Go system unlock | A locked stick becomes browsable |
| GVfs SMB + Secret Service | WNet + Credential Manager | Remembered server reconnects without a prompt; the password is in no command line |
| GVfs NFS read-only | Windows NFS client (if installed) | Exports listed; browse; writes refused with the same message |
| FUSE SFTP | D3 choice | Browse, open in an app, copy both ways through the job engine |
| Baloo/plocate | Windows Search index | Indexed query returns results marked "from index"; "Search live" reruns |
| `user.xdg.tags` xattr | D4 choice | A tag survives rename and same-volume move; FAT behaviour reported |
| `recently-used.xbel` | Windows Recent `.lnk` | A file opened in Notepad appears in Recent Files |
| `user-places.xbel` | Own places file (+ optional Quick Access import) | Add/remove place persists across restart |
| pkexec for format and drive tools | Per-operation elevated helper | One UAC prompt per operation; app never elevated |
| `statx`/`getdents64` | Batched directory info | DU totals match the fixture |
| rlimits | Job Object | Helper is killed at the limit |

---

## 7. Release gates

Record the build identifier, artifact hashes and test evidence for each gate. Signed packages are required from Beta onward. Record changes to gate criteria in plan.md §11.

- **G-Alpha (internal; explicitly not parity).**
  - All P0 stories done.
  - Windows CI and Linux CI both green.
  - On a Windows 11 x64 VM: browse, views, tabs, split and session restore work. Local copy/move/rename/new/Recycle work with recovery passing the fault suite on NTFS. Clipboard with Explorer works both ways. Drop-in from Explorer works. Open and Open with work. Archive safety corpus passes.
  - Every unported feature is visible as "Not available on Windows yet (WIN-xxx)" through `xx_core::problem`, never a silent failure.
  - WIN-R02/R03 recorded.
- **G-Beta.**
  - All P1 stories done.
  - Decisions D1–D20 closed.
  - Signed per-user installer passes the clean-VM smoke, including the upgrade from Alpha with data kept.
  - Filesystem/share matrix (NTFS/FAT32/exFAT/SMB) and failure injection green.
  - UIA core flows pass. Benchmark baselines recorded.
- **G-Parity/GA.**
  - All P2 stories done.
  - **Every ledger row F01–F30 has its equivalence test green.** That can be automated, or a recorded manual run on the reference VM tied to an artifact hash.
  - Budgets met, or each deviation accepted in §11.
  - Zero open data-loss or security bugs.
  - Windows dogfood checklist (a fork of [docs/dogfood.md](../../../xxplorer/docs/dogfood.md)) and Linux dogfood both pass.
  - Uninstall/upgrade and privacy reviews done.
  - F26 Disk Imager is held to its Linux status. If I3 or I4 ships on Linux before Windows GA, both WIN-I00 and the matching implementation in WIN-I02 become P2.

**Critical path:** WIN-003 → WIN-B01 → WIN-B07 → WIN-C01 + WIN-P03 → WIN-O01 → WIN-O02/O03 → WIN-T01 → WIN-D01 → WIN-CI01 → **G-Alpha** → WIN-T02 + WIN-K01/K02 → WIN-CI04 → **G-Beta** → WIN-N06 (SFTP) + WIN-S08 → **G-Parity/GA**.

---

## 8. Decisions to make

All Windows OS and architecture positions below are proposals until verified.

| ID | Decision | Proposal | Owner role | Gate |
|---|---|---|---|---|
| D1 | Supported OS and architectures | Windows 11 24H2+ x64 at GA. ARM64 from Beta if hardware or VM exists. Windows 10 unsupported (past consumer end of support). Re-verify Microsoft lifecycle dates at decision time. | Owner | Alpha |
| D2 | Window chrome | Keep the Linux design's header bar with Windows caption buttons and Snap. No separate Windows design fork; add one board to [design/](../../../xxplorer/design/). | Owner/design | Alpha |
| D3 | SFTP on Windows | Spike three options: WinFsp mount (third-party driver; licence check), Cloud Files sync root, or in-app VFS with temp-file open/upload. | Owner + eng lead | Beta |
| D4 | Tag storage | NTFS ADS `:xxplorer.tags` plus a `tags.toml` index. Read `System.Keywords` read-only. | Owner | Beta |
| D5 | libarchive distribution | Pinned build (vcpkg baseline or source build), static link preferred | Eng lead | Alpha |
| D6 | Package format | Per-user MSI or MSIX (full trust). Must give an AUMID without admin. | Owner | Beta |
| D7 | Thumbnail cache | Own cache plus shell providers in the helper | Eng lead | Beta |
| D8 | Shell context-menu extensions | Static verbs in-process; COM handlers out of process or omitted, after the spike | Owner | GA |
| D9 | Format and drive tools | Elevated helper per operation vs native dialogs | Owner | GA |
| D10 | ACL editing | In-app summary plus the native Security dialog | Owner | Beta |
| D11 | Defaults: keymap preset and hidden rules | Explorer preset default on Windows. Dotfiles shown by default. | Owner | Alpha |
| D12 | No-recycle destinations | Always ask, as Explorer does | Owner | Alpha |
| D13 | Handle-relative operations | `NtCreateFile` with RootDirectory vs path + identity recheck | Eng lead | Alpha |
| D14 | Roaming vs local data split | Config and places roam; state, journals and cache stay local | Eng lead | Alpha |
| D15 | Quick Access pin import | Read-only import spike | Owner | Beta |
| D16 | Imager on Windows | Keep headless coverage now. Promote a native equivalent if Linux ships the corresponding UI before Windows GA. | Owner | GA if Linux I3/I4 ships before then |
| D17 | NFS without the Windows client | Explain only; no bundled client | Owner | GA |
| D18 | Link default | Symlink when permitted, else `.lnk` | Owner | Beta |
| D19 | Folder-open integration | Opt-in verb only; never replace Explorer by force | Owner | GA |
| D20 | MIME/kind source | Associations plus a pinned shared-mime-info magic subset | Eng lead | Beta |

---

## 9. First slice (about 2 weeks; each item mergeable on its own)

1. **WIN-001.** Record the §11 decision and link to the gates in §7.
2. **WIN-R02.** Generate golden persistence fixtures with today's Linux build (journal, session.sqlite, views, tags.toml, frecency, DU cache) under `crates/*/tests/fixtures/`, plus tests that load them.
3. **WIN-B01.** Target-gate the Linux-only dependencies in [crates/xx-sys/Cargo.toml](../../../xxplorer/crates/xx-sys/Cargo.toml), [crates/xx-ui/Cargo.toml](../../../xxplorer/crates/xx-ui/Cargo.toml), [crates/xxplorer/Cargo.toml](../../../xxplorer/crates/xxplorer/Cargo.toml) and [spikes/Cargo.toml](../../../xxplorer/spikes/Cargo.toml). Linux `cargo tree` must be unchanged and Linux CI green.
4. **WIN-CI01 (allowlist mode).** Add a `windows` job running `cargo test -p xx-watch -p xx-image -p xx-preview --locked`, with `bundled` SQLite per WIN-B04. Whatever fails becomes the first ticket list; these candidates are unverified.
5. **WIN-B07 spike.** Run `spikes/win-gpui` on a Windows 11 VM and record each capability's verdict in RESULTS.md.
6. **WIN-C01 design note.** Specify the codec format and the Linux-unchanged guarantee. Review it before WIN-O01 starts.

The slice is done when Linux CI is green and the Windows allowlist job is green. The spike RESULTS and golden fixtures should be committed, and the first-failure list from step 4 filed against WIN-B06, WIN-P*, WIN-O* and WIN-A01.

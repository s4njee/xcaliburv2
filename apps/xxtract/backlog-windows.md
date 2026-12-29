# xxtract for Windows — shipping backlog

The goal is to handle everyday downloads, email attachments and folders directly
from File Explorer with 7-Zip uninstalled. Start with Windows 11 x64. Use 7-Zip
as a reference for compatibility and performance tests.

This is the proposed Windows work under [M4](plan.md#9-milestones). P0 blocks the
first public release. P1 covers the next workflows people would otherwise switch
back for. P2 is optional. Check a story off only after recording evidence against
the packaged build. Engine changes belong in [xc-core](../../xc/backlog.md).

## What works today

The [Windows build](README.md#build-on-windows) has a tabbed browser, native dialogs,
standalone jobs and a [per-user registration script](scripts/register-windows.ps1).
The script registers Open with and adds extraction, compression and Test commands
for one selected item under **Show more options**.

## Implementation and verification

The x64 MSIX candidate includes a native Explorer submenu, multi-selection,
named-folder extraction, batch results, quick ZIP and 7z creation, and archive tests.
Add to archive can also create AES ZIP and 7z with encrypted names. The
[Windows verification notes](docs/m4-verification.md#windows-shipping-work) distinguish
results from the unpacked development package and checks that still need a trusted
installation. Items stay open until the installed release candidate passes the
acceptance checks below.

## P0 — Start in Explorer

First deliver **XWIN-01 → XWIN-02 → XWIN-03** on a clean machine. The first demo is
right-clicking `Photos.tar.gz`, choosing **xxtract → Extract to `Photos\`** and opening
the resulting folder. No PowerShell, destination dialog or archive browser is needed.

### XWIN-01 · Put xxtract on the first right-click menu · XD-1, XD-3

- [ ] Offer one **xxtract** submenu on Windows 11 without opening **Show more options**.
  Retain the classic menu as a fallback. Test both menus with mouse and Shift+F10.
- [ ] Prototype an `IExplorerCommand` handler and its package registration with the
  installer before committing to a distribution format. Keep archive reads, network
  access, password prompts and GPUI out of Explorer. A failed launch must leave Explorer usable.
- [ ] Build the registered type list from the shipped engine's capabilities. Use cheap
  selection metadata for menu visibility and probe the actual bytes in xxtract.
  Right-clicking an offline cloud file must not download it. The native test
  lists the package's commands for a dehydrated Windows Cloud Files placeholder
  without requesting data. See [cloud placeholder checks](docs/m4-verification.md#xwin-01-and-xwin-07-cloud-files).

| Selection | Commands in the submenu |
| --- | --- |
| One archive | Open archive, Extract here, Extract to `name\`, Extract to…, Test archive |
| Several archives | Open archives, Extract here, Extract each to its own folder, Extract to…, Test archives |
| Files, folders or a mixture | Add to archive…, Add to *name*.zip, Add to *name*.7z |

Compression also applies to archives. For a mixed selection, offer only commands
that handle the entire selection. Keep unavailable options in the app disabled with a reason.
The packaged menu probe covers suggested filenames for files, folders, and sibling
groups, with generic labels when the selection spans folders or includes the output name.

### XWIN-02 · Make the extraction destination predictable · XE-1, XE-2

- [ ] **Extract here** keeps [the existing safe layout](crates/xt-core/src/extraction.rs).
  A ZIP containing only `src\a.txt` yields `src\a.txt` beside the ZIP. Two loose files
  in `Photos.zip` go into `Photos\`. A bare `report.gz` decompresses to `report`.
- [ ] **Extract to `Photos\`** always reserves a new sibling folder and preserves paths
  inside it. For `Photos.zip` containing `src\a.txt`, expect `Photos\src\a.txt`.
  Strip compound extensions, handle unsafe stems and reuse the existing atomic
  reservation logic. If `Photos\` exists, use `Photos (2)\` and reveal the actual result.
- [ ] **Extract each to its own folder** applies that rule to every selected archive,
  even when two archives have the same stem. Show the actual path for each result.
- [ ] **Extract to…** opens the destination form once, previews the layout without
  writing anything and allows one folder per archive. Cancel leaves no empty wrappers.
  Every quick action keeps its source and defaults to no silent replacement.
  Mixed batches apply the per-input folder choice to bare compressed streams and
  archives, using the same numbered folder reservation for both. The packaged
  preview and cancellation checks are in [M4 verification](docs/m4-verification.md#xwin-02-mixed-batch-destinations-and-xwin-03-concurrent-collisions).

### XWIN-03 · Pass the whole selection to one job window · XD-1, XD-2

- [ ] Deliver an ordered, bounded list of native Windows paths in one invocation,
  including selections longer than a command line. Reuse the session-scoped handoff
  where appropriate. Never truncate a selection or start one process per item.
- [ ] Select three archives from Explorer. One standalone window processes them in
  order, pauses on a conflict in the first and shows completed, failed, skipped and
  unstarted items on cancellation. **Open archives** instead opens three tabs in one browser.
- [ ] Repeat with 500 long paths, spaces, emoji, non-Latin names, `&`, `%`, a leading
  dash and equal stems. Verify every input exactly once. Reject an oversized request
  before writing. Two concurrent invocations must never share prompts or destinations by accident.
  The unpacked COM server passed the 500-archive handoff and a simultaneous
  collision check with two jobs sharing one profile.

### XWIN-04 · Create or test without opening the browser · XC-1, XI-1

- [ ] **Add to archive…** opens the existing form. Quick ZIP and 7z use the selected
  item's stem or the common parent name for multiple siblings. If there is no clear
  parent, ask where to save. Show a collision choice before replacing an archive.
- [ ] Select a folder and two files. Both quick formats preserve the relative tree,
  include empty folders and omit drive prefixes. Verify before publishing. A locked
  input or cancellation preserves the previous output and all sources.
- [ ] **Test archive** reads the entire archive without extracting it. Test a good ZIP,
  a damaged 7z and a password-protected ZIP together. Show a result for each, with
  the failing member when known. Keep errors visible and offer Copy details.
  The unpacked Windows candidate passed the [mixed Test batch](docs/m4-verification.md#xwin-04-and-xwin-06-testing-encrypted-archives), including a password retry after the damaged member.
  [Single-file compressed streams](docs/m4-verification.md#xwin-04-and-xwin-05-windows-format-verification)
  are tested through the full decoder without writing a destination file.

## P0 — Trust the result

### XWIN-05 · Exchange real archives with 7-Zip · XB, XC, XI

- [ ] Run this matrix with a recorded 7-Zip version. For each write case, have the
  other tool test and extract the result. Compare relative names, empty directories,
  file bytes and representable timestamps. Include Unicode, many small files and a
  file larger than 4 GiB. Repeat the xxtract side without 7-Zip installed.
  The [515-file replay](docs/m4-verification.md#xwin-05-windows-archive-trees)
  compared relative names, timestamps and bytes with 7-Zip 26.06 on NTFS.
  The [0.0.3.18 replay](docs/m4-verification.md#windows-00318-candidate)
  also covered a ZIP64 member and a trailing local header beyond 4 GiB.
  The [format matrix replay](docs/m4-verification.md#xwin-04-and-xwin-05-windows-format-verification)
  covers the ZIP methods, solid and non-solid 7z, RAR4/RAR5, compressed TAR,
  bare streams and failure classification. The clean-machine run without
  7-Zip remains open.

| Fixture | Required result |
| --- | --- |
| Stored and Deflate ZIP, ZIP64, solid LZMA2 7z | Browse, test, extract and create in both directions |
| Non-solid 7z, legacy RAR and RAR5 | Browse, test and extract third-party samples without a RAR writer |
| TAR.GZ, TAR.XZ, TAR.ZST and bare compressed streams | Distinguish the container from a single file and recover the original tree or bytes |
| Renamed ZIP, truncated archive, unsupported method, missing volume | Detect by content where possible and distinguish damage from unsupported or incomplete input |

### XWIN-06 · Handle password-protected downloads and sharing · XE-5, XC-3, ENC-1..3

- [ ] Exercise real ZipCrypto and AES ZIP reads and 7z with encrypted data or headers
  through Open, Test and Extract. Wrong password, retry and cancel leave no plaintext
  behind. Explain unsupported encrypted RAR without repeatedly asking for a password.
  The engine's whole-archive Test regression covers password retry and Skip for
  WinZip AES, ZipCrypto, and 7z with encrypted data or headers. The packaged AES
  batch reports **Skipped** when the user declines the password and continues
  to the next archive.
  The [0.0.3.19 replay](docs/m4-verification.md#xwin-06-windows-00319-encryption-and-accessibility)
  exercised all four formats through Open, Test and Extract, checked encrypted
  RAR diagnostics, and verified the locked tab with Windows UI Automation.
- [ ] Create AES ZIP and encrypted 7z with hidden names through engine capabilities.
  Explain which names stay visible. Verify with 7-Zip, including a non-ASCII password.
- [ ] Use only `xc_core::questions::Secret`. Reuse passwords within a batch only by
  consent and clear rejected ones. Check arguments, environment, logs, history, saved
  profiles and copied diagnostics for leaks. Keep persistent saving off until XWIN-14.

### XWIN-07 · Protect the destination and downloaded files · XE, XQ-3

- [ ] Run [Windows transaction tests](../../xc/crates/xc-core/tests/windows_transaction.rs)
  and [desktop tests](../../xc/crates/xc-core/tests/windows_desktop.rs) alongside
  Explorer jobs. Cover traversal, junctions, reserved names, alternate streams, case
  collisions and expansion limits. Verify an outside sentinel and existing files are unchanged.
- [ ] Check Mark of the Web on extracted, opened and dragged-out files from a marked
  download. Explain any destination that cannot preserve it. Never auto-run a member.
- [ ] Exercise Skip, Keep both, Replace and Apply to all. Cancel during replacement,
  fill the disk and interrupt an NTFS job, then relaunch and verify recovery against
  the original bytes. Distinguish a failed rollback from an ordinary cancellation.
  The [packaged NTFS replay](docs/m4-verification.md#xwin-07-interrupted-replacement)
  restored a published replacement after process termination and again after
  Cancel. [Disk-full verification](docs/m4-verification.md#xwin-07-full-disk-and-private-staging)
  preserved an existing output on a full share and tested archive rollback
  with Windows write failures on NTFS. A physically full NTFS archive
  extraction remains open.
- [ ] Try long paths, a locked target, access denial, a disconnected UNC share,
  OneDrive placeholders and removable exFAT. Each operation completes correctly or
  names the failed path and safe next step. Advertise journal recovery only where supported.
  The [0.0.2.8 package checks](docs/m4-verification.md#xwin-07-destination-failures-and-long-paths)
  cover a 386-unit destination, a denied NTFS folder and an unavailable local SMB share.
  Cloud provider errors name the path and explain how to retry.
  A WSL share without Windows file permissions is covered by the
  [private staging check](docs/m4-verification.md#xwin-07-full-disk-and-private-staging).
  A dropped live SMB connection, OneDrive and exFAT still need verification.

### XWIN-08 · Keep long jobs usable · XQ-1, XQ-2

- [ ] Show the current archive, member, destination, progress and Cancel. Let users
  open the output folder or retry failures. A background conflict must be reachable
  from the taskbar. A partial result must never look like full success.
  Batch results and copied details summarize engine warnings, giving priority to
  loss of Mark of the Web. A late stop keeps completed archives distinguished
  from unstarted items. See the [Windows package checks](docs/m4-verification.md#xwin-01-quick-creation-names-and-xwin-08-batch-warnings).
  Windows sends a paused state to the window waiting for an answer. **Needs attention**
  in the browser reopens a background question. See the
  [0.0.3.0 taskbar and performance checks](docs/m4-verification.md#xwin-08-taskbar-progress-and-windows-performance).
- [ ] Complete the Explorer → password → conflict → result flow with keyboard and
  Narrator. Check high contrast, 100–200% DPI and moving dialogs between monitors.
  The [0.0.3.7 keyboard replay](docs/m4-verification.md#xwin-03-and-xwin-08-keyboard-extraction)
  completed, stopped and skipped a locked archive in batches using the unpacked
  Shell command. Windows UI Automation read each archive's outcome and available
  output folder. The [0.0.3.13 replay](docs/m4-verification.md#xwin-08-accessible-conflict-details)
  also exposed the conflicting filename, both file comparisons and the Keep both name.
- [ ] Measure [§6.1](plan.md#61-performance-release-build-owners-machine) on Windows,
  including a 100k-entry ZIP, a 1 GB extraction and cancellation feedback within
  250 ms. Compare cold menu launch, extraction time, peak memory and output size with
  7-Zip on the same machine and inputs. Investigate regressions before release.

## P0 — Install, upgrade and remove

### XWIN-09 · Ship a signed per-user installer · XD-3, XD-4

- [ ] Install the release executable, icon, runtime dependencies, license notices and
  Start menu entry as a standard user. Offer Explorer integration in setup and Settings.
  Register Open with and direct users to Windows Default apps for voluntary changes.
- [ ] Install alongside 7-Zip, toggle individual commands, repair, upgrade with an
  active job, interrupt an upgrade and uninstall. Preserve working jobs, preferences,
  other handlers and user defaults. Leave no dead commands, duplicate menus or loaded
  extension pointing to a missing binary. Verify a second account is unaffected.
  The MSIX Settings section has per-user switches for the eight archive commands
  and the optional SHA-256 command, plus a link to Windows Default apps.
  Classic registration accepts `-DisableCommand`.
  The MSIX requests update deferral while xxtract is running on Windows 11
  24H2 and later. See the [0.0.2.0 checks](docs/m4-verification.md#xwin-09-explorer-command-preferences)
  and [0.0.3.2 package verification](docs/m4-verification.md#xwin-09-release-package-and-update-policy).
  Use the [installed smoke test](docs/m4-verification.md#xwin-09-installed-windows-smoke)
  with two signed releases. The first launch from Start offers the Explorer
  menu choice when the account has no saved preference. Verification of the
  first-launch choice and signed upgrade on a clean VM remains open.
- [ ] Sign and timestamp the installer and shipped binaries. Publish checksums,
  supported Windows versions, format limitations, recovery instructions and release notes.
  Test the downloaded installer on a clean VM without build tools or helper programs.
  Packaging emits the [Windows release notes](docs/windows-release.md) with a
  checksum, and the signed package check verifies timestamps and signatures
  on the exact MSIX and its unpacked executable and shell DLL.

### XWIN-10 · Repeat the release checks from a clean checkout · XQ-3

- [x] Provide one local Windows verification script for the locked release build,
  scoped formatting, strict Clippy, launcher, UI, core and engine tests, packaging and
  isolated registration checks. Report workspace failures separately. Hosted CI remains deferred.
  The verifier also checks the exact MSIX checksum, manifest and native Explorer menu states.
- [ ] Run XWIN-01 through XWIN-09 on the exact candidate package. Record build hash,
  Windows build, filesystem, pass/fail by ID, screenshots and remaining limitations in
  [M4 verification](docs/m4-verification.md). The
  [0.0.3.18 replay](docs/m4-verification.md#windows-00318-candidate) records checks
  against the package built from the published branch. Keep corpora out of Git
  and benchmark results on `bench-data`. Repeat affected checks after any package change.

## P1 — Workflows that still send people back to 7-Zip

| ID | Story | Acceptance | Windows evidence |
| --- | --- | --- | --- |
| XWIN-11 | Split archives · FMT-1 | Open a `.7z.001`, split ZIP or multipart RAR from a recognized part. Group selected parts once, name a missing part and verify split output with 7-Zip where the job API supports it. | The `0.0.3.11` Shell tests grouped split 7z, classic and numbered ZIP, and multipart RAR. An incomplete 7z named the missing `.002`. Add created and tested ZIP and 7z sets, and 7-Zip 26.06 extracted both. [Evidence](docs/m4-verification.md#xwin-11-split-creation) |
| XWIN-12 | Edit in place · XC-5, CRT-4 | Drop files into an open ZIP or 7z, rename, replace and delete members. Reopen in 7-Zip. Cancel, failed verification and an externally changed original never destroy the old archive. | Both formats passed the Windows browser replay for cancelling before submission, adding, replacing, renaming and deleting. The Windows engine preserved the originals on a sharing violation and on cancellation during verification. It refused a stale edit, and 7-Zip 26.06 tested both edited formats. [Evidence](docs/m4-verification.md#p1-windows-browser-and-preset-coverage) |
| XWIN-13 | Browse and copy selected files · XR, XE-8 | Search a large archive, open a nested ZIP, drag a subtree to Explorer and copy selected members with Ctrl+C and Ctrl+V. Check cancellation, temporary file limits and cleanup after restart. | Search, nested browsing and staging verified. Ctrl+C and Ctrl+V copied a selected Unicode subtree into File Explorer, and its bytes survived after xxtract closed. The native Shell accepted a copy-only drop and the browser cleaned up a cancelled drag. A completed cross-window drag remains open. |
| XWIN-14 | Windows conveniences · XD-4 | Add opt-in Credential Manager storage with Forget, taskbar progress and completion notifications. Clicking a notification reveals the right result without exposing sensitive member names. | Credential Manager and result routing covered. Completed Explorer batches send one notification that opens the summary. Installed taskbar and notification click pending. |
| XWIN-15 | Advanced creation presets · XC-3 | Expose supported method, level, solid mode, memory and thread choices from the engine. Save a reusable preset without a password, output path or permission to overwrite. | The browser restored a saved ZIP method and created a ZIP using it. It also reloaded separate XZ dictionary and thread presets with their compression level and created and verified a TAR.XZ from the dictionary preset. The engine reports fixed solid mode. [Evidence](docs/m4-verification.md#p1-windows-browser-and-preset-coverage) |

See [M4 verification](docs/m4-verification.md#xwin-11-split-archive-selection)
for the Windows fixtures, [0.0.3.10 P1 replay](docs/m4-verification.md#xwin-11-through-xwin-15-windows-00310)
for packaged browser and Shell checks, and [P1 browser coverage](docs/m4-verification.md#p1-windows-browser-and-preset-coverage)
for the latest edit and preset checks.

## P2 — Optional distribution and tools

- [x] **XWIN-16** — Offer a portable ZIP that runs without installation and leaves
  Explorer unchanged unless the user explicitly registers it. The extracted
  `0.0.1.8` ZIP tested and extracted real archives with unchanged Explorer
  registrations on Windows x64.
- [ ] **XWIN-17** — Validate a native ARM64 build, including the shell handler and
  the same extraction and upgrade checks as x64, before advertising support.
- [x] **XWIN-18** — Add an optional Explorer checksum action that calculates and
  copies SHA-256 for a selection and verifies a supplied checksum file. The
  `0.0.3.15` unpacked MSIX passed the opt-in menu and native verification checks.
  The app test checked the clipboard text. [Evidence](docs/m4-verification.md#xwin-18-explorer-sha-256)

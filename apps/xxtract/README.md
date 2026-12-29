# xxtract

A desktop archive manager built with GPUI, xxplorer's look, and the xc
archive engine. Browse, extract, create, test, and convert archives. Desktop
integration is in local verification. Hosted CI remains deferred.

## Build on Linux

Install the Rust toolchain from the workspace's `rust-toolchain.toml`, libarchive, and the
usual GPUI Wayland/X11, Vulkan, xkbcommon, and fontconfig development packages.
See [CI](../../.github/workflows/ci.yml) for the Ubuntu package names.

```sh
./scripts/fetch-mkit.sh   # optional: mkit sources for reference and local patching
cargo build -p xxtract --locked
cargo run -p xxtract
```

xxtract is part of the [xcalibur](../../README.md) workspace. Its archive engine is `xc-core` from
[`../../xc`](../../xc), and the xxplorer code it ports from is in [`../../xxplorer`](../../xxplorer); both are
built from the same checkout, so there is nothing else to fetch.

Use `cargo run -p xxtract -- --gallery` to inspect the Blackbird components.

## Build on Windows

Use the Rust MSVC toolchain, Visual Studio Build Tools with Desktop development with C++,
the Windows SDK, and CMake on `PATH`. From `apps/xxtract`, fetch the pinned archive source
in Git Bash and then build in PowerShell.

```sh
../../xxplorer/scripts/fetch-libarchive.sh
```

```powershell
cargo build --locked -p xxtract
cargo run --locked -p xxtract -- 'C:\path to\archive.zip'
```

The build shares xxplorer's pinned libarchive source and links it into `xxtract.exe`.
Use `cargo build --locked --release -p xxtract` for the GUI subsystem executable.

In **Add to archive**, select ZIP or 7z, then open **Encryption** to set a
password. ZIP file names and metadata stay visible. Choose 7z to hide names
as well, or to share an archive with a non-ASCII password in 7-Zip on Windows.
Passwords entered here are used for the current archive.

## Desktop installation

Run `./scripts/install-local.sh` to install xxtract and its Dolphin context
menu under your local prefix. By default it does not change your archive
associations. Pass `--bin /path/to/xxtract` to install an existing build.

`xxtract --extract-here FILE...`, `xxtract --extract-to FILE...`, and
`xxtract --compress PATH...` start standalone actions. The extraction
actions process multiple selected archives sequentially.

### On a Mac

Run `./scripts/install-macos.sh` to build `XXtract.app` and install it into `~/Applications`. It
needs Xcode and CMake. Right-click archives in Finder for **Extract Here** and **Extract To…**; if
macOS files them under **Services**, they are in that submenu. They can be turned off in System
Settings → Keyboard → Keyboard Shortcuts → Services. The installer does not change which app opens
archives: use Finder's **Open With** for that.

Not on the Mac yet: passwords in the Keychain, progress and notifications outside the window.

### On Windows

See the [Windows release notes](docs/windows-release.md) for installation,
checksums, format limits, updates and recovery after an interrupted job.

Keep `xxtract.exe` in a folder of your choice and register it from PowerShell.

```powershell
.\scripts\register-windows.ps1 -Program ..\..\target\release\xxtract.exe
```

Explorer offers xxtract under **Open with** without changing the default archive app.
The script adds **Extract here**, **Extract to archive folder**, **Extract to…**,
**Test archive** and **Compress** for one selected item under **Show more options**
in Windows 11. **Extract to archive folder** preserves the archive's layout inside
a fresh sibling folder. If the folder already exists, the job adds a numbered suffix.
Pass `-DisableCommand extract-here,compress` to omit those classic commands when
registering. Run the same registration command without that option to restore them.
Run `.\scripts\register-windows.ps1 -Remove` to remove the per-user integration.
On NTFS, another extraction to the same destination recovers an unfinished
extraction journal before writing. If Windows reports a file in use, close the
file in the other application and retry. Keep the source archive and any
remaining journal if xxtract reports a rollback failure.

To save passwords on this PC, enable **Use Windows Credential Manager for
archive passwords** in Settings and choose **Save this password** when unlocking
or processing a protected archive. Use **Forget saved password** on the unlock
screen or in **Archive info** to remove it. **Test archive** can ask for a
password to check a protected archive's contents.

The Windows 11 MSIX candidate includes an **xxtract** submenu with multi-select,
quick ZIP and 7z creation, and batch results. Quick creation shows the suggested
filename when the selected file, folder, or group of siblings gives it a clear name.
**Extract To** can put each input in a separate folder in a mixed batch. The preview
shows the first output without creating its folder.
In xxtract's **Settings**, choose
which commands appear under **Windows 11 Explorer menu** and select **Apply**.
Clear every command to hide the submenu. **Open Windows Default apps** takes
you to the system controls for choosing the default archive app.

Build the candidate in an x64 Visual Studio developer shell with CMake and
Python on PATH.

```powershell
.\scripts\verify-windows.ps1 -OutputDirectory ..\..\target\xxtract-windows-candidate
```

For distribution, pass `-CertificateThumbprint` for a trusted code-signing
certificate in the current user's personal store and `-TimestampUrl` for an RFC 3161
server. Packaging requires SignTool to verify the signatures and timestamps before
writing the MSIX checksum. [SignTool](https://learn.microsoft.com/en-us/windows/win32/seccrypto/signtool)

Packaging includes the Visual C++ runtime imported by the executable
[alongside the app](https://learn.microsoft.com/en-us/cpp/windows/redistributing-visual-cpp-files/).
The candidate targets Windows 11 x64 (build 22000 or later). Compare the
downloaded package's SHA-256 with the adjacent `.sha256` file using
`Get-FileHash -Algorithm SHA256`. The unsigned output is a development artifact.

Pass `-PortableZip` to the verifier to produce an x64 ZIP alongside the MSIX.
Extract it and run `xxtract.exe`. Keep the runtime DLLs and
`xxtract.portable` alongside it. The ZIP includes the optional classic
Explorer registration script. Portable mode uses the usual Windows user
folders for preferences and history and shows completion details in the app.

Drop files onto the member list of an open archive to add them to the current
folder. Matching members are replaced after confirmation. Use **F2** to rename
a member and **Delete** to remove selected members. xxtract verifies the
rewritten archive before replacing the original. Reopen an archive if it changed
on disk after you opened it.

Press **Enter** on a supported archive inside another archive to browse it in a
new tab. Extraction from that tab defaults to the outer archive's folder. Drag
a selection to Explorer to copy it, or use **Ctrl+C** in the member list and
**Ctrl+V** in Explorer while xxtract is open. The temporary copy limits are in
Settings.

Windows shows active archive jobs in the taskbar. Completion notifications
can open an extraction folder, select a resulting archive in Explorer, or
bring a batch summary forward while xxtract is running.

In **Add to archive → Advanced**, choose a ZIP method, an XZ dictionary size,
or a CPU thread limit for a supported compressed TAR. Solid mode follows the
archive format. **Save as profile** keeps compression and verification choices
for later use.

See the [Windows backlog](backlog-windows.md) for installation and release
verification status.

### Look

xxtract looks like xxplorer: its Dark theme with the red background tint, a red accent and 85 %
scale. `XCAL_XXTRACT_THEME` picks another theme (`blackbird` is the earlier dense look) and
`XCAL_XXTRACT_SCALE` another scale, as a percentage.

### Settings and single files

Open **Tools → Settings** or press **Ctrl+,** to choose the default view
and columns, extraction defaults, temporary copy limits, and whether to
use the desktop keyring.

Opening a bare gzip, bzip2, xz, or Zstandard file shows a single-file
decompression view. Unlike compressed TAR archives, these streams do
not have a member list. Decompressing keeps the compressed source.

The [plan](plan.md) and [desktop verification](docs/m4-verification.md)
record scope and milestone status.

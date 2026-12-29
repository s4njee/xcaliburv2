# xxtract for Windows

The x64 packages target Windows 11 build 22000 and later. The native Windows
verification uses Windows 11 x64 build 26300 on NTFS.

## Install or run

- For a signed release, open the MSIX in Windows App Installer, check the
  publisher, and select **Install**. Open **xxtract** from Start. The first
  time setup asks about the Explorer menu, choose **Show Explorer commands**
  or **Hide Explorer commands**. **Not now** keeps the default menu and lets
  you choose the next time you close and reopen xxtract from Start.
- For the portable ZIP, extract the whole ZIP and run **xxtract.exe**.
  Keep the DLLs and **xxtract.portable** beside the executable.
  Portable mode offers classic Explorer registration as a separate, optional
  step. See **portable-readme.txt** in the ZIP.
- Unsigned MSIX packages are development builds. Use the portable ZIP to
  evaluate an unsigned candidate on a standard Windows machine.

The MSIX offers **Open with** and an **xxtract** Explorer submenu. In xxtract,
open **Settings → Windows 11 Explorer menu** to choose the commands and select
**Apply**. Clear every command to hide the submenu. Choose the default archive
app separately in **Windows Settings → Apps → Default apps**.

Enable **SHA-256 checksums…** in that settings section to add it to the
Explorer submenu for file selections. Use **Copy SHA-256** to copy the
calculated hashes with their filenames. To verify files, select them with
one `.sha256` file or select **Choose checksum file…** in the checksum window.
The reference can contain GNU or BSD SHA-256 lines, or one bare hash when
verifying a single file. Use UTF-8 or UTF-16LE with a byte order mark and
spell the filenames as they appear in Explorer. The app checks only the
files you selected.

Keep the download and its published checksum file together. Enter the path
to the downloaded MSIX or ZIP when prompted.

```powershell
$package = Get-Item -LiteralPath (Read-Host 'Path to the downloaded MSIX or ZIP')
$expected = (Get-Content -LiteralPath "$($package.FullName).sha256" -Raw).Split(' ')[0]
if ((Get-FileHash -LiteralPath $package.FullName -Algorithm SHA256).Hash -ine $expected) {
    throw 'The download checksum does not match.'
}
```

## Upgrade or remove

On Windows 11 24H2 and later the package requests that Windows defer updates
while xxtract is in use. On earlier Windows 11 versions, close xxtract after
its jobs finish before running the next installer. [Windows update policy](https://learn.microsoft.com/en-us/uwp/schemas/appxpackage/uapmanifestschema/element-uap17-updatewhileinuse)

For scripted upgrades, run the following with `$package` set to the signed MSIX.

```powershell
Add-AppxPackage -Path $package.FullName -DeferRegistrationWhenPackagesAreInUse
```

Remove the installed app under **Windows Settings → Apps → Installed apps →
xxtract → Uninstall** after its jobs finish. Archive files and extracted
folders are separate from the package. If you registered the portable app
with Explorer, run `.\register-windows.ps1 -Remove` from its folder before
moving or deleting it.

## Release highlights and format limits

- Explorer actions open, test, or extract one archive or a batch. Quick
  creation makes ZIP and 7z archives. The **Extract to…** dialog previews the
  destination before writing.
- Browse, test and extract ZIP, ZIP64, 7z, supported TAR formats, and
  unencrypted RAR. Bare compressed streams decompress to a single file.
  RAR creation requires a supported external writer, and encrypted RAR is
  unavailable. Split archive reading depends on the format and having all
  the parts available.
- **Add to archive** can write new split ZIP and 7z sets on destinations that
  support recovery journals, such as local NTFS. Choose a volume size to
  write `.001`, `.002` and later parts beside the archive path. Use an
  unused name and keep all the parts together. To recover interrupted
  publication, retry creation in the same destination after it is available.
- Create AES-encrypted ZIP or encrypted 7z. Choose 7z header encryption to
  hide member names. Names remain visible in an AES ZIP.
- Taskbar progress marks jobs waiting for an answer. **Needs attention**
  brings a background question back into view. Completion notifications in
  the installed app can reopen the batch summary while xxtract is running.

## Recover an interrupted extraction

1. Keep the source archive and the affected destination. Close any other
   xxtract job still using that destination.
2. On a destination that supports extraction journals, such as a local NTFS
   folder with write access, start **Extract to…** and choose the same actual
   output folder. For a numbered folder from a previous run, choose that
   numbered folder and turn off the option that adds another archive folder.
   The engine checks the existing journal before writing again.
3. If xxtract reports a rollback failure, keep the affected files, journal and
   staging folder. Use **Open full log** on the job result when available, or
   **Copy details** in the batch summary, to save the diagnosis. If a target
   file is in use, close it and try the same destination again.

FAT and exFAT can retain files written before an interruption. Review that
output before retrying, or extract to a new folder. The app reports warnings
when the destination cannot preserve a download's Mark of the Web.

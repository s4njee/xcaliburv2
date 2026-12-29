# Windows packaging

## Build the executable

Install Rustup, Visual Studio's C++ build tools and Windows SDK, CMake, and Git for Windows.
In x64 Developer PowerShell, run these commands from the repository root.

```powershell
& 'C:\Program Files\Git\bin\bash.exe' xxplorer/scripts/fetch-libarchive.sh
cargo build --locked --release -p xxplorer
.\target\release\xxplorer.exe
```

The Windows libarchive build selects MSVC explicitly, including on machines with Strawberry Perl's GCC on `PATH`.

## Build the installer

`xxplorer/scripts/package-windows.ps1` creates the per-user x64 MSI and the CycloneDX inventory. The release workflow exercises install, upgrade, and removal with `xxplorer/scripts/try-installer.ps1`.

## Signing the package (WIN-K02)

Run packaging in the authorized release environment. SignTool looks up the code-signing certificate by thumbprint in that account's `CurrentUser\My` certificate store.

```powershell
./xxplorer/scripts/package-windows.ps1 -Output ./target/signed `
    -SigningThumbprint $certificateThumbprint -TimestampServer $rfc3161Url `
    -SignTool $sdkSignTool
```

Packaging signs the staged executables with SHA-256, requests RFC 3161 timestamps, and verifies each signature before calculating the SBOM hashes. It then builds, signs, and verifies the MSI before copying the package and inventory to the output directory. The certificate, timestamp service, and protected CI environment are release inputs. [Windows SDK SignTool](https://learn.microsoft.com/en-us/windows/win32/seccrypto/signtool)

## Signed upgrade smoke (WIN-CI04)

In a fresh Windows VM, open PowerShell 7 in STA mode under a standard user account. The smoke uses the test account's desktop, clipboard, and folder-opening registration. Supply the signed MSI from the previous gate, the signed candidate, and the candidate's CycloneDX SBOM from packaging.

```powershell
./xxplorer/scripts/try-installer.ps1 $previousMsi $candidateMsi `
    -Sbom $candidateSbom -RequireSigned -SignTool $sdkSignTool `
    -Evidence ./target/xxplorer-signed-smoke.json
```

`$sdkSignTool` is the path to the Windows SDK's `signtool.exe`. The signed smoke verifies every embedded signature and requires timestamps on both MSIs and the installed binaries. After the complete install, upgrade, and uninstall sequence passes, the JSON report records versions, product codes, MSI and installed binary SHA-256 hashes, the SBOM hash, and the checks run. [Windows SDK SignTool](https://learn.microsoft.com/en-us/windows/win32/seccrypto/signtool)

## WinGet manifests (WIN-K05)

Generate the manifest set from the signed release MSI using PowerShell 7 and WinGet. Pass the public download URL for those exact bytes.

```powershell
./xxplorer/scripts/new-winget-manifest.ps1 `
    -Installer $signedMsi -InstallerUrl $publishedMsiUrl -Output ./target/winget
```

The script reads the MSI version and product identifiers, calculates SHA-256, and runs `winget validate`. It writes the version, installer, and English locale manifests under `target/winget/<version>`. The installer manifest declares user scope to match `xxplorer.wxs`.

`-AllowUnsigned` accepts an unsigned MSI for local manifest validation. Generate the submission set again after signing, since a signature changes the MSI bytes and the hash. The published installer still needs the WinGet install and upgrade checks before submission. [WinGet validation](https://learn.microsoft.com/en-us/windows/package-manager/winget/validate) · [Community manifest format](https://github.com/microsoft/winget-pkgs/blob/master/doc/Authoring.md)

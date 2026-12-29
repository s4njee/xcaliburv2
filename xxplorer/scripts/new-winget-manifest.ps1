# Generate and validate the three WinGet manifests for one xxplorer MSI (WIN-K05).
param(
    [Parameter(Mandatory)][string] $Installer,
    [Parameter(Mandatory)][uri] $InstallerUrl,
    [Parameter(Mandatory)][string] $Output,
    [switch] $AllowUnsigned
)

$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/windows-msi-metadata.ps1"
$package = 's4njee.xxplorer'
$schema = '1.12.0'
$locale = 'en-US'
$msi = (Resolve-Path -LiteralPath $Installer).Path
if ([IO.Path]::GetExtension($msi) -ine '.msi' -or !$InstallerUrl.IsAbsoluteUri -or
    $InstallerUrl.Scheme -ne 'https' -or $InstallerUrl.UserInfo -or $InstallerUrl.Fragment -or
    !$InstallerUrl.AbsolutePath.EndsWith('.msi', [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Provide a local MSI and an absolute HTTPS installer URL ending in .msi'
}

# Keep the inspected MSI stable until its hash has been read.
$file = [IO.File]::Open($msi, 'Open', 'Read', 'Read')
try {
    $signature = Get-AuthenticodeSignature -LiteralPath $msi
    if ($signature.Status -ne 'Valid' -and !($AllowUnsigned -and $signature.Status -eq 'NotSigned')) {
        throw "The installer must have a valid signature. Windows reported $($signature.Status)"
    }
    $metadata = Read-XxplorerMsi $msi
    $version = $metadata.Version
    $product = $metadata.ProductCode
    $upgrade = $metadata.UpgradeCode
    $hash = (Get-FileHash -InputStream $file -Algorithm SHA256).Hash
} finally {
    $file.Dispose()
}

$url = $InstallerUrl.AbsoluteUri.Replace("'", "''")
$base = (New-Item -ItemType Directory -Path $Output -Force).FullName
$destination = Join-Path $base $version
$stage = Join-Path $base ('.winget-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $stage | Out-Null
$manifestNames = "$package.yaml", "$package.installer.yaml", "$package.locale.$locale.yaml"
try {
    @"
# yaml-language-server: `$schema=https://aka.ms/winget-manifest.version.$schema.schema.json
PackageIdentifier: $package
PackageVersion: '$version'
DefaultLocale: $locale
ManifestType: version
ManifestVersion: $schema
"@ | Set-Content -LiteralPath (Join-Path $stage $manifestNames[0]) -Encoding utf8

    # 18362 is the minimum Windows build enforced by xxplorer.wxs.
    @"
# yaml-language-server: `$schema=https://aka.ms/winget-manifest.installer.$schema.schema.json
PackageIdentifier: $package
PackageVersion: '$version'
MinimumOSVersion: 10.0.18362.0
InstallerType: wix
Scope: user
InstallModes:
- silent
- silentWithProgress
Installers:
- Architecture: x64
  InstallerUrl: '$url'
  InstallerSha256: '$hash'
  ProductCode: '$product'
  AppsAndFeaturesEntries:
  - DisplayName: xxplorer
    Publisher: xxplorer
    DisplayVersion: '$version'
    ProductCode: '$product'
    UpgradeCode: '$upgrade'
ManifestType: installer
ManifestVersion: $schema
"@ | Set-Content -LiteralPath (Join-Path $stage $manifestNames[1]) -Encoding utf8

    @"
# yaml-language-server: `$schema=https://aka.ms/winget-manifest.defaultLocale.$schema.schema.json
PackageIdentifier: $package
PackageVersion: '$version'
PackageLocale: $locale
Publisher: xxplorer
PackageName: xxplorer
PackageUrl: https://github.com/s4njee/xcaliburv2/tree/main/xxplorer
License: MIT OR Apache-2.0
ShortDescription: A desktop file manager with tabbed browsing, previews, and disk usage tools.
ManifestType: defaultLocale
ManifestVersion: $schema
"@ | Set-Content -LiteralPath (Join-Path $stage $manifestNames[2]) -Encoding utf8

    winget validate --manifest $stage --disable-interactivity | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "WinGet manifest validation failed ($LASTEXITCODE)" }
    [IO.Directory]::Move($stage, $destination)
} finally {
    if ([IO.Directory]::Exists($stage)) {
        foreach ($name in $manifestNames) {
            $path = Join-Path $stage $name
            if ([IO.File]::Exists($path)) { [IO.File]::Delete($path) }
        }
        [IO.Directory]::Delete($stage)
    }
}
return $destination

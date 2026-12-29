# Exercise an exact MSIX without installing or registering it.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Package,
    [Parameter(Mandatory)][string]$MakeAppx,
    [Parameter(Mandatory)][string]$ShellProbe,
    [string]$PortablePackage,
    [string]$SignTool,
    [switch]$CloudPlaceholder
)

$ErrorActionPreference = 'Stop'

function Assert-Checksum([IO.FileInfo]$File) {
    $expected = (Get-Content -LiteralPath "$($File.FullName).sha256" -Raw).Trim()
    $actual = (Get-FileHash -LiteralPath $File.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($expected -cne "$actual  $($File.Name)") { throw "The checksum for $($File.Name) did not match." }
}

function Assert-Signature([string]$File) {
    & $SignTool verify /pa /tw $File | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "Could not verify the signature and timestamp for $File." }
}

$packageFile = Get-Item -LiteralPath $Package
Assert-Checksum $packageFile
if ($SignTool) { Assert-Signature $packageFile.FullName }

$root = Join-Path $packageFile.Directory.FullName "package-check-$([guid]::NewGuid().ToString('N'))"
$layout = Join-Path $root 'unpacked'
New-Item -ItemType Directory -Path $root | Out-Null
& $MakeAppx unpack /p $packageFile.FullName /d $layout
if ($LASTEXITCODE -ne 0) { throw 'Could not unpack the MSIX.' }

function Read-Output([string]$Program, [string[]]$Arguments) {
    # Every argument here is a fixed option or a filesystem path with no trailing separator.
    $start = [Diagnostics.ProcessStartInfo]::new($Program, (($Arguments | ForEach-Object { '"' + $_ + '"' }) -join ' '))
    $start.UseShellExecute = $false
    $start.RedirectStandardOutput = $true
    $start.StandardOutputEncoding = [Text.Encoding]::UTF8
    $process = [Diagnostics.Process]::Start($start)
    try {
        $output = $process.StandardOutput.ReadToEnd().Trim()
        $process.WaitForExit()
        if ($process.ExitCode -ne 0) { throw "$Program failed with exit code $($process.ExitCode)." }
        $output
    } finally {
        $process.Dispose()
    }
}

function Assert-Menu([string[]]$Selection, [string[]]$Expected) {
    try {
        $lines = (Read-Output $ShellProbe (@($dll, '-1', '--preferences-prefix', $preferencesPrefix) + $Selection)) -split '\r?\n'
    } catch {
        throw "Could not read Explorer commands for $($Selection -join ', '). $($_.Exception.Message)"
    }
    $numbered = for ($i = 0; $i -lt $Expected.Count; $i++) { "$i $($Expected[$i])" }
    if (($lines -join "`n") -cne ($numbered -join "`n")) {
        throw "Unexpected Explorer commands for $($Selection -join ', '): $($lines -join ', ')"
    }
}

$exe = Join-Path $layout 'xxtract.exe'
[xml]$manifest = Get-Content -LiteralPath "$layout/AppxManifest.xml" -Raw
$properties = $manifest.Package.Properties
$updatePolicy = $properties.SelectSingleNode("*[local-name()='UpdateWhileInUse']")
if (!$updatePolicy -or $updatePolicy.InnerText -cne 'defer' -or
    $updatePolicy.NamespaceURI -cne 'http://schemas.microsoft.com/appx/manifest/uap/windows10/17' -or
    'uap17' -cnotin ($manifest.Package.IgnorableNamespaces -split '\s+')) {
    throw 'The manifest must defer in-use updates on Windows 11 24H2 and later.'
}
if (!(Test-Path -LiteralPath "$layout/WINDOWS-RELEASE.md" -PathType Leaf)) {
    throw 'The package must include Windows release notes.'
}
$extensions = @($manifest.SelectNodes("//*[local-name()='SupportedFileTypes']/*[local-name()='FileType']") |
    ForEach-Object { $_.InnerText })
$application = $manifest.Package.Applications.Application
$server = $application.SelectSingleNode(".//*[local-name()='SurrogateServer']/*[local-name()='Class']")
$verbs = @($application.SelectNodes(".//*[local-name()='FileExplorerContextMenus']//*[local-name()='Verb']"))
if ($application.Executable -cne 'xxtract.exe' -or !$server -or
    $server.Path -cne 'xxtract-explorer.dll' -or $server.ThreadingModel -cne 'STA' -or
    $verbs.Count -ne 2 -or @($verbs | Where-Object { $_.Clsid -cne $server.Id }).Count) {
    throw 'Unexpected application or Explorer class registration in the manifest.'
}
$dll = Join-Path $layout $server.Path
if ($SignTool) {
    Assert-Signature $exe
    Assert-Signature $dll
}
$types = Read-Output $exe @('--explorer-types')
if ($types -cnotmatch '^[a-z0-9]+(;[a-z0-9]+)*$') { throw 'Invalid executable archive extension list.' }
if (($extensions -join ';') -cne ('.' + ($types -replace ';', ';.'))) {
    throw 'The package and executable advertise different archive extension lists.'
}

$selectionRoot = Join-Path $root 'selection'
New-Item -ItemType Directory -Path $selectionRoot | Out-Null
$photo = Join-Path $selectionRoot 'Photos.tar.gz'
$zip = Join-Path $selectionRoot 'backup.ZIP'
$part = Join-Path $selectionRoot 'volumes.7z.002'
$unknown = Join-Path $selectionRoot 'volume.001'
$folder = Join-Path $selectionRoot 'Folder.zip'
$outputInSelection = Join-Path $selectionRoot 'selection.ZIP'
$unicodeStem = "$([char]0x5199)$([char]0x771F)"
$unicode = Join-Path $selectionRoot "$unicodeStem.txt"
$otherFolder = Join-Path $root 'other'
$other = Join-Path $otherFolder 'note.txt'
# Menu discovery should use the path type without probing archive contents.
New-Item -ItemType Directory -Path $folder, $otherFolder | Out-Null
New-Item -ItemType File -Path $photo, $zip, $part, $unknown, $outputInSelection, $unicode, $other | Out-Null
$ellipsis = [char]0x2026
$add = "Add to archive$ellipsis"
$checksum = "SHA-256 checksums$ellipsis"
$checksumPreference = 1 -shl 30
$group = @($add, 'Add to selection.zip', 'Add to selection.7z')
$allCommands = @('Open archive', 'Extract here', 'Extract to Photos\', "Extract to$ellipsis", 'Test archive',
    $add, 'Add to Photos.tar.zip', 'Add to Photos.tar.7z')
$preferencesPrefix = "Software\xxtract-registration-tests\menu-$([guid]::NewGuid().ToString('N'))"
$preferences = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey("$preferencesPrefix\Software\dev.xxtract.Xxtract\Explorer")
try {
    Assert-Menu @($photo) $allCommands
    Assert-Menu @($photo, $zip) (@('Open archives', 'Extract here', 'Extract each to its own folder',
        "Extract to$ellipsis", 'Test archives') + $group)
    Assert-Menu @($part) (@('Open archive', 'Extract here', 'Extract to archive folder',
        "Extract to$ellipsis", 'Test archive', $add, 'Add to volumes.7z.zip', 'Add to volumes.7z.7z'))
    Assert-Menu @($unknown) @($add, 'Add to volume.zip', 'Add to volume.7z')
    Assert-Menu @($folder) @($add, 'Add to Folder.zip.zip', 'Add to Folder.zip.7z')
    Assert-Menu @($photo, $folder) $group
    Assert-Menu @($unicode) @($add, "Add to $unicodeStem.zip", "Add to $unicodeStem.7z")
    Assert-Menu @($other, $unicode) @($add, 'Add to ZIP', 'Add to 7z')
    Assert-Menu @($outputInSelection, $unicode) @($add, 'Add to ZIP', 'Add to selection.7z')
    Assert-Menu @($zip) @('Open archive', 'Extract here', 'Extract to backup\', "Extract to$ellipsis",
        'Test archive', $add, 'Add to ZIP', 'Add to backup.7z')
    if ($CloudPlaceholder) {
        $cloudRoot = Join-Path $root 'cloud-test'
        Assert-Menu @('--cloud-placeholder', $cloudRoot) @('Open archive', 'Extract here',
            'Extract to Cloud\', "Extract to$ellipsis", 'Test archive', $add, 'Add to ZIP', 'Add to 7z')
        if (Test-Path -LiteralPath $cloudRoot) { throw 'The Cloud Files test directory was not removed.' }
        Write-Host 'The Explorer commands left the cloud placeholder dehydrated. The control read fetched its bytes.'
    }

    for ($index = 0; $index -lt $allCommands.Count; $index++) {
        $preferences.SetValue('DisabledCommands', (1 -shl $index), 'DWord')
        $visible = for ($command = 0; $command -lt $allCommands.Count; $command++) {
            if ($command -ne $index) { $allCommands[$command] }
        }
        Assert-Menu @($photo) $visible
    }
    $preferences.SetValue('DisabledCommands', 0xe0, 'DWord')
    Assert-Menu @($photo) $allCommands[0..4]
    Assert-Menu @($photo, $folder) @()
    $preferences.SetValue('DisabledCommands', -1, 'DWord')
    Assert-Menu @($photo) @()
    $preferences.SetValue('DisabledCommands', 'invalid', 'String')
    Assert-Menu @($photo) $allCommands
    $preferences.SetValue('DisabledCommands', $checksumPreference, 'DWord')
    Assert-Menu @($photo) ($allCommands + $checksum)
    Assert-Menu @($other, $unicode) @($add, 'Add to ZIP', 'Add to 7z', $checksum)
    Assert-Menu @($folder) @($add, 'Add to Folder.zip.zip', 'Add to Folder.zip.7z')
    Assert-Menu @($photo, $folder) $group
    $preferences.SetValue('DisabledCommands', ($checksumPreference -bor 0xff), 'DWord')
    Assert-Menu @($photo) @($checksum)
    Assert-Menu @($folder) @()
    if ($CloudPlaceholder) {
        Assert-Menu @('--cloud-placeholder', $cloudRoot) @($checksum)
        if (Test-Path -LiteralPath $cloudRoot) { throw 'The Cloud Files test directory was not removed.' }
        Write-Host 'SHA-256 menu discovery left the placeholder dehydrated.'
    }
    $preferences.SetValue('DisabledCommands', ($checksumPreference -bor 0x100), 'DWord')
    Assert-Menu @($photo) $allCommands
} finally {
    $preferences.Dispose()
    [Microsoft.Win32.Registry]::CurrentUser.DeleteSubKeyTree($preferencesPrefix)
}
Write-Host "Verified $($packageFile.Name), $($extensions.Count) extensions, ten Explorer selections and nine per-user command switches."

if ($PortablePackage) {
    $portableFile = Get-Item -LiteralPath $PortablePackage
    Assert-Checksum $portableFile
    $portableLayout = Join-Path $root 'portable'
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [IO.Compression.ZipFile]::ExtractToDirectory($portableFile.FullName, $portableLayout)
    $appFiles = @('xxtract.exe', 'WINDOWS-RELEASE.md', 'LICENSE-APACHE', 'LICENSE-MIT',
        'THIRD-PARTY-NOTICES.txt', 'SBOM.cdx.json')
    $appFiles += @(Get-ChildItem -LiteralPath $layout -File | Where-Object Name -Match '^(?:vcruntime|msvcp|concrt)140[_0-9a-z]*\.dll$' |
        Select-Object -ExpandProperty Name)
    $expectedFiles = $appFiles + @('xxtract.portable', 'portable-readme.txt', 'register-windows.ps1')
    $actualFiles = @(Get-ChildItem -LiteralPath $portableLayout | Select-Object -ExpandProperty Name)
    if (Compare-Object $expectedFiles $actualFiles) { throw 'Unexpected files in the portable ZIP.' }
    foreach ($name in $appFiles) {
        if ((Get-FileHash -LiteralPath "$portableLayout/$name").Hash -cne (Get-FileHash -LiteralPath "$layout/$name").Hash) {
            throw "Portable file differs from the MSIX: $name."
        }
    }
    if ((Read-Output "$portableLayout/xxtract.exe" @('--explorer-types')) -cne $types) {
        throw 'Unexpected portable archive extension list.'
    }
    Write-Host "Verified $($portableFile.Name), its app-local runtime and its executable."
}

# Install prebuilt xxv.exe and xv.exe for the current Windows user.
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string] $Source
)

$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') {
    throw 'Run this installer on Windows.'
}

$sourcePath = (Resolve-Path -LiteralPath $Source).ProviderPath
foreach ($name in 'xxv.exe', 'xv.exe') {
    if (-not (Test-Path -LiteralPath (Join-Path $sourcePath $name) -PathType Leaf)) {
        throw "Missing $name in $sourcePath."
    }
}

$programs = [Environment]::GetFolderPath([Environment+SpecialFolder]::Programs)
$localData = [Environment]::GetFolderPath([Environment+SpecialFolder]::LocalApplicationData)
if (-not $programs -or -not $localData) {
    throw 'Windows could not locate the Start menu or local app data for the current user.'
}

$install = Join-Path $localData 'Programs\xxv'
$revision = [Guid]::NewGuid().ToString('N')
$stage = Join-Path $install "app-$revision"
$shortcut = Join-Path $programs 'xxv.lnk'
$tempShortcut = Join-Path $programs "xxv-$revision.lnk"
$installed = $false
$previous = $null

try {
    [void] [IO.Directory]::CreateDirectory($stage)
    [void] [IO.Directory]::CreateDirectory($programs)
    foreach ($name in 'xxv.exe', 'xv.exe') {
        Copy-Item -LiteralPath (Join-Path $sourcePath $name) -Destination $stage
    }
    Get-ChildItem -LiteralPath $sourcePath -File -Filter '*.dll' |
        Copy-Item -Destination $stage

    Push-Location -LiteralPath $stage
    try {
        foreach ($name in 'xxv.exe', 'xv.exe') {
            & (Join-Path $stage $name) --version
            if ($LASTEXITCODE -ne 0) {
                throw "$name failed its startup check."
            }
        }
    } finally {
        Pop-Location
    }

    $shell = New-Object -ComObject WScript.Shell
    if (Test-Path -LiteralPath $shortcut -PathType Leaf) {
        $previousTarget = $shell.CreateShortcut($shortcut).TargetPath
        $previousFolder = Split-Path -Parent $previousTarget
        if ([IO.Path]::GetFileName($previousTarget) -ne 'xxv.exe' -or
            (Split-Path -Parent $previousFolder) -ne $install -or
            (Split-Path -Leaf $previousFolder) -notmatch '^app-[a-f0-9]{32}$') {
            throw "The Start menu shortcut already points to another installation: $shortcut"
        }
        $previous = $previousFolder
    }

    $link = $shell.CreateShortcut($tempShortcut)
    $link.TargetPath = Join-Path $stage 'xxv.exe'
    $link.WorkingDirectory = $stage
    $link.Description = 'Connect to your machines and share this computer with xv'
    $link.WindowStyle = 7
    $link.Save()

    if ($previous) {
        $backupShortcut = Join-Path $programs "xxv-$revision.backup.lnk"
        [IO.File]::Replace($tempShortcut, $shortcut, $backupShortcut)
        $installed = $true
        Remove-Item -LiteralPath $backupShortcut -ErrorAction SilentlyContinue
    } else {
        [IO.File]::Move($tempShortcut, $shortcut)
        $installed = $true
    }
    Write-Output "Installed xxv at $stage"
    if ($previous) {
        Write-Output "Previous installation retained at $previous"
    }
} finally {
    if (-not $installed) {
        Remove-Item -LiteralPath $tempShortcut -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath $stage -Recurse -ErrorAction SilentlyContinue
    }
}

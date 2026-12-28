# Build xxplorer and pack it as an installer for one person (WIN-K01). Prints the installer's path.
#
#   scripts\package-windows.ps1 [-Output FOLDER] [-Version 0.1.0] [-NoBuild]
#
# It needs WiX 3 and the source from scripts/fetch-libarchive.sh. Nothing is signed (WIN-K02).
param([string]$Output, [string]$Version, [switch]$NoBuild)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot\..\..").Path
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "$root\target" }
if (-not $Output) { $Output = "$target\package" }
$metadata = cargo metadata --format-version 1 --no-deps --manifest-path "$root\Cargo.toml" | ConvertFrom-Json
if (-not $Version) {
    $Version = ($metadata.packages | Where-Object name -eq 'xxplorer').version
}
# A pre-release's name isn't in the number Windows compares.
$number = $Version.Split('-')[0]

function Run {
    $program, $rest = $args
    & $program @rest | Out-Host
    if ($LASTEXITCODE) { throw "$program failed ($LASTEXITCODE)" }
}

# The C runtime is built in: a new PC may not have Microsoft's.
$triple = 'x86_64-pc-windows-msvc'
if (-not $NoBuild) {
    $env:RUSTFLAGS = '-C target-feature=+crt-static'
    Run cargo build --locked --release --manifest-path "$root\Cargo.toml" -p xxplorer `
        --bin xxplorer --bin xxplorer-thumbnailer --bin xxdu --target $triple --target-dir $target
}

$files = Join-Path ([IO.Path]::GetTempPath()) "xxplorer-package-$PID"
New-Item -ItemType Directory $files, $Output -Force | Out-Null
try {
    foreach ($program in 'xxplorer.exe', 'xxplorer-thumbnailer.exe', 'xxdu.exe') {
        Copy-Item "$target\$triple\release\$program" $files
        $bytes = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes("$files\$program"))
        if ($bytes -match '(?i)(vcruntime|msvcp)140[_0-9a-z]*\.dll') {
            throw "$program needs $($Matches[0]), which a new PC may not have"
        }
    }
    foreach ($license in 'APACHE', 'MIT') {
        Copy-Item "$root\LICENSE-$license" "$files\LICENSE-$license.txt"
    }
    $icon = Get-ChildItem "$target\$triple\release\build" -Recurse -Filter xxplorer.ico |
        Sort-Object LastWriteTime | Select-Object -Last 1
    Copy-Item $icon.FullName "$files\xxplorer.ico"
    Run python "$PSScriptRoot\third-party-notices.py" "$files\THIRD-PARTY-NOTICES.txt" --target $triple

    $wix = if ($env:WIX) { "$env:WIX\bin\" } else { '' }
    $made = "$Output\xxplorer-windows-x86_64.msi"
    Run "${wix}candle.exe" -nologo -arch x64 "-dVersion=$number" "-dFiles=$files" `
        -out "$files\xxplorer.wixobj" "$root\xxplorer\packaging\windows\xxplorer.wxs"
    # ICE64 and ICE91 warn about folders that differ for each person, which is the point here.
    Run "${wix}light.exe" -nologo '-sice:ICE64' '-sice:ICE91' -spdb -out $made "$files\xxplorer.wixobj"
    Write-Output $made
} finally {
    Remove-Item $files -Recurse -Force
}

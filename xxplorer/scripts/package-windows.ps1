# Build xxplorer and pack it as an installer for one person (WIN-K01). Prints the installer's path.
#
#   scripts\package-windows.ps1 [-Output FOLDER] [-Version 0.1.0] [-NoBuild]
#
# It needs WiX 3, the Windows SDK and the source from scripts/fetch-libarchive.sh. Nothing is signed (WIN-K02).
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

# Says in the program's manifest that it can use long paths (WIN-B08). GPUI brings the rest of the
# manifest inside the program, so this is added to the finished file.
function AllowLongPaths($program) {
    Run $mt -nologo "-inputresource:$program;#1" -manifest "$root\xxplorer\packaging\windows\long-paths.manifest" `
        "-outputresource:$program;#1"
    $read = "$program.manifest"
    Run $mt -nologo "-inputresource:$program;#1" "-out:$read"
    $xml = [xml](Get-Content $read -Raw)
    Remove-Item $read
    foreach ($entry in @(
            @('requestedExecutionLevel', 'level', 'asInvoker'),
            @('supportedOS', 'Id', '{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}'),
            @('assemblyIdentity', 'name', 'Microsoft.Windows.Common-Controls'),
            @('dpiAwareness', '', 'PerMonitorV2'),
            @('heapType', '', 'SegmentHeap'),
            @('longPathAware', '', 'true'))) {
        $name, $attribute, $value = $entry
        $found = @($xml.SelectNodes("//*[local-name()='$name']") |
            ForEach-Object { if ($attribute) { $_.GetAttribute($attribute) } else { $_.InnerText.Trim() } })
        if ($found -notcontains $value) { throw "The manifest of $program lacks $name $value" }
    }
}

# The C runtime is built in: a new PC may not have Microsoft's.
$triple = 'x86_64-pc-windows-msvc'
if (-not $NoBuild) {
    $env:RUSTFLAGS = '-C target-feature=+crt-static'
    Run cargo build --locked --release --manifest-path "$root\Cargo.toml" -p xxplorer `
        --bin xxplorer --bin xxplorer-thumbnailer --bin xxdu --target $triple --target-dir $target
}

$mt = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\10.*\x64\mt.exe" |
    Sort-Object { [version]$_.Directory.Parent.Name } | Select-Object -Last 1 -ExpandProperty FullName
if (-not $mt) { throw 'mt.exe of the Windows SDK is missing' }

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
    # The thumbnailer has no window and no manifest.
    AllowLongPaths "$files\xxplorer.exe"
    AllowLongPaths "$files\xxdu.exe"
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

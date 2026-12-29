# Build xxplorer and pack it as an installer for one person (WIN-K01). Prints the installer's path.
#
#   scripts\package-windows.ps1 [-Output FOLDER] [-Version 0.1.0] [-NoBuild]
#     [-SigningThumbprint THUMBPRINT -TimestampServer URL -SignTool PATH]
#
# It needs WiX 3 and the source from scripts/fetch-libarchive.sh. Signing is opt-in (WIN-K02).
param(
    [string]$Output,
    [string]$Version,
    [switch]$NoBuild,
    [string]$SigningThumbprint,
    [uri]$TimestampServer,
    [string]$SignTool = 'signtool.exe'
)
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/windows-authenticode.ps1"
$signing = $SigningThumbprint -or $TimestampServer
if ($signing) {
    if ($SigningThumbprint -notmatch '^[0-9a-fA-F]{40}$' -or !$TimestampServer -or
        !$TimestampServer.IsAbsoluteUri -or $TimestampServer.Scheme -notin 'http', 'https' -or
        $TimestampServer.UserInfo -or $TimestampServer.Fragment) {
        throw 'Provide a certificate thumbprint and an absolute RFC 3161 timestamp server URL'
    }
    $certificate = Get-Item -LiteralPath "Cert:\CurrentUser\My\$SigningThumbprint" -ErrorAction SilentlyContinue
    if (!$certificate -or !$certificate.HasPrivateKey) {
        throw 'The requested signing certificate and its private key must be available in CurrentUser\My'
    }
    $SignTool = (Get-Command $SignTool -CommandType Application).Source
}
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

$temporary = [IO.Path]::TrimEndingDirectorySeparator((Get-Item -LiteralPath ([IO.Path]::GetTempPath())).FullName)
$files = Join-Path $temporary "xxplorer-package-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Path $Output -Force | Out-Null
New-Item -ItemType Directory -Path $files | Out-Null
try {
    foreach ($program in 'xxplorer.exe', 'xxplorer-thumbnailer.exe', 'xxdu.exe') {
        Copy-Item "$target\$triple\release\$program" $files
        $bytes = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes("$files\$program"))
        if ($bytes -match '(?i)(vcruntime|msvcp)140[_0-9a-z]*\.dll') {
            throw "$program needs $($Matches[0]), which a new PC may not have"
        }
        if ($signing) {
            Sign-WindowsReleaseFile "$files\$program" $SigningThumbprint $TimestampServer $SignTool
        }
    }
    foreach ($license in 'APACHE', 'MIT') {
        Copy-Item "$root\LICENSE-$license" "$files\LICENSE-$license.txt"
    }
    $icon = Get-ChildItem "$target\$triple\release\build" -Recurse -Filter xxplorer.ico |
        Sort-Object LastWriteTime | Select-Object -Last 1
    Copy-Item $icon.FullName "$files\xxplorer.ico"
    $sbomName = 'xxplorer-windows-x86_64.cdx.json'
    Run python "$PSScriptRoot\third-party-notices.py" "$files\THIRD-PARTY-NOTICES.txt" --target $triple --sbom-output "$files\$sbomName"

    $wix = if ($env:WIX) { "$env:WIX\bin\" } else { '' }
    $msiName = 'xxplorer-windows-x86_64.msi'
    $stagedMsi = "$files\$msiName"
    Run "${wix}candle.exe" -nologo -arch x64 "-dVersion=$number" "-dFiles=$files" `
        -out "$files\xxplorer.wixobj" "$root\xxplorer\packaging\windows\xxplorer.wxs"
    # ICE64 and ICE91 warn about folders that differ for each person, which is the point here.
    Run "${wix}light.exe" -nologo '-sice:ICE64' '-sice:ICE91' -spdb -out $stagedMsi "$files\xxplorer.wixobj"
    if ($signing) {
        Sign-WindowsReleaseFile $stagedMsi $SigningThumbprint $TimestampServer $SignTool
    }
    Copy-Item -LiteralPath $stagedMsi -Destination $Output
    Copy-Item -LiteralPath "$files\$sbomName" -Destination $Output
    Write-Output (Join-Path $Output $msiName)
} finally {
    $staging = Get-Item -LiteralPath $files
    if ($staging.Parent.FullName -ine $temporary -or ($staging.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "The package staging directory moved unexpectedly: $files"
    }
    foreach ($file in $staging.GetFiles()) { $file.Delete() }
    $staging.Delete()
}

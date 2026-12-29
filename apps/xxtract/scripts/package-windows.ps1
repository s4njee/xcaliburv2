# Build an MSIX and leave its source layout available for local developer registration.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Program,
    [Parameter(Mandatory)][string]$OutputDirectory,
    [ValidatePattern('^\d+\.\d+\.\d+\.\d+$')][string]$Version = '0.0.1.0',
    [string]$CertificateThumbprint,
    [string]$TimestampUrl,
    [switch]$SmokeTest,
    [switch]$PortableZip
)

$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') { throw 'Run this script on Windows.' }
if ([bool]$CertificateThumbprint -ne [bool]$TimestampUrl) {
    throw 'Supply both the signing certificate thumbprint and the timestamp server.'
}
$certificate = $null
if ($CertificateThumbprint) {
    $certificate = Get-Item -LiteralPath "Cert:/CurrentUser/My/$CertificateThumbprint"
    if (!$certificate.HasPrivateKey) { throw 'The selected signing certificate has no private key.' }
}
$app = Get-Item -LiteralPath $Program
if ($app -isnot [IO.FileInfo] -or $app.Name -ne 'xxtract.exe') { throw 'Pass the path to xxtract.exe.' }
$repo = (Resolve-Path -LiteralPath "$PSScriptRoot/../../..").Path
$assets = Join-Path $PSScriptRoot '../assets/windows'
$kit = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits/10/bin'
$sdk = Get-ChildItem -LiteralPath $kit -Directory |
    Where-Object { $_.Name -match '^10\.0\.\d+\.\d+$' -and (Test-Path -LiteralPath "$($_.FullName)/x64/makeappx.exe") } |
    Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1
if (!$sdk) { throw 'Install the Windows SDK with MakeAppx.' }
$sdkTools = Join-Path $sdk.FullName 'x64'

function Invoke-BuildTool([string]$Tool, [string[]]$Arguments) {
    & $Tool @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Tool failed with exit code $LASTEXITCODE." }
}

function Copy-CppRuntime([string]$Binary, [string]$Destination) {
    $imports = & dumpbin.exe /nologo /dependents $Binary
    if ($LASTEXITCODE -ne 0) { throw "Could not inspect runtime dependencies of $Binary." }
    $runtime = $imports |
        Select-String -Pattern '^\s+((?:vcruntime|msvcp|concrt)140[_0-9a-z]*\.dll)\s*$' |
        ForEach-Object { $_.Matches[0].Groups[1].Value } |
        Sort-Object -Unique
    if ($runtime) {
        if (!$env:VCToolsRedistDir) { throw 'Use a Visual Studio developer shell with the C++ redistributable files.' }
        $crt = Join-Path $env:VCToolsRedistDir 'x64/Microsoft.VC143.CRT'
        foreach ($name in $runtime) {
            Copy-Item -LiteralPath (Join-Path $crt $name) -Destination $Destination
        }
    }
}

function Write-Sha256([string]$File) {
    $hash = Get-FileHash -LiteralPath $File -Algorithm SHA256
    "$($hash.Hash.ToLowerInvariant())  $([IO.Path]::GetFileName($File))" |
        Set-Content -LiteralPath "$File.sha256" -Encoding ascii
}

# Capture redirected stdout from both GUI and console subsystem builds.
$start = [Diagnostics.ProcessStartInfo]::new($app.FullName, '--explorer-types')
$start.UseShellExecute = $false
$start.RedirectStandardOutput = $true
$process = [Diagnostics.Process]::Start($start)
try {
    $types = $process.StandardOutput.ReadToEnd().Trim()
    $process.WaitForExit()
    if ($process.ExitCode -ne 0 -or $types -cnotmatch '^[a-z0-9]+(;[a-z0-9]+)*$') {
        throw 'The executable did not return a valid archive extension list.'
    }
} finally {
    $process.Dispose()
}

$output = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
if (Test-Path -LiteralPath $output) { throw 'Choose a new output directory for this candidate.' }
$layout = Join-Path $output 'layout'
New-Item -ItemType Directory -Path $layout | Out-Null
$nativeBuild = Join-Path $output 'native-build'
$buildShellTest = if ($SmokeTest) { 'ON' } else { 'OFF' }
Invoke-BuildTool cmake @('-S', "$assets/explorer", '-B', $nativeBuild, '-G',
    'Visual Studio 17 2022', '-A', 'x64', "-DXXTRACT_EXTENSIONS=$types",
    "-DXXTRACT_BUILD_SHELL_TEST=$buildShellTest")
Invoke-BuildTool cmake @('--build', $nativeBuild, '--config', 'Release')
Copy-Item -LiteralPath $app.FullName -Destination "$layout/xxtract.exe"
Copy-Item -LiteralPath "$nativeBuild/Release/xxtract-explorer.dll" -Destination "$layout/xxtract-explorer.dll"
Copy-CppRuntime "$layout/xxtract.exe" $layout
Copy-Item -LiteralPath "$repo/LICENSE-APACHE", "$repo/LICENSE-MIT" -Destination $layout
Copy-Item -LiteralPath "$PSScriptRoot/../docs/windows-release.md" -Destination "$layout/WINDOWS-RELEASE.md"

[xml]$manifest = Get-Content -LiteralPath "$assets/explorer/AppxManifest.xml" -Raw
$manifest.Package.Identity.Version = $Version
if ($certificate) {
    $manifest.Package.Identity.Publisher = $certificate.Subject
    foreach ($binary in 'xxtract.exe', 'xxtract-explorer.dll') {
        Invoke-BuildTool "$sdkTools/signtool.exe" @('sign', '/fd', 'SHA256', '/tr', $TimestampUrl,
            '/td', 'SHA256', '/sha1', $certificate.Thumbprint, "$layout/$binary")
        Invoke-BuildTool "$sdkTools/signtool.exe" @('verify', '/pa', '/tw', "$layout/$binary")
    }
}
Invoke-BuildTool python @("$repo/xxplorer/scripts/third-party-notices.py", "$layout/THIRD-PARTY-NOTICES.txt",
    '--target', 'x86_64-pc-windows-msvc', '--app', 'xxtract', '--sbom-output', "$layout/SBOM.cdx.json")
$formatNodes = $manifest.Package.Applications.Application.Extensions.Extension |
    Where-Object { $_.Category -eq 'windows.fileTypeAssociation' }
$association = $formatNodes.SelectSingleNode(".//*[local-name()='SupportedFileTypes']")
foreach ($extension in $types.Split(';')) {
    $node = $manifest.CreateElement('uap', 'FileType', $association.NamespaceURI)
    $node.InnerText = ".$extension"
    [void]$association.AppendChild($node)
}
$manifest.Save("$layout/AppxManifest.xml")

Add-Type -AssemblyName System.Drawing
$icon = [Drawing.Icon]::new((Resolve-Path -LiteralPath "$assets/xxtract.ico").Path, 256, 256)
try {
    $source = $icon.ToBitmap()
    try {
        foreach ($logo in @(@('StoreLogo.png', 50), @('Square44x44Logo.png', 44), @('Square150x150Logo.png', 150))) {
            $bitmap = [Drawing.Bitmap]::new($source, $logo[1], $logo[1])
            try { $bitmap.Save("$layout/$($logo[0])", [Drawing.Imaging.ImageFormat]::Png) }
            finally { $bitmap.Dispose() }
        }
    } finally {
        $source.Dispose()
    }
} finally {
    $icon.Dispose()
}

$packagePath = Join-Path $output "xxtract-$Version-x64.msix"
Invoke-BuildTool "$sdkTools/makeappx.exe" @('pack', '/d', $layout, '/p', $packagePath)
if ($certificate) {
    Invoke-BuildTool "$sdkTools/signtool.exe" @('sign', '/fd', 'SHA256', '/tr', $TimestampUrl,
        '/td', 'SHA256', '/sha1', $certificate.Thumbprint, $packagePath)
    Invoke-BuildTool "$sdkTools/signtool.exe" @('verify', '/pa', '/tw', $packagePath)
}
Write-Sha256 $packagePath
$portablePath = $null
if ($PortableZip) {
    $portableLayout = Join-Path $output 'portable-layout'
    New-Item -ItemType Directory -Path $portableLayout | Out-Null
    $files = @('xxtract.exe', 'WINDOWS-RELEASE.md', 'LICENSE-APACHE', 'LICENSE-MIT',
        'THIRD-PARTY-NOTICES.txt', 'SBOM.cdx.json')
    $files += @(Get-ChildItem -LiteralPath $layout -File | Where-Object Name -Match '^(?:vcruntime|msvcp|concrt)140[_0-9a-z]*\.dll$' |
        Select-Object -ExpandProperty Name)
    Copy-Item -LiteralPath ($files | ForEach-Object { Join-Path $layout $_ }) -Destination $portableLayout
    Copy-Item -LiteralPath "$PSScriptRoot/register-windows.ps1", "$assets/portable-readme.txt" -Destination $portableLayout
    New-Item -ItemType File -Path "$portableLayout/xxtract.portable" | Out-Null
    $portablePath = Join-Path $output "xxtract-$Version-x64-portable.zip"
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [IO.Compression.ZipFile]::CreateFromDirectory($portableLayout, $portablePath)
    Write-Sha256 $portablePath
}
if ($SmokeTest) {
    $signatureCheck = @{}
    if ($certificate) { $signatureCheck.SignTool = "$sdkTools/signtool.exe" }
    & "$PSScriptRoot/test-windows-package.ps1" -Package $packagePath -MakeAppx "$sdkTools/makeappx.exe" `
        -ShellProbe "$nativeBuild/Release/xxtract-shell-test.exe" -PortablePackage $portablePath @signatureCheck
}
$releaseNotes = Join-Path $output "xxtract-$Version-x64-release-notes.md"
Copy-Item -LiteralPath "$layout/WINDOWS-RELEASE.md" -Destination $releaseNotes
Write-Sha256 $releaseNotes
Write-Output $packagePath
if ($portablePath) { Write-Output $portablePath }
Write-Host "Release notes written to $releaseNotes."

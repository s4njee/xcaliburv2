[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$OutputDirectory,
    [ValidatePattern('^\d+\.\d+\.\d+\.\d+$')][string]$Version = '0.0.1.0',
    [string]$CertificateThumbprint,
    [string]$TimestampUrl,
    [switch]$PortableZip
)

$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') { throw 'Run this script in an x64 Visual Studio developer shell.' }
if ([bool]$CertificateThumbprint -ne [bool]$TimestampUrl) {
    throw 'Supply both the signing certificate thumbprint and the timestamp server.'
}
$output = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
$failed = [Collections.Generic.List[string]]::new()

function Test-Cargo([string]$Name, [string[]]$Arguments) {
    Write-Host "Running $Name"
    & cargo @Arguments
    if ($LASTEXITCODE -ne 0) { $failed.Add($Name) }
}

function Test-ExplorerRegistration([string]$Program) {
    $name = "candidate-$([guid]::NewGuid().ToString('N'))"
    $root = "HKCU:\Software\xxtract-registration-tests\$name"
    $zip = "$root\.zip"
    New-Item -Path $zip -Force | Out-Null
    Set-Item -LiteralPath $zip -Value 'OtherApp.Archive'
    try {
        & "$PSScriptRoot/register-windows.ps1" -Program $Program -TestKey $name
        $shell = "$root\SystemFileAssociations\.zip\shell"
        foreach ($action in 'extract-here', 'extract-to-folder', 'extract-to', 'test') {
            $command = (Get-Item -LiteralPath "$shell\xxtract.$action\command").GetValue('')
            if ($command -notlike ('"*xxtract.exe" --{0} -- "%1"' -f $action)) {
                throw "Unexpected registered command for $action."
            }
        }
        & "$PSScriptRoot/register-windows.ps1" -Program $Program -DisableCommand 'extract-here', 'compress' -TestKey $name
        if ((Test-Path -LiteralPath "$shell\xxtract.extract-here") -or
            (Test-Path -LiteralPath "$root\Directory\shell\xxtract.compress") -or
            (Test-Path -LiteralPath "$root\*\shell\xxtract.compress") -or
            !(Test-Path -LiteralPath "$shell\xxtract.test\command") -or
            (Get-Item -LiteralPath $zip).GetValue('') -ne 'OtherApp.Archive') {
            throw 'Changing the classic menu removed the wrong command or changed the default app.'
        }
        & "$PSScriptRoot/register-windows.ps1" -Program $Program -TestKey $name
        if (!(Test-Path -LiteralPath "$shell\xxtract.extract-here\command") -or
            !(Test-Path -LiteralPath "$root\*\shell\xxtract.compress\command")) {
            throw 'The classic menu could not be restored.'
        }
        & "$PSScriptRoot/register-windows.ps1" -Remove -TestKey $name
        if ((Get-Item -LiteralPath $zip).GetValue('') -ne 'OtherApp.Archive' -or
            (Test-Path -LiteralPath "$shell\xxtract.extract-here") -or
            (Test-Path -LiteralPath "$root\Applications\xxtract.exe")) {
            throw 'Unregistration changed another handler or left a command installed.'
        }
    } finally {
        $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Software\xxtract-registration-tests', $true)
        if ($key) {
            try { $key.DeleteSubKeyTree($name, $false) }
            finally { $key.Dispose() }
        }
    }
}

Push-Location -LiteralPath "$PSScriptRoot/.."
try {
    Test-Cargo 'xxtract formatting' @('fmt', '-p', 'xc-core', '-p', 'xt-core', '-p', 'xt-ui', '-p', 'xxtract', '--check')
    Test-Cargo 'xxtract Clippy' @('clippy', '--locked', '-p', 'xt-core', '-p', 'xt-ui', '-p', 'xxtract',
        '--all-targets', '--', '-D', 'warnings')
    Test-Cargo 'xxtract tests' @('test', '--locked', '-p', 'xt-core', '-p', 'xt-ui', '-p', 'xxtract')
    Test-Cargo 'Windows archive engine tests' @('test', '--locked', '-p', 'xc-core',
        '--test', 'windows_desktop', '--test', 'windows_transaction', '--test', 'encrypted_jobs',
        '--test', 'create_mapped', '--test', 'verify_members')
    if ($env:XXTRACT_TEST_RAR4) {
        Test-Cargo 'RAR4 interop with 7-Zip' @('test', '--locked', '-p', 'xc-core',
            '--test', 'windows_desktop', 'legacy_rar_matches_seven_zip', '--', '--ignored', '--exact')
    }
    Test-Cargo 'Windows extraction journal recovery' @('test', '--locked', '-p', 'xc-core',
        '--lib', 'entry::transaction::windows_tests::an_interrupted_extraction_recovers_the_parked_original',
        '--', '--exact')
    Test-Cargo 'Windows extraction rollback and destination errors' @('test', '--locked', '-p', 'xc-core',
        '--lib', 'entry::extract::tests::')
    Test-Cargo 'Verified archive publication' @('test', '--locked', '-p', 'xc-core',
        '--lib', 'job::check::tests::a_write_that_goes_wrong_is_found_and_publishes_nothing',
        '--', '--exact')
    Test-Cargo 'xxtract release build' @('build', '--locked', '--release', '-p', 'xxtract', '--target', 'x86_64-pc-windows-msvc')
    if (!$failed.Count) {
        $metadata = (cargo metadata --locked --format-version 1 --no-deps) | ConvertFrom-Json
        if ($LASTEXITCODE -ne 0) { throw 'Could not locate the Cargo target directory.' }
        $release = Join-Path $metadata.target_directory 'x86_64-pc-windows-msvc/release/xxtract.exe'
        $packaging = @{
            Program = $release
            OutputDirectory = $output
            Version = $Version
            CertificateThumbprint = $CertificateThumbprint
            TimestampUrl = $TimestampUrl
            SmokeTest = $true
            PortableZip = $PortableZip
        }
        Test-ExplorerRegistration $release
        & "$PSScriptRoot/package-windows.ps1" @packaging
    }
} finally {
    Pop-Location
}
if ($failed.Count) { throw "Failed Windows checks - $($failed -join ', ')." }

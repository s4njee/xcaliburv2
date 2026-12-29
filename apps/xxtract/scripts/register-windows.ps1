# Register an existing xxtract build with Explorer for the current user.
[CmdletBinding(DefaultParameterSetName = 'Register')]
param(
    [Parameter(Mandatory, ParameterSetName = 'Register')][string]$Program,
    [Parameter(ParameterSetName = 'Register')]
    [ValidateSet('extract-here', 'extract-to-folder', 'extract-to', 'test', 'compress')]
    [string[]]$DisableCommand = @(),
    [Parameter(Mandatory, ParameterSetName = 'Remove')][switch]$Remove,
    [Parameter(DontShow)][ValidatePattern('^[a-zA-Z0-9.-]+$')][string]$TestKey
)

$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') { throw 'Run this script on Windows.' }

$classes = if ($TestKey) { "HKCU:\Software\xxtract-registration-tests\$TestKey" } else { 'HKCU:\Software\Classes' }
$application = "$classes\Applications\xxtract.exe"
$type = 'dev.xxtract.Xxtract.Archive'
$class = "$classes\$type"
$legacyExtensions = 'zip', '7z', 'rar', 'tar', 'tgz', 'tbz', 'tbz2', 'txz', 'tzst', 'gz', 'bz2', 'xz', 'zst', 'lz4', 'cab', 'cpio', 'iso', 'lha', 'ar', 'xar'
$extract = [ordered]@{
    'extract-here' = 'Extract here with xxtract'
    'extract-to-folder' = 'Extract to archive folder with xxtract'
    'extract-to' = 'Extract to... with xxtract'
    'test' = 'Test archive with xxtract'
}

function Set-ClassValue([string]$Key, [string]$Name, [string]$Value) {
    $subkey = $Key.Substring('HKCU:\'.Length)
    $registry = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($subkey)
    try { $registry.SetValue($Name, $Value, [Microsoft.Win32.RegistryValueKind]::String) }
    finally { $registry.Dispose() }
}

function Register-Verb([string]$Key, [string]$Label, [string]$Option) {
    Set-ClassValue $Key 'MUIVerb' $Label
    Set-ClassValue $Key 'Icon' ('"{0}",0' -f $exe)
    Set-ClassValue $Key 'MultiSelectModel' 'Single'
    Set-ClassValue "$Key\command" '' ('"{0}" --{1} -- "%1"' -f $exe, $Option)
}

function Remove-ClassKey([string]$Key) {
    if (Test-Path -LiteralPath $Key) { Remove-Item -LiteralPath $Key -Recurse }
}

function Get-RegisteredExtensions {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey(
        "$application\SupportedTypes".Substring('HKCU:\'.Length))
    if ($null -ne $key) {
        try { $key.GetValueNames() | Where-Object { $_ -cmatch '^\.[a-z0-9]+$' } | ForEach-Object { $_.Substring(1) } }
        finally { $key.Dispose() }
    }
}

function Remove-ArchiveTypes([string[]]$Extensions) {
    foreach ($extension in $Extensions) {
        foreach ($verb in $extract.Keys) {
            Remove-ClassKey "$classes\SystemFileAssociations\.$extension\shell\xxtract.$verb"
        }
        $openWith = "$classes\.$extension\OpenWithProgids"
        $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($openWith.Substring('HKCU:\'.Length), $true)
        if ($null -ne $key) {
            try { $key.DeleteValue($type, $false) }
            finally { $key.Dispose() }
        }
    }
}

$registeredExtensions = @(Get-RegisteredExtensions)
if ($Remove) {
    Remove-ArchiveTypes (($legacyExtensions + $registeredExtensions) | Sort-Object -Unique)
    foreach ($kind in '*', 'Directory') {
        Remove-ClassKey "$classes\$kind\shell\xxtract.compress"
    }
    Remove-ClassKey $application
    Remove-ClassKey $class
    return
}

$binary = Get-Item -LiteralPath $Program
if ($binary -isnot [IO.FileInfo] -or $binary.Name -ne 'xxtract.exe') {
    throw 'Pass the path to xxtract.exe.'
}
$exe = $binary.FullName
$start = [Diagnostics.ProcessStartInfo]::new($exe, '--explorer-types')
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
$extensions = $types.Split(';')
Remove-ArchiveTypes (($legacyExtensions + $registeredExtensions) | Where-Object { $_ -notin $extensions })
Remove-ClassKey "$application\SupportedTypes"
$open = '"{0}" -- "%1"' -f $exe
Set-ClassValue $application 'FriendlyAppName' 'xxtract'
Set-ClassValue "$application\shell\open\command" '' $open
Set-ClassValue $class '' 'Archive (xxtract)'
Set-ClassValue "$class\DefaultIcon" '' ('"{0}",0' -f $exe)
Set-ClassValue "$class\shell\open\command" '' $open
foreach ($extension in $extensions) {
    Set-ClassValue "$application\SupportedTypes" ".$extension" ''
    Set-ClassValue "$classes\.$extension\OpenWithProgids" $type ''
    foreach ($verb in $extract.Keys) {
        $key = "$classes\SystemFileAssociations\.$extension\shell\xxtract.$verb"
        if ($verb -in $DisableCommand) { Remove-ClassKey $key }
        else { Register-Verb $key $extract[$verb] $verb }
    }
}
foreach ($kind in '*', 'Directory') {
    $key = "$classes\$kind\shell\xxtract.compress"
    if ('compress' -in $DisableCommand) { Remove-ClassKey $key }
    else { Register-Verb $key 'Compress with xxtract' 'compress' }
}

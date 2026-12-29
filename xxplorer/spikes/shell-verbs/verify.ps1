param([Parameter(Mandatory)][string] $Probe)

$ErrorActionPreference = 'Stop'
$exe = (Resolve-Path -LiteralPath $Probe).Path
$id = [guid]::NewGuid().ToString('N')
$folder = Join-Path ([IO.Path]::GetTempPath()) "xxplorer-verb-$id"
$keyName = "Software\XXplorerVerbProbe-$id"
$previousPath = $env:XXPLORER_VERB_PROBE_PATH
New-Item -ItemType Directory -Path $folder | Out-Null
$paths = 'alpha.txt', "$([char]0x03B2) file.txt" | ForEach-Object { Join-Path $folder $_ }

function Invoke-Probe([string[]] $ProbeArguments, [int] $ExpectedExit, [switch] $Timeout) {
    $start = [Diagnostics.ProcessStartInfo]::new($exe)
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardOutput = $true
    foreach ($argument in $ProbeArguments) { $start.ArgumentList.Add($argument) }
    $process = [Diagnostics.Process]::Start($start)
    try {
        $answer = $process.StandardOutput.ReadToEndAsync()
        $finished = $process.WaitForExit(5000)
        if (!$finished) {
            $process.Kill()
            if (!$process.WaitForExit(5000)) { throw 'Could not reap fixture process' }
        }
        $output = $answer.GetAwaiter().GetResult().Trim()
        if ($ProbeArguments[0] -ne 'static' -and $output -ne 'IExplorerCommand received both selected paths') {
            throw "Fixture did not receive the selected paths. Output: $output"
        }
        if ($Timeout) {
            if ($finished) { throw 'The hanging handler exited on its own' }
            'hanging handler terminated after its deadline'
        } else {
            if (!$finished -or $process.ExitCode -ne $ExpectedExit) {
                throw "$($ProbeArguments[0]) exited $($process.ExitCode), expected $ExpectedExit"
            }
            "$($ProbeArguments[0]) exited $ExpectedExit"
        }
    } finally {
        $process.Dispose()
    }
}

try {
    foreach ($path in $paths) { [IO.File]::WriteAllText($path, 'WIN-S08 fixture') }
    # Pass a private class key directly to ShellExecuteEx. It is never associated with a file type.
    $command = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey("$keyName\shell\xxplorer-probe\command")
    try { $command.SetValue('', "`"$exe`" static-target `"%1`"") }
    finally { $command.Dispose() }
    $env:XXPLORER_VERB_PROBE_PATH = $paths[1]
    Invoke-Probe -ProbeArguments ('static', $keyName, $paths[1]) -ExpectedExit 0

    Invoke-Probe -ProbeArguments (@('report') + $paths) -ExpectedExit 0
    Invoke-Probe -ProbeArguments (@('abort') + $paths) -ExpectedExit 3
    Invoke-Probe -ProbeArguments (@('hang') + $paths) -Timeout
    Invoke-Probe -ProbeArguments (@('report') + $paths) -ExpectedExit 0
} finally {
    $env:XXPLORER_VERB_PROBE_PATH = $previousPath
    [Microsoft.Win32.Registry]::CurrentUser.DeleteSubKeyTree($keyName, $false)
    foreach ($path in $paths) {
        if ([IO.File]::Exists($path)) { Remove-Item -LiteralPath $path }
    }
    Remove-Item -LiteralPath $folder
}

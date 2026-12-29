# Run one step of a GitHub workflow with a time limit that also works when something in it hangs:
#   shell: pwsh -NoProfile -File xxplorer/scripts/windows-limit.ps1 -Minutes 20 -Script {0}
#
# GitHub's own limit waits until nothing holds the step's output any more. A program that the step
# started, or one that is stuck in a call to a network share, holds it for good. The job then ends
# at its own limit, without a log. Here the step writes to a file, and this script only shows it.
param([int] $Minutes, [string] $Script)

$folder = Join-Path $env:RUNNER_TEMP ([guid]::NewGuid())
New-Item -ItemType Directory $folder | Out-Null
$log = Join-Path $folder 'log.txt'
$inner = Join-Path $folder 'step.ps1'
# As GitHub does with `shell: pwsh`.
$start = "`$ErrorActionPreference = 'stop'`n"
$end = "`nif (Test-Path -LiteralPath variable:\LASTEXITCODE) { exit `$LASTEXITCODE }`n"
Set-Content -LiteralPath $inner ($start + (Get-Content -Raw -LiteralPath $Script) + $end)
New-Item $log | Out-Null

# Through the shell, so that it gets none of our handles.
$command = "/d /s /c `"pwsh -NoProfile -File `"$inner`" > `"$log`" 2>&1`""
$step = Start-Process cmd.exe -ArgumentList $command -WorkingDirectory $PWD -WindowStyle Hidden -PassThru
$null = $step.Handle

$sharing = [IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete
$reader = [IO.StreamReader]::new([IO.File]::Open($log, 'Open', 'Read', $sharing))
$limit = [DateTime]::UtcNow.AddMinutes($Minutes)
do {
  $ended = $step.WaitForExit(1000)
  $text = $reader.ReadToEnd()
  if ($text) { [Console]::Write($text) }
} until ($ended -or [DateTime]::UtcNow -gt $limit)
if ($ended) { exit $step.ExitCode }

Write-Host "`n::error::This step took more than $Minutes minutes. Processes still running:"
$all = Get-CimInstance Win32_Process -Property ProcessId, ParentProcessId, Name, CreationDate -OperationTimeoutSec 30
$ours = [Collections.Generic.List[int]]@($step.Id)
do {
  $before = $ours.Count
  foreach ($one in $all) {
    $id = [int] $one.ProcessId
    if ($ours.Contains([int] $one.ParentProcessId) -and -not $ours.Contains($id)) { $ours.Add($id) }
  }
} while ($ours.Count -gt $before)
foreach ($one in $all | Where-Object { $ours.Contains([int] $_.ProcessId) }) {
  Write-Host "$($one.ProcessId) since $($one.CreationDate.ToString('HH:mm:ss')): $($one.Name)"
}
# One that is stuck in a call may stay. Nobody waits for it.
foreach ($id in $ours) { Stop-Process -Id $id -Force -ErrorAction SilentlyContinue }
[Environment]::Exit(1)

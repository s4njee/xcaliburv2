# TEMPORARY, for a trial: tell GitHub where this machine is, as a commit status.
param($Copy)
$n = 0
while ($true) {
  $n++
  $file = Get-ChildItem "$env:RUNNER_TEMP\*\log.txt" -ErrorAction SilentlyContinue | Sort-Object CreationTime | Select-Object -Last 1
  $line = if ($file) { Get-Content $file -Tail 12 | Where-Object { $_.Trim() -and $_ -notmatch 'add-mask' } | Select-Object -Last 1 } else { 'before Share' }
  $os = Get-CimInstance Win32_OperatingSystem -OperationTimeoutSec 5
  $text = "$([DateTime]::UtcNow.ToString('HH:mm:ss')) free $([int]($os.FreePhysicalMemory/1024)) MB: $line" -replace "`e\[[0-9;]*m", ''
  $text = $text.Substring(0, [Math]::Min(139, $text.Length))
  $body = @{ state = 'pending'; context = "share-$Copy"; description = $text } | ConvertTo-Json
  try { Invoke-RestMethod -Method Post -TimeoutSec 10 -Uri "https://api.github.com/repos/$env:GITHUB_REPOSITORY/statuses/$env:GITHUB_SHA" -Headers @{ Authorization = "Bearer $env:BEACON" } -Body $body | Out-Null } catch {}
  Start-Sleep 15
}

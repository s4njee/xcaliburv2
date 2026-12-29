# TEMPORARY, for a trial: tell GitHub where this machine is, and after a crash what it was.
param($Copy, $Repo, $Sha, $Token, $Temp)
$ErrorActionPreference = 'Continue'
$home2 = 'C:\beacon'
function Say($context, $text) {
  $text = "$text" -replace "`e\[[0-9;]*m", '' -replace '\s+', ' '
  $body = @{ state = 'pending'; context = "$context-$Copy"; description = $text.Substring(0, [Math]::Min(139, $text.Length)) } | ConvertTo-Json
  try { Invoke-RestMethod -Method Post -TimeoutSec 10 -Uri "https://api.github.com/repos/$Repo/statuses/$Sha" -Headers @{ Authorization = "Bearer $Token" } -Body $body | Out-Null } catch {}
}
if (Test-Path "$home2\args.json") {
  # Started with Windows: it has crashed.
  $a = Get-Content "$home2\args.json" | ConvertFrom-Json
  $Copy = $a.Copy; $Repo = $a.Repo; $Sha = $a.Sha; $Token = $a.Token
  Start-Sleep 25
  Say 'crash-last' (Get-Content "$home2\local.txt" -Tail 1)
  Say 'crash-boot' "started again $((Get-CimInstance Win32_OperatingSystem).LastBootUpTime.ToUniversalTime().ToString('HH:mm:ss'))"
  foreach ($try in 1..8) {
    $e = Get-WinEvent -FilterHashtable @{ LogName = 'System'; Id = 1001; ProviderName = 'Microsoft-Windows-WER-SystemErrorReporting' } -MaxEvents 1 -ErrorAction SilentlyContinue
    if ($e) { Say 'crash-code' (($e.Message -replace '.*bugcheck was: ', '')); break }
    $e = Get-WinEvent -FilterHashtable @{ LogName = 'System'; Id = 41 } -MaxEvents 1 -ErrorAction SilentlyContinue
    if ($e) { Say 'crash-41' ("code " + ((0..4 | ForEach-Object { '{0:x}' -f $e.Properties[$_].Value }) -join ' ')) }
    Start-Sleep 15
  }
  Say 'crash-dump' ((Get-ChildItem C:\Windows\Minidump, C:\Windows\MEMORY.DMP -ErrorAction SilentlyContinue | ForEach-Object { "$($_.Name) $($_.Length)" }) -join ', ')
  exit
}
New-Item -ItemType Directory $home2 | Out-Null
Copy-Item $PSCommandPath "$home2\beacon.ps1"
@{ Copy = $Copy; Repo = $Repo; Sha = $Sha; Token = $Token } | ConvertTo-Json | Set-Content "$home2\args.json"
$do = New-ScheduledTaskAction -Execute "$PSHOME\pwsh.exe" -Argument "-NoProfile -File $home2\beacon.ps1"
Register-ScheduledTask -TaskName xxbeacon -Action $do -Trigger (New-ScheduledTaskTrigger -AtStartup) -User SYSTEM -RunLevel Highest | Out-Null
$n = 0
while ($true) {
  $file = Get-ChildItem "$Temp\*\log.txt" -ErrorAction SilentlyContinue | Sort-Object CreationTime | Select-Object -Last 1
  $line = if ($file) { Get-Content $file -Tail 12 | Where-Object { $_.Trim() -and $_ -notmatch 'add-mask' } | Select-Object -Last 1 } else { 'before Share' }
  $tests = (Get-Process | Where-Object { $_.ProcessName -match '^(windows_|xx_|wsl|rustc|link|net)' } | ForEach-Object ProcessName | Sort-Object -Unique) -join ','
  $text = "$([DateTime]::UtcNow.ToString('HH:mm:ss')) [$tests] $line"
  $stream = [IO.File]::Open("$home2\local.txt", 'Append', 'Write', 'ReadWrite')
  $bytes = [Text.Encoding]::UTF8.GetBytes("$text`n"); $stream.Write($bytes); $stream.Flush($true); $stream.Close()
  if ($n % 15 -eq 0) { Say 'share' $text }
  $n++
  Start-Sleep 2
}

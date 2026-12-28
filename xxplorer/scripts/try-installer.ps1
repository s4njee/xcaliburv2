# Install, upgrade and remove xxplorer as a person would, without an administrator (WIN-K01, K03).
# For a test machine: it stops if xxplorer is installed or has files here already.
#
#   scripts\try-installer.ps1 OLD.msi NEW.msi
#
# NEW has a higher version. Every window it opens is closed again.
param([Parameter(Mandatory)][string]$Old, [Parameter(Mandatory)][string]$New)
$ErrorActionPreference = 'Stop'
$Old, $New = (Resolve-Path $Old).Path, (Resolve-Path $New).Path
$folder = "$env:LOCALAPPDATA\Programs\xxplorer"
$link = "$([Environment]::GetFolderPath('Programs'))\xxplorer.lnk"
$usage = "$([Environment]::GetFolderPath('Programs'))\Disk Usage.lnk"
$state = "$env:LOCALAPPDATA\xxplorer"
# Windows lists what one person installed here too.
$uninstall = '\Software\Microsoft\Windows\CurrentVersion\Uninstall'
$log = Join-Path ([IO.Path]::GetTempPath()) 'xxplorer-installer.log'

function That($true_, $what) {
    if (-not $true_) { throw "Not so: $what" }
    Write-Output "ok: $what"
}
function Installer {
    $run = Start-Process msiexec -ArgumentList ($args + '/qn', '/norestart', '/l*v', "`"$log`"") -Wait -PassThru
    if ($run.ExitCode) { Get-Content $log -Tail 60 | Out-Host }
    $run.ExitCode
}
function Listed {
    "HKLM:$uninstall", "HKCU:$uninstall" | Where-Object { Test-Path $_ } | Get-ChildItem |
        Where-Object { $_.GetValue('DisplayName') -eq 'xxplorer' } |
        ForEach-Object { [pscustomobject]@{ Code = $_.PSChildName; Version = [version]$_.GetValue('DisplayVersion') } }
}
function ForOnePerson($code) {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    # 1 is an installation for everyone.
    $installer.GetType().InvokeMember('ProductInfo', 'GetProperty', $null, $installer, @($code, 'AssignmentType')) -eq '0'
}

# Its window, opened from the shortcut or on a folder.
function Opened($at) {
    if ($at) { Start-Process "$folder\xxplorer.exe" "`"$at`"" } else { Invoke-Item $link }
    $end = (Get-Date).AddSeconds(60)
    do {
        Start-Sleep -Milliseconds 500
        $app = Get-Process xxplorer -ErrorAction Ignore | Where-Object MainWindowHandle -ne 0
    } until ($app -or (Get-Date) -gt $end)
    if (-not $app) { throw 'Not so: its window opens' }
    $app
}
function Files($at) {
    @(Get-ChildItem $at -Recurse -Force -File | Sort-Object FullName |
        ForEach-Object { "$($_.FullName) $((Get-FileHash $_.FullName).Hash)" })
}
function Same($one, $other) { ($one -join "`n") -eq ($other -join "`n") }

That (-not (Test-Path $folder)) 'nothing is installed yet'
That (-not (Test-Path $state)) 'there are no files of xxplorer yet'

That ((Installer /i "`"$Old`"") -eq 0) 'the old version installs'
foreach ($file in 'xxplorer.exe', 'xxplorer-thumbnailer.exe', 'xxdu.exe', 'THIRD-PARTY-NOTICES.txt') {
    That (Test-Path "$folder\$file") "$file is there"
}
That (@(Listed).Count -eq 1) 'Settings lists it once'
$before = (Listed).Version
That (ForOnePerson (Listed).Code) 'it is installed for this person only'
That (-not (Test-Path "$env:ProgramFiles\xxplorer")) 'nothing is in Program Files'
$shell = New-Object -ComObject Shell.Application
foreach ($each in @($link, 'dev.xxplorer.Xxplorer', 'xxplorer.exe'), @($usage, 'dev.xxplorer.DiskUsage', 'xxdu.exe')) {
    $at, $identity, $program = $each
    $item = $shell.NameSpace((Split-Path $at)).ParseName((Split-Path $at -Leaf))
    That ($item.ExtendedProperty('System.AppUserModel.ID') -eq $identity) "the shortcut of $program has its identity"
    That ($item.GetLink.Path -eq "$folder\$program") "the shortcut leads to $program"
}

# It starts from the shortcut, and leaves its state.
$app = Opened
$app.CloseMainWindow() | Out-Null
That ($app.WaitForExit(20000)) 'its window closes'
That (Test-Path $state) 'it has files of its own'
Set-Content "$state\kept.txt" 'mine'

# Disk Usage, from its own shortcut: its window alone, without a console.
Invoke-Item $usage
$end = (Get-Date).AddSeconds(60)
do {
    Start-Sleep -Milliseconds 500
    $app = Get-Process xxdu -ErrorAction Ignore | Where-Object MainWindowHandle -ne 0
} until ($app -or (Get-Date) -gt $end)
That $app 'the window of Disk Usage opens'
Write-Output "its title: $($app.MainWindowTitle)"
$consoles = Get-CimInstance Win32_Process -Filter "Name = 'conhost.exe' AND ParentProcessId = $($app.Id)"
That (-not $consoles) 'and no console with it'
$app.CloseMainWindow() | Out-Null
That ($app.WaitForExit(20000)) 'it closes'
$report = Join-Path ([IO.Path]::GetTempPath()) 'xxdu-report.json'
$run = Start-Process "$folder\xxdu.exe" "--export `"$report`" `"$folder`"" -Wait -PassThru
That ($run.ExitCode -eq 0 -and (Get-Content $report -Raw).Contains('xxdu.exe')) 'it writes a report without a window'
Remove-Item $report

# A copy is cut off in the middle, as by a crash. Nobody finishes it before the upgrade.
$work = Join-Path ([IO.Path]::GetTempPath()) "xxplorer-copy-$PID"
New-Item -ItemType Directory "$work\from", "$work\to" | Out-Null
$block = [byte[]]::new(64MB)
[Random]::new(1).NextBytes($block)
$file = [IO.File]::Create("$work\from\big.bin")
foreach ($_ in 1..48) { $file.Write($block) }
$file.Dispose()
$source = (Get-FileHash "$work\from\big.bin").Hash
Add-Type -AssemblyName System.Windows.Forms
$names = [Collections.Specialized.StringCollection]::new()
$names.Add("$work\from\big.bin") | Out-Null
[Windows.Forms.Clipboard]::SetFileDropList($names)
$app = Opened "$work\to"
$keys = New-Object -ComObject WScript.Shell
That ($keys.AppActivate($app.Id)) 'its window comes to the front'
Start-Sleep 2
$keys.SendKeys('^v')
$end = (Get-Date).AddSeconds(60)
do {
    Start-Sleep -Milliseconds 20
    $part = Get-ChildItem "$work\to" -Recurse -Force -File | Where-Object Length -gt 0
} until ($part -or (Get-Date) -gt $end)
Stop-Process $app -Force
$app.WaitForExit()
That $part 'a pasted copy starts'
That (-not (Test-Path "$work\to\big.bin")) 'and is cut off before it is done'
$jobs = Files "$state\jobs"
$begun = Files "$work\to"
That ($jobs.Count -gt 0) 'its journal is there'

That ((Installer /i "`"$New`"") -eq 0) 'the new version installs over it'
That (@(Listed).Count -eq 1) 'Settings still lists it once'
That ((Listed).Version -gt $before) 'and it is the new one'
That (Test-Path "$folder\xxplorer.exe") 'the program is there'
That ((Test-Path $link) -and (Test-Path $usage)) 'the shortcuts are there'
That ((Get-Content "$state\kept.txt") -eq 'mine') 'the files of the person are untouched'
That (Same $jobs (Files "$state\jobs")) 'the unfinished job is untouched'
That (Same $begun (Files "$work\to")) 'and what it copied so far'
$app = Opened "$work\to"
Start-Sleep 5
$app.CloseMainWindow() | Out-Null
That ($app.WaitForExit(20000)) 'the new version opens and closes'
That (Same $jobs (Files "$state\jobs")) 'the job waits for somebody to resume it'
That (Same $begun (Files "$work\to")) 'and so does its copy'
That ((Get-FileHash "$work\from\big.bin").Hash -eq $source) 'the file it copies is whole'
Remove-Item $work -Recurse -Force
That ((Installer /i "`"$Old`"") -ne 0) 'an older version is refused'
That ((Listed).Version -gt $before) 'and the new one stays'

# As Settings does it: folders open in xxplorer, until it is removed.
$verb = 'HKCU:\Software\Classes\Directory\shell'
New-Item "$verb\xxplorer\command" -Force | Out-Null
Set-Item $verb 'xxplorer'
That ((Installer /x "`"$New`"") -eq 0) 'it is removed'
That (-not (Test-Path $folder)) 'its folder is gone'
That (-not (Test-Path $link) -and -not (Test-Path $usage)) 'its shortcuts are gone'
That (@(Listed).Count -eq 0) 'Settings no longer lists it'
That (-not (Test-Path "$verb\xxplorer") -and -not (Get-Item $verb -ErrorAction Ignore)) 'folders open as before'
That (-not (Test-Path 'HKCU:\Software\xxplorer')) 'nothing is left in the registry'
That ((Get-Content "$state\kept.txt") -eq 'mine') 'the files of the person stay'

# Again, with an upgrade in between that is asked for the same: only a removal does it.
$roaming = "$env:APPDATA\xxplorer"
New-Item -ItemType Directory $roaming -Force | Out-Null
Set-Content "$roaming\kept.txt" 'mine'
That ((Installer /i "`"$Old`"") -eq 0) 'the old version installs once more'
That ((Installer /i "`"$New`"" 'XXPLORER_REMOVE_FILES=1') -eq 0) 'and the new one over it'
That ((Get-Content "$state\kept.txt") -eq 'mine') 'an upgrade never removes the files of the person'
That ((Installer /x "`"$New`"" 'XXPLORER_REMOVE_FILES=1') -eq 0) 'it is removed with them'
That (-not (Test-Path $roaming)) 'the settings are gone'
That (Same @(Get-ChildItem $state -Force -Name) @('jobs')) 'of the rest only the unfinished job is left'
That (Same $jobs (Files "$state\jobs")) 'and it is untouched'

# Without one, nothing stays.
Remove-Item "$state\jobs" -Recurse -Force
That ((Installer /i "`"$New`"") -eq 0) 'it installs a last time'
$app = Opened
$app.CloseMainWindow() | Out-Null
That ($app.WaitForExit(20000)) 'it opens and closes'
That ((Installer /x "`"$New`"" 'XXPLORER_REMOVE_FILES=1') -eq 0) 'it is removed for good'
That (-not (Test-Path $state) -and -not (Test-Path $roaming)) 'nothing of it is left'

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

That (-not (Test-Path $folder)) 'nothing is installed yet'
That (-not (Test-Path $state)) 'there are no files of xxplorer yet'

That ((Installer /i "`"$Old`"") -eq 0) 'the old version installs'
foreach ($file in 'xxplorer.exe', 'xxplorer-thumbnailer.exe', 'THIRD-PARTY-NOTICES.txt') {
    That (Test-Path "$folder\$file") "$file is there"
}
That (@(Listed).Count -eq 1) 'Settings lists it once'
$before = (Listed).Version
That (ForOnePerson (Listed).Code) 'it is installed for this person only'
That (-not (Test-Path "$env:ProgramFiles\xxplorer")) 'nothing is in Program Files'
$shell = New-Object -ComObject Shell.Application
$item = $shell.NameSpace((Split-Path $link)).ParseName((Split-Path $link -Leaf))
That ($item.ExtendedProperty('System.AppUserModel.ID') -eq 'dev.xxplorer.Xxplorer') 'the shortcut has its identity'
That ($item.GetLink.Path -eq "$folder\xxplorer.exe") 'the shortcut leads to the program'

# It starts from the shortcut, and leaves its state.
Invoke-Item $link
$end = (Get-Date).AddSeconds(60)
do {
    Start-Sleep -Milliseconds 500
    $app = Get-Process xxplorer -ErrorAction Ignore | Where-Object MainWindowHandle -ne 0
} until ($app -or (Get-Date) -gt $end)
That $app 'its window opens'
$app.CloseMainWindow() | Out-Null
That ($app.WaitForExit(20000)) 'its window closes'
That (Test-Path $state) 'it has files of its own'
Set-Content "$state\kept.txt" 'mine'

That ((Installer /i "`"$New`"") -eq 0) 'the new version installs over it'
That (@(Listed).Count -eq 1) 'Settings still lists it once'
That ((Listed).Version -gt $before) 'and it is the new one'
That (Test-Path "$folder\xxplorer.exe") 'the program is there'
That (Test-Path $link) 'the shortcut is there'
That ((Get-Content "$state\kept.txt") -eq 'mine') 'the files of the person are untouched'
That ((Installer /i "`"$Old`"") -ne 0) 'an older version is refused'
That ((Listed).Version -gt $before) 'and the new one stays'

# As Settings does it: folders open in xxplorer, until it is removed.
$verb = 'HKCU:\Software\Classes\Directory\shell'
New-Item "$verb\xxplorer\command" -Force | Out-Null
Set-Item $verb 'xxplorer'
That ((Installer /x "`"$New`"") -eq 0) 'it is removed'
That (-not (Test-Path $folder)) 'its folder is gone'
That (-not (Test-Path $link)) 'its shortcut is gone'
That (@(Listed).Count -eq 0) 'Settings no longer lists it'
That (-not (Test-Path "$verb\xxplorer") -and -not (Get-Item $verb -ErrorAction Ignore)) 'folders open as before'
That (-not (Test-Path 'HKCU:\Software\xxplorer')) 'nothing is left in the registry'
That ((Get-Content "$state\kept.txt") -eq 'mine') 'the files of the person stay'

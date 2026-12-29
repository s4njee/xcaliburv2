# On the drive XXDRIVE, which a test keeps meanwhile (WIN-N06): another account may not open it, and
# the file operations' own tests pass there.
$failed = 0
$key = ConvertTo-SecureString ([guid]::NewGuid().ToString() + 'aA1!') -AsPlainText -Force
New-LocalUser xxother -Password $key | Out-Null
Add-LocalGroupMember Users xxother
$folder = 'C:\Users\Public\xxother'
New-Item -ItemType Directory $folder | Out-Null
icacls $folder /grant '*S-1-1-0:(OI)(CI)F' | Out-Null
$who = [pscredential]::new("$env:COMPUTERNAME\xxother", $key)
'mine' | Set-Content "${env:XXDRIVE}secret.txt"
$name = (Get-CimInstance Win32_LogicalDisk -Filter "DeviceID='$($env:XXDRIVE.Substring(0, 2))'").ProviderName
foreach ($at in @($name, "\\xxplorer\xxsftp@$env:XXHOST-2222", $env:XXDRIVE) | Where-Object { $_ }) {
  $file = $at.TrimEnd('\') + '\secret.txt'
  echo "--- $file"
  Get-Content $file | Out-Host
  Start-Process cmd.exe -ArgumentList '/c', "type `"$file`" >$folder\said.txt 2>&1" -Credential $who -WorkingDirectory C:\Windows -Wait
  $said = Get-Content -Raw "$folder\said.txt"
  echo "another account: $said"
  if ($said -match 'mine') { echo '::error::Another account can read the drive'; $failed += 1 }
}
Remove-LocalUser xxother

$env:XXPLORER_TEST_FAT = $env:XXDRIVE
$env:XXPLORER_TEST_SHARE = $env:XXDRIVE
foreach ($test in 'windows_transfer --skip nfs stick', 'windows_attributes stick', 'windows_edit stick', 'windows_long_paths share') {
  $target, $options = $test -split ' '
  cargo test --locked -p xx-ops --test $target -- --ignored --test-threads=1 @options
  $failed += $LASTEXITCODE
}
exit $failed

# Drives as other programs make them, such as rclone's (WIN-N07), with WinFsp's own sample, which
# keeps files in memory. After windows-sftp.ps1, which installs WinFsp. X: is shown as a disk and
# Y: as a network drive. Sets XXPLORER_TEST_DRIVES, and runs the file operations' own tests there.
if (-not $env:GITHUB_ACTIONS) { throw 'This makes drives, and is only for the test machines' }
$memfs = "${env:ProgramFiles(x86)}\WinFsp\bin\memfs-x64.exe"
Start-Process -NoNewWindow $memfs -ArgumentList '-i', '-F', 'MEMFS', '-m', 'X:'
Start-Process -NoNewWindow $memfs -ArgumentList '-i', '-F', 'MEMFS', '-u', '\memfs\remote', '-m', 'Y:'
foreach ($try in 1..50) {
  if ((Test-Path X:\) -and (Test-Path Y:\)) { break }
  Start-Sleep -Milliseconds 200
}
if (-not (Test-Path X:\) -or -not (Test-Path Y:\)) { throw 'The drives did not come' }
$env:XXPLORER_TEST_DRIVES = 'X:\;Y:\'
$drivesFailed = 0
cargo test --locked -p xx-sys --test windows_other_drives -- --ignored
$drivesFailed += $LASTEXITCODE
foreach ($drive in 'X:\', 'Y:\') {
  echo "--- $drive"
  $env:XXPLORER_TEST_FAT = $drive
  foreach ($test in 'windows_transfer --skip nfs stick', 'windows_edit stick', 'windows_attributes stick') {
    $target, $options = $test -split ' '
    cargo test --locked -p xx-ops --test $target -- --ignored --test-threads=1 @options
    $drivesFailed += $LASTEXITCODE
  }
}
$env:XXPLORER_TEST_FAT = $null

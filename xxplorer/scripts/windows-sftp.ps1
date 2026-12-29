# The SFTP tests' server and driver on one of GitHub's Windows machines (WIN-N06): WinFsp, and an
# SSH server on a Linux beside this one. Sets XXPLORER_TEST_SFTP. Not for anyone's own computer: it
# installs a driver.
param([string]$Distribution = 'Ubuntu-24.04')
if (-not $env:GITHUB_ACTIONS) { throw 'This installs a driver, and is only for the test machines' }

$msi = Join-Path $env:RUNNER_TEMP 'winfsp.msi'
Invoke-WebRequest 'https://github.com/winfsp/winfsp/releases/download/v2.2/winfsp-2.2.26323.msi' -OutFile $msi
$known = '36ce01f9eedbbe6842b7fb4bedc79d7d4f71983e8aceb6877b46a07b331c7e19'
if ((Get-FileHash $msi).Hash -ne $known) { throw 'This is not the WinFsp that was looked at' }
$setup = Start-Process msiexec -ArgumentList '/i', $msi, '/qn', '/norestart', 'ADDLOCAL=ALL' -Wait -PassThru
if ($setup.ExitCode) { throw "WinFsp's setup ended with $($setup.ExitCode)" }

$env:WSL_UTF8 = 1
foreach ($try in 1..5) {
  wsl -d $Distribution -u root -- true
  if ($LASTEXITCODE -eq 0) { break }
  wsl --install $Distribution --no-launch | Out-Host
  Start-Sleep 5
}
if ($LASTEXITCODE) { throw 'No Linux to be had' }

# The app looks nowhere else.
$there = $env:USERPROFILE
New-Item -ItemType Directory "$there\.ssh" -Force | Out-Null
ssh-keygen -q -t ed25519 -N '' -f "$there\.ssh\id_ed25519"
if ($LASTEXITCODE) { throw 'No key' }
$script = @'
set -e
export DEBIAN_FRONTEND=noninteractive
apt-get update -q >/dev/null
apt-get install -qy --no-install-recommends openssh-server >/dev/null
useradd -m -s /bin/bash xxsftp
install -d -m 700 -o xxsftp -g xxsftp /home/xxsftp/.ssh
install -d -o xxsftp -g xxsftp /srv/xxsftp
install -d -o xxsftp -g xxsftp /srv/xxsftp/window
echo "$*" > /home/xxsftp/.ssh/authorized_keys
printf 'Port 2222\nMaxStartups 100\nMaxSessions 100\nPasswordAuthentication no\n' > /etc/ssh/sshd_config.d/00-xx.conf
systemctl disable -q --now ssh.socket 2>/dev/null || true
systemctl enable -q ssh.service
systemctl restart ssh.service
'@
($script -replace "`r", '') | Set-Content -NoNewline setup.sh
wsl -d $Distribution -u root -- bash ./setup.sh (Get-Content "$there\.ssh\id_ed25519.pub") | Out-Host
$failed = $LASTEXITCODE
Remove-Item setup.sh
if ($failed) { throw 'The SSH server did not start' }
# Linux stops when nothing of it runs.
Start-Process -NoNewWindow wsl -ArgumentList '-d', $Distribution, '--', 'sleep', 'infinity'
$address = ((wsl -d $Distribution -- hostname -I) -split ' ')[0].Trim()
$env:XXHOST = $address
$env:XXPLORER_TEST_SFTP = "sftp://xxsftp@${address}:2222/srv/xxsftp;$there;wsl.exe -d $Distribution -u root -e bash -c"

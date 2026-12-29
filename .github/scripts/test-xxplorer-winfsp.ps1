# Run on the disposable Windows app runner. Own the mount processes and their data.
$ErrorActionPreference = 'Stop'
$scratch = Join-Path $env:RUNNER_TEMP ('xxplorer-winfsp-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $scratch | Out-Null

function Get-FixturePackage($uri, $sha256) {
    $destination = Join-Path $scratch ([IO.Path]::GetFileName($uri))
    Invoke-WebRequest -Uri $uri -OutFile $destination
    if ((Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash -ne $sha256) {
        throw "Unexpected hash for $uri"
    }
    return $destination
}

function Start-FixtureMount($executable, $arguments) {
    $start = [Diagnostics.ProcessStartInfo]::new($executable)
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    foreach ($argument in $arguments) { $start.ArgumentList.Add($argument) }
    return [Diagnostics.Process]::Start($start)
}

# WinFsp's release hashes and rclone's versioned SHA256SUMS.
$winfspUrl = 'https://github.com/winfsp/winfsp/releases/download/v2.1/winfsp-2.1.25156.msi'
$installer = Get-FixturePackage $winfspUrl '073A70E00F77423E34BED98B86E600DEF93393BA5822204FAC57A29324DB9F7A'
$installArgs = @('/i', ('"{0}"' -f $installer), '/qn', '/norestart', 'ADDLOCAL=F.Main,F.User,F.Developer')
$install = Start-Process -FilePath msiexec.exe -ArgumentList $installArgs -WindowStyle Hidden -PassThru -Wait
if ($install.ExitCode -ne 0) { throw "WinFsp installation exited with $($install.ExitCode)" }
$winfsp = Join-Path (Get-ItemPropertyValue 'HKLM:\SOFTWARE\WOW6432Node\WinFsp' -Name InstallDir) 'bin'
$rcloneUrl = 'https://downloads.rclone.org/v1.73.3/rclone-v1.73.3-windows-amd64.zip'
$archive = Get-FixturePackage $rcloneUrl '1c51142576194d124ffa9654f45bab972530da22a3a339509bf9bed399f9dea3'
Expand-Archive -LiteralPath $archive -DestinationPath $scratch
$rclone = Join-Path $scratch 'rclone-v1.73.3-windows-amd64\rclone.exe'

$roots = @('X:\', 'Y:\', 'Z:\')
$inUse = [IO.DriveInfo]::GetDrives().Name
foreach ($root in $roots) {
    if ($root -in $inUse) { throw "Fixture drive $root is already in use" }
}
$fixed = New-Item -ItemType Directory -Path (Join-Path $scratch 'rclone-fixed')
$network = New-Item -ItemType Directory -Path (Join-Path $scratch 'rclone-network')
[IO.File]::WriteAllText((Join-Path $fixed.FullName 'win-n07-rclone-fixed.txt'), 'Fixed rclone fixture')
[IO.File]::WriteAllText((Join-Path $network.FullName 'win-n07-rclone-network.txt'), 'Network rclone fixture')

$mounts = @()
try {
    $mounts += Start-FixtureMount (Join-Path $winfsp 'memfs-x64.exe') @('-i', '-F', 'NTFS', '-n', '64', '-s', '1048576', '-m', 'X:')
    $mounts += Start-FixtureMount $rclone @('--config', 'NUL', 'mount', ":local:$($fixed.FullName)", 'Y:', '--volname', 'XXplorer rclone fixed')
    $mounts += Start-FixtureMount $rclone @('--config', 'NUL', 'mount', ":local:$($network.FullName)", 'Z:', '--network-mode', '--volname', '\\xxplorer-fixture\rclone')
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while ($roots | Where-Object { ![IO.Directory]::Exists($_) }) {
        if ($mounts | Where-Object HasExited) { throw 'A fixture mount process stopped' }
        if ($timer.Elapsed.TotalSeconds -gt 30) { throw 'The fixture mounts did not appear' }
        Start-Sleep -Milliseconds 100
    }
    $listed = & (Join-Path $winfsp 'fsptool-x64.exe') lsvol
    if ($LASTEXITCODE) { throw 'WinFsp could not list the fixture mounts' }
    foreach ($root in $roots) {
        $letter = $root.Substring(0, 2)
        if (!($listed -match ('^' + $letter + '\s'))) { throw "WinFsp did not report $letter" }
    }
    $marker = [IO.File]::Open('X:\win-n07-memfs.txt', [IO.FileMode]::CreateNew)
    try {
        $bytes = [Text.Encoding]::UTF8.GetBytes('Native WinFsp fixture')
        $marker.Write($bytes, 0, $bytes.Length)
    } finally {
        $marker.Dispose()
    }
    $env:XXPLORER_TEST_WINFSP_MOUNTS = $roots -join ';'
    cargo test --locked -p xxplorer --test windows_start winfsp_drives_open_from_network_places -- --ignored --nocapture --test-threads=1
    if ($LASTEXITCODE) { throw "WinFsp desktop test exited with $LASTEXITCODE" }
} finally {
    foreach ($mount in $mounts) {
        if (!$mount.HasExited) { $mount.Kill(); $mount.WaitForExit(5000) | Out-Null }
        $mount.Dispose()
    }
}

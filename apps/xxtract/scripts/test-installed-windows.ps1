# Verify two release packages and, on a clean VM, exercise the current user's MSIX lifecycle.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Previous,
    [Parameter(Mandatory)][string]$Candidate,
    [switch]$RunOnCleanVm,
    [switch]$CheckExplorerSetup,
    [string]$Evidence
)

$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') { throw 'Run this check on Windows 11 x64.' }
if ($RunOnCleanVm -and !$Evidence) { throw 'Supply a new evidence file for the install test.' }
if ($Evidence -and !$RunOnCleanVm) { throw 'An install evidence file requires -RunOnCleanVm.' }
if ($CheckExplorerSetup -and !$RunOnCleanVm) { throw 'The Explorer setup check requires -RunOnCleanVm.' }
if ($Evidence) {
    $Evidence = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Evidence)
    if ((Test-Path -LiteralPath $Evidence) -or !(Test-Path -LiteralPath (Split-Path $Evidence) -PathType Container)) {
        throw 'Use a new evidence file in an existing directory.'
    }
}
Add-Type -AssemblyName System.IO.Compression.FileSystem

function Read-Release([string]$Path) {
    $file = Get-Item -LiteralPath $Path
    if ($file -isnot [IO.FileInfo] -or $file.Extension -ine '.msix') { throw 'Supply an xxtract MSIX.' }
    $hash = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    $expected = (Get-Content -LiteralPath "$($file.FullName).sha256" -Raw).Trim()
    if ($expected -cne "$hash  $($file.Name)") { throw "The checksum for $($file.Name) did not match." }

    $archive = [IO.Compression.ZipFile]::OpenRead($file.FullName)
    try {
        $entry = $archive.GetEntry('AppxManifest.xml')
        if (!$entry) { throw "The manifest is missing from $($file.Name)." }
        $reader = [IO.StreamReader]::new($entry.Open())
        try { [xml]$manifest = $reader.ReadToEnd() }
        finally { $reader.Dispose() }
        $identity = $manifest.Package.Identity
        $app = $manifest.Package.Applications.Application
        if ($identity.Name -cne 'dev.xxtract.Xxtract' -or $identity.ProcessorArchitecture -cne 'x64' -or
            !$identity.Publisher -or $app.Id -cne 'xxtract' -or $app.Executable -cne 'xxtract.exe') {
            throw "Unexpected xxtract identity in $($file.Name)."
        }
        foreach ($asset in 'xxtract.exe', 'xxtract-explorer.dll', 'StoreLogo.png',
            'Square44x44Logo.png', 'THIRD-PARTY-NOTICES.txt') {
            if (!$archive.GetEntry($asset)) { throw "$asset is missing from $($file.Name)." }
        }
        [pscustomobject]@{
            path = $file.FullName
            sha256 = $hash
            name = $identity.Name
            publisher = $identity.Publisher
            version = [version]$identity.Version
            hasSignature = $null -ne $archive.GetEntry('AppxSignature.p7x')
        }
    } finally { $archive.Dispose() }
}

$old = Read-Release $Previous
$new = Read-Release $Candidate
if ($old.publisher -cne $new.publisher) { throw 'The MSIX packages must have the same publisher to upgrade.' }
if ($new.version -le $old.version) { throw 'The candidate must have a higher version than the previous MSIX.' }
if (!$old.hasSignature -or !$new.hasSignature) { throw 'Both MSIX packages must contain a signature.' }
Write-Host "The package identities, upgrade order and checksums passed preflight ($($old.version) to $($new.version))."
if (!$RunOnCleanVm) { return }

# Windows deployment validates trust when it installs each package.
$principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run the install test as a standard user.'
}
if ($PSVersionTable.PSEdition -ne 'Desktop' -or
    [Threading.Thread]::CurrentThread.GetApartmentState() -ne 'MTA') {
    throw 'Use Windows PowerShell in MTA mode for Appx and UI Automation on the clean VM.'
}
$session = (Get-Process -Id $PID).SessionId
$running = Get-Process xxtract -ErrorAction SilentlyContinue | Where-Object SessionId -eq $session
if ((Get-AppxPackage -Name $old.name) -or $running -or
    (Test-Path -LiteralPath "$env:APPDATA/xxtract") -or (Test-Path -LiteralPath "$env:LOCALAPPDATA/xxtract") -or
    (Test-Path -LiteralPath 'HKCU:\Software\dev.xxtract.Xxtract')) {
    throw 'Run the install test from a fresh Windows user account without an existing xxtract installation or settings.'
}

Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;

public static class XxtractReleaseActivation {
    [StructLayout(LayoutKind.Sequential)]
    private struct Point { public int X, Y; }
    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool ScreenToClient(IntPtr window, ref Point point);
    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool PostMessageW(IntPtr window, uint message, UIntPtr parameter, IntPtr position);

    [ComImport, Guid("2E941141-7F97-4756-BA1D-9DECDE894A3D"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface IApplicationActivationManager {
        [PreserveSig]
        int ActivateApplication([MarshalAs(UnmanagedType.LPWStr)] string appId,
            [MarshalAs(UnmanagedType.LPWStr)] string arguments, int options, out int processId);
    }
    [DllImport("ole32.dll")]
    private static extern int CoCreateInstance(ref Guid clsid, IntPtr outer, int context,
        ref Guid iid, [MarshalAs(UnmanagedType.Interface)] out IApplicationActivationManager manager);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern int GetPackageFullName(IntPtr process, ref uint length, StringBuilder name);

    public static Process Start(string appId, string arguments) {
        var clsid = new Guid("45BA127D-8027-41EA-8000-E74A227144BE");
        var iid = typeof(IApplicationActivationManager).GUID;
        IApplicationActivationManager manager;
        Marshal.ThrowExceptionForHR(CoCreateInstance(ref clsid, IntPtr.Zero, 4, ref iid, out manager));
        try {
            int processId;
            Marshal.ThrowExceptionForHR(manager.ActivateApplication(appId, arguments, 0, out processId));
            return Process.GetProcessById(processId);
        } finally {
            Marshal.ReleaseComObject(manager);
        }
    }

    public static string InstalledIdentity(Process process) {
        uint length = 0;
        int result = GetPackageFullName(process.Handle, ref length, null);
        if (result != 122) throw new Win32Exception(result);
        var name = new StringBuilder((int)length);
        result = GetPackageFullName(process.Handle, ref length, name);
        if (result != 0) throw new Win32Exception(result);
        return name.ToString();
    }

    public static void ClickControl(IntPtr window, int screenX, int screenY) {
        var point = new Point { X = screenX, Y = screenY };
        if (!ScreenToClient(window, ref point)) throw new InvalidOperationException("Could not locate the test control.");
        var position = new IntPtr((point.X & 0xffff) | ((point.Y & 0xffff) << 16));
        if (!PostMessageW(window, 0x0200, UIntPtr.Zero, position) ||
            !PostMessageW(window, 0x0201, new UIntPtr(1), position) ||
            !PostMessageW(window, 0x0202, UIntPtr.Zero, position))
            throw new InvalidOperationException("Could not click the test control.");
    }

    public static void ScrollSettings(IntPtr window, int screenX, int screenY) {
        var position = new IntPtr((screenX & 0xffff) | ((screenY & 0xffff) << 16));
        var down = new UIntPtr(unchecked((uint)(-120 << 16)));
        for (int step = 0; step < 24; step++) {
            if (!PostMessageW(window, 0x020a, down, position))
                throw new InvalidOperationException("Could not scroll to the Explorer menu settings.");
        }
    }
}
'@

function Wait-ForValue([string]$Description, [scriptblock]$Read) {
    $deadline = [Diagnostics.Stopwatch]::StartNew()
    do {
        $value = & $Read
        if ($value) { return $value }
        Start-Sleep -Milliseconds 125
    } while ($deadline.Elapsed.TotalSeconds -lt 30)
    throw "Timed out waiting for $Description."
}

function Find-Control([Diagnostics.Process]$Process, [string]$Name, $ControlType) {
    $pattern = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::NameProperty, $Name)
    if ($ControlType) {
        $typePattern = [Windows.Automation.PropertyCondition]::new(
            [Windows.Automation.AutomationElement]::ControlTypeProperty, $ControlType)
        $pattern = [Windows.Automation.AndCondition]::new($pattern, $typePattern)
    }
    Wait-ForValue "the $Name control" {
        $Process.Refresh()
        if ($Process.HasExited) { throw "xxtract exited while waiting for $Name." }
        $window = $Process.MainWindowHandle
        if ($window -ne [IntPtr]::Zero) {
            try {
                [Windows.Automation.AutomationElement]::FromHandle($window).FindFirst(
                    [Windows.Automation.TreeScope]::Descendants, $pattern)
            } catch [Windows.Automation.ElementNotAvailableException] {
                # The app can replace the tree while opening a view.
            }
        }
    }
}

function Invoke-Control([Diagnostics.Process]$Process, [string]$Name) {
    (Find-Control $Process $Name).GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
}

function Get-ExplorerPreference([Diagnostics.Process]$Process, [string]$Name) {
    $checkbox = Find-Control $Process $Name ([Windows.Automation.ControlType]::CheckBox)
    $checkbox.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern)
}

function Open-ExplorerPreference([Diagnostics.Process]$Process) {
    $menu = Find-Control $Process 'Tools'
    # Click the header for compatibility with builds that predate accessible menu expansion.
    $bounds = $menu.Current.BoundingRectangle
    [XxtractReleaseActivation]::ClickControl(
        $Process.MainWindowHandle, [int]($bounds.Left + $bounds.Width / 2),
        [int]($bounds.Top + $bounds.Height / 2))
    Invoke-Control $Process ("Settings$([char]0x2026)")
    $settings = (Find-Control $Process 'Settings' ([Windows.Automation.ControlType]::Window)).Current.BoundingRectangle
    [XxtractReleaseActivation]::ScrollSettings(
        $Process.MainWindowHandle, [int]($settings.Left + $settings.Width / 2),
        [int]($settings.Top + $settings.Height / 2))
    Get-ExplorerPreference $Process 'Open archive'
}

function Save-ExplorerPreference([Diagnostics.Process]$Process) {
    Invoke-Control $Process 'Apply'
    $apply = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::NameProperty, 'Apply')
    Wait-ForValue 'the saved Settings dialog to close' {
        $Process.Refresh()
        if ($Process.HasExited) { throw 'xxtract exited while applying Settings.' }
        try {
            $window = [Windows.Automation.AutomationElement]::FromHandle($Process.MainWindowHandle)
            $window -and !$window.FindFirst([Windows.Automation.TreeScope]::Descendants, $apply)
        } catch [Windows.Automation.ElementNotAvailableException] {
            # The Settings tree may be removed during this read.
        }
    } | Out-Null
}

function Stop-Window([Diagnostics.Process]$Process) {
    $Process.Refresh()
    if (!$Process.HasExited) {
        if (!$Process.CloseMainWindow() -or !$Process.WaitForExit(15000)) {
            throw 'The test app must close before deployment can continue.'
        }
    }
}

function Read-DefaultZipApp {
    $choice = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.zip\UserChoice'
    (Get-ItemProperty -LiteralPath $choice -Name 'ProgId' -ErrorAction SilentlyContinue).ProgId
}

function Test-ExtractedCopies([string]$Folder) {
    $paths = @(Get-ChildItem -LiteralPath $Folder -File -Filter '*.txt')
    if ($paths.Count -ne 2) { return $false }
    $text = @($paths | ForEach-Object { [IO.File]::ReadAllText($_.FullName) })
    ($text -contains 'incoming fixture') -and ($text -contains 'existing fixture')
}

$beforeZip = Read-DefaultZipApp
$root = New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) "xxtract-install-$([guid]::NewGuid().ToString('N'))")
$source = Join-Path $root.FullName 'source'
$destination = Join-Path $root.FullName 'destination'
New-Item -ItemType Directory -Path "$source/tree", "$destination/tree" -Force | Out-Null
[IO.File]::WriteAllText("$source/tree/member.txt", 'incoming fixture')
[IO.File]::WriteAllText("$destination/tree/member.txt", 'existing fixture')
$zip = Join-Path $destination 'waiting.zip'
Compress-Archive -LiteralPath "$source/tree" -DestinationPath $zip
$archiveHash = (Get-FileHash -LiteralPath $zip).Hash
$processes = [Collections.Generic.List[Diagnostics.Process]]::new()

try {
    Add-AppxPackage -Path $old.path
    $installed = Get-AppxPackage -Name $old.name
    if ($installed.Publisher -cne $old.publisher -or [version]$installed.Version -ne $old.version) {
        throw 'Windows did not register the previous package.'
    }
    if ((Read-DefaultZipApp) -cne $beforeZip) { throw 'Installing xxtract changed the ZIP default application.' }
    $aumid = "$($installed.PackageFamilyName)!xxtract"
    Wait-ForValue 'the Start menu entry' { Get-StartApps | Where-Object AppID -eq $aumid } | Out-Null
    $browser = [XxtractReleaseActivation]::Start($aumid, '')
    $processes.Add($browser)
    if ($CheckExplorerSetup) {
        Invoke-Control $browser 'Hide Explorer commands'
    }
    $preference = Open-ExplorerPreference $browser
    if ($CheckExplorerSetup) {
        $extractHere = Get-ExplorerPreference $browser 'Extract here'
        if ($preference.Current.ToggleState -ne 'Off' -or $extractHere.Current.ToggleState -ne 'Off') {
            throw 'Hiding Explorer commands during setup did not turn them off in Settings.'
        }
        $extractHere.Toggle()
    } else {
        if ($preference.Current.ToggleState -ne 'On') { throw 'The clean account did not start with the Explorer command enabled.' }
        $preference.Toggle()
    }
    Save-ExplorerPreference $browser
    if ((Open-ExplorerPreference $browser).Current.ToggleState -ne 'Off') { throw 'The Explorer command change was not saved.' }
    Invoke-Control $browser 'Cancel'
    Stop-Window $browser

    $extraction = [XxtractReleaseActivation]::Start($aumid, ('--extract-here -- "{0}"' -f $zip))
    $processes.Add($extraction)
    Find-Control $extraction 'Replace file?' | Out-Null
    Add-AppxPackage -Path $new.path -DeferRegistrationWhenPackagesAreInUse
    if ($extraction.HasExited -or
        [XxtractReleaseActivation]::InstalledIdentity($extraction) -cne $installed.PackageFullName) {
        throw 'The upgrade interrupted or replaced the process holding the extraction question.'
    }
    Invoke-Control $extraction 'Keep both'
    if (!$extraction.WaitForExit(15000) -or $extraction.ExitCode -ne 0) {
        throw 'The standalone extraction did not finish normally.'
    }
    if (!(Test-ExtractedCopies "$destination/tree")) {
        throw 'The extraction did not keep the original and incoming bytes.'
    }

    $upgraded = [XxtractReleaseActivation]::Start($aumid, '')
    $processes.Add($upgraded)
    $installed = Wait-ForValue 'the candidate registration' {
        Get-AppxPackage -Name $new.name | Where-Object {
            $_.Publisher -ceq $new.publisher -and [version]$_.Version -eq $new.version
        }
    }
    if ([XxtractReleaseActivation]::InstalledIdentity($upgraded) -cne $installed.PackageFullName) {
        throw 'Windows activated the previous executable after the upgrade.'
    }
    if ((Read-DefaultZipApp) -cne $beforeZip) { throw 'Upgrading xxtract changed the ZIP default application.' }
    if ((Open-ExplorerPreference $upgraded).Current.ToggleState -ne 'Off') {
        throw 'The Explorer command preference changed during the upgrade.'
    }
    if ($CheckExplorerSetup -and (Get-ExplorerPreference $upgraded 'Extract here').Current.ToggleState -ne 'On') {
        throw 'The upgrade lost the Explorer command enabled after setup.'
    }
    Invoke-Control $upgraded 'Cancel'
    Stop-Window $upgraded
    Remove-AppxPackage -Package $installed.PackageFullName
    Wait-ForValue 'release removal' {
        !(Get-AppxPackage -Name $new.name) -and !(Get-StartApps | Where-Object AppID -eq $aumid)
    } | Out-Null
    if ((Read-DefaultZipApp) -cne $beforeZip) { throw 'The ZIP default application changed.' }
    if ((Get-FileHash -LiteralPath $zip).Hash -cne $archiveHash -or
        !(Test-ExtractedCopies "$destination/tree")) {
        throw 'Removing the app changed the extraction fixture.'
    }

    [ordered]@{
        testedAt = [DateTimeOffset]::UtcNow.ToString('O')
        windowsBuild = (Get-CimInstance Win32_OperatingSystem).BuildNumber
        previous = @{ version = $old.version.ToString(); sha256 = $old.sha256 }
        candidate = @{ version = $new.version.ToString(); sha256 = $new.sha256 }
        checks = @('per-user signed deployment', 'Start menu activation', 'active extraction during upgrade',
            'original and extracted copies', 'Explorer preference after upgrade', 'removal',
            'retained ZIP default and extracted files') + @(if ($CheckExplorerSetup) { 'first-launch Explorer choice' })
    } | ConvertTo-Json -Depth 4 | Out-File -LiteralPath $Evidence -Encoding utf8 -NoClobber
    Write-Host "MSIX lifecycle evidence written to $Evidence."
} finally {
    foreach ($process in $processes) {
        if (!$process.HasExited) { $null = $process.CloseMainWindow(); $null = $process.WaitForExit(5000) }
    }
    if ($processes | Where-Object { !$_.HasExited }) {
        Write-Warning "A test process is still running. The fixture remains at $($root.FullName) for inspection."
    } else {
        Get-AppxPackage -Name $old.name | Where-Object {
            $_.Publisher -ceq $old.publisher -and [version]$_.Version -in $old.version, $new.version
        } | ForEach-Object { Remove-AppxPackage -Package $_.PackageFullName -ErrorAction Continue }
    }
    foreach ($process in $processes) { $process.Dispose() }
}

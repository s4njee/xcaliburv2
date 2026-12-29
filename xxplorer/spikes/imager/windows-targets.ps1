# WIN-I00. Inspect a Windows Storage snapshot and test target selection without opening a raw disk.
param([switch] $CheckRules)

$ErrorActionPreference = 'Stop'

function Get-Refusal($Disk, [object[]] $Snapshot, [uint32[]] $SystemDisks) {
    if ($Disk.Number -in $SystemDisks -or $Disk.IsBoot -ne $false -or $Disk.IsSystem -ne $false) {
        return 'Windows or its boot files are on this disk, or Windows did not report its role'
    }
    if ($Disk.BusType -notin 'USB', 'SD', 'MMC') { return 'The disk is not attached by USB or a card reader' }
    if ($Disk.IsOffline -ne $false -or $Disk.IsReadOnly -ne $false -or $Disk.IsClustered -ne $false) {
        return 'Windows reports the disk as offline, read-only, clustered, or unknown'
    }
    if ([string]::IsNullOrWhiteSpace($Disk.UniqueId) -or !$Disk.Size -or
        @($Snapshot | Where-Object UniqueId -eq $Disk.UniqueId).Count -ne 1) {
        return 'Windows did not report a unique disk identity and size'
    }
    return $null
}

function Test-SameDisk($Selected, $Current) {
    # The disk number is just the route to the device in this snapshot.
    $Selected.Number -eq $Current.Number -and $Selected.UniqueId -eq $Current.UniqueId -and
        $Selected.Size -eq $Current.Size -and $Selected.BusType -eq $Current.BusType
}

function Assert-Rule($actual, $expected, [string] $description) {
    if ($actual -ne $expected) { throw "$description (expected '$expected', got '$actual')" }
}

if ($CheckRules) {
    $usb = [pscustomobject]@{
        Number = 12; BusType = 'USB'; UniqueId = 'fixture-one'; Size = 1GB
        IsBoot = $false; IsSystem = $false; IsOffline = $false; IsReadOnly = $false; IsClustered = $false
    }
    Assert-Rule (Get-Refusal $usb @($usb) @(0)) $null 'An identifiable external disk passes the read-only checks'
    Assert-Rule ([bool](Get-Refusal $usb @($usb) @(12))) $true 'The running Windows disk is refused even on USB'
    $efi = $usb.PSObject.Copy()
    $efi.IsSystem = $true
    Assert-Rule ([bool](Get-Refusal $efi @($efi) @(0))) $true 'The disk with boot files is refused separately'
    $internal = $usb.PSObject.Copy()
    $internal.BusType = 'NVMe'
    Assert-Rule ([bool](Get-Refusal $internal @($internal) @(0))) $true 'An internal disk is refused'
    $unknown = $usb.PSObject.Copy()
    $unknown.IsBoot = $null
    Assert-Rule ([bool](Get-Refusal $unknown @($unknown) @(0))) $true 'An unknown boot role is refused'
    $duplicate = $usb.PSObject.Copy()
    $duplicate.Number = 13
    Assert-Rule ([bool](Get-Refusal $usb @($usb, $duplicate) @(0))) $true 'A duplicated hardware ID is refused'
    $replaced = $usb.PSObject.Copy()
    $replaced.UniqueId = 'fixture-two'
    Assert-Rule (Test-SameDisk $usb $replaced) $false 'A different disk at the same number is refused'
    Assert-Rule (Test-SameDisk $usb ($usb.PSObject.Copy())) $true 'An identical disk record matches'
    Write-Host 'Read-only target selection checks passed'
}

$windows = [Environment]::GetFolderPath([Environment+SpecialFolder]::Windows)
$root = [IO.Path]::GetPathRoot($windows)
if ($root -notmatch '^[A-Za-z]:\\$') { throw 'Could not identify the volume holding the running Windows installation' }
$osPartitions = @(Get-Partition -DriveLetter $root[0] -ErrorAction Stop)
if ($osPartitions.Count -ne 1 -or $null -eq $osPartitions[0].DiskNumber) {
    throw 'Windows did not associate its installation volume with exactly one disk'
}
$systemDisks = @([uint32]$osPartitions[0].DiskNumber)
$disks = @(Get-Disk -ErrorAction Stop)
if (@($disks | Where-Object Number -eq $systemDisks[0]).Count -ne 1) {
    throw 'The disk holding the Windows installation is missing or ambiguous in the storage snapshot'
}
foreach ($disk in $disks) {
    $refusal = Get-Refusal $disk $disks $systemDisks
    $result = if ($refusal) { $refusal } else { 'External candidate for an elevated disposable-drive trial' }
    [pscustomobject]@{ Number = $disk.Number; Bus = $disk.BusType; Result = $result }
}

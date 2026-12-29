# Read the x64 per-user package identity without installing it.
function Read-XxplorerMsi([string] $Path) {
    $msiApi = $db = $summary = $view = $null
    try {
        $msiApi = New-Object -ComObject WindowsInstaller.Installer
        $db = $msiApi.GetType().InvokeMember('OpenDatabase', 'InvokeMethod', $null, $msiApi, @($Path, 0))
        $summary = $db.GetType().InvokeMember('SummaryInformation', 'GetProperty', $null, $db, @(0))
        $platform = $summary.GetType().InvokeMember('Property', 'GetProperty', $null, $summary, @(7))
        $sql = 'SELECT `Property`, `Value` FROM `Property`'
        $view = $db.GetType().InvokeMember('OpenView', 'InvokeMethod', $null, $db, @($sql))
        $properties = @{}
        try {
            [void]$view.GetType().InvokeMember('Execute', 'InvokeMethod', $null, $view, $null)
            while ($row = $view.GetType().InvokeMember('Fetch', 'InvokeMethod', $null, $view, $null)) {
                try {
                    $key = $row.GetType().InvokeMember('StringData', 'GetProperty', $null, $row, @(1))
                    $properties[$key] = $row.GetType().InvokeMember('StringData', 'GetProperty', $null, $row, @(2))
                } finally {
                    [void][Runtime.InteropServices.Marshal]::ReleaseComObject($row)
                }
            }
        } finally {
            [void]$view.GetType().InvokeMember('Close', 'InvokeMethod', $null, $view, $null)
        }
        if ($platform -ne 'x64;1033' -or $properties.ProductName -cne 'xxplorer' -or
            $properties.Manufacturer -cne 'xxplorer' -or $properties.ALLUSERS -or
            $properties.ProductVersion -notmatch '^\d+\.\d+\.\d+$' -or
            $properties.UpgradeCode -ine '{6B2C0F4E-0D0B-4E0C-9C55-0C6B0E2B7A11}') {
            throw 'Expected the English x64 per-user xxplorer release MSI'
        }
        [pscustomobject]@{
            Version = $properties.ProductVersion
            ProductCode = ([guid]$properties.ProductCode).ToString('B').ToUpperInvariant()
            UpgradeCode = $properties.UpgradeCode.ToUpperInvariant()
        }
    } finally {
        foreach ($object in $view, $summary, $db, $msiApi) {
            if ($null -ne $object) { [void][Runtime.InteropServices.Marshal]::ReleaseComObject($object) }
        }
    }
}

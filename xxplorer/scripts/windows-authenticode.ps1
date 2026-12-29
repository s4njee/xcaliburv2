# Authenticode checks shared by packaging and the clean-VM smoke.
function Assert-WindowsSignature([string] $Path, [string] $SignTool) {
    & $SignTool verify /pa /all /tw $Path | Out-Host
    # SignTool reports a missing timestamp as a warning. That fails the release gate.
    if ($LASTEXITCODE -ne 0) {
        throw "Authenticode verification failed for $Path (SignTool exit $LASTEXITCODE)"
    }
}

function Sign-WindowsReleaseFile([string] $Path, [string] $Thumbprint, [uri] $TimestampServer, [string] $SignTool) {
    & $SignTool sign /s My /sha1 $Thumbprint /fd SHA256 /tr $TimestampServer.AbsoluteUri /td SHA256 $Path | Out-Host
    if ($LASTEXITCODE -ne 0) {
        throw "Authenticode signing failed for $Path (SignTool exit $LASTEXITCODE)"
    }
    Assert-WindowsSignature $Path $SignTool
}

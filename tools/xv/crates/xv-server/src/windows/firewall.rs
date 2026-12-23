use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};

use super::privilege::{run_as_admin, system_powershell};

/// Adds or updates the inbound rule for this executable and port pair. Windows
/// shows its own UAC prompt when the caller has not already elevated.
pub fn allow_private_networks(control: u16, media: u16) -> Result<()> {
    let executable = std::env::current_exe().context("locating the xv executable")?;
    let program = executable
        .to_str()
        .context("xv is installed at a non-Unicode path")?;
    let key = format!("{}:{control}:{media}", program.to_lowercase());
    let digest = streetlight_proto::pair::fingerprint(key.as_bytes());
    let digest = streetlight_proto::pair::fingerprint_hex(&digest);
    let rule = format!("xv-{}", &digest[..24]);
    // The only path substitution is a PowerShell single-quoted string. The
    // complete script is then passed as a single encoded argument to runas.
    let program = program.replace('\'', "''");
    let script = format!(
        r#"$ErrorActionPreference = 'Stop'
try {{
    $rule = @{{
        Name = '{rule}'
        Profile = 'Private'
        Direction = 'Inbound'
        Action = 'Allow'
        Protocol = 'UDP'
        LocalPort = @('{control}', '{media}')
        Program = '{program}'
        Enabled = 'True'
        EdgeTraversalPolicy = 'Block'
    }}
    if (Get-NetFirewallRule -Name '{rule}' -ErrorAction SilentlyContinue) {{
        Set-NetFirewallRule @rule | Out-Null
    }} else {{
        New-NetFirewallRule @rule -DisplayName 'xv server UDP ({control}, {media})' | Out-Null
    }}
    exit 0
}} catch {{
    Write-Error -ErrorAction Continue $_
    exit 1
}}"#
    );
    let encoded = STANDARD.encode(
        script
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    let status = run_as_admin(
        &system_powershell()?,
        ["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded],
        false,
    )
    .context("Windows could not run the firewall configuration")?;
    ensure!(
        status == 0,
        "Windows Firewall rejected the rule (PowerShell exited {status})"
    );
    Ok(())
}

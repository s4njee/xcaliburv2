//! Which local network interface reaches an address, and what kind of link it is (BL-103).

use std::net::{IpAddr, SocketAddr, UdpSocket};

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// This machine.
    Loopback,
    /// Ethernet, Thunderbolt or USB networking.
    Wired,
    Wifi,
    /// A VPN or tunnel.
    Tunnel,
    Unknown,
    /// A container or VM bridge: handshakes may pass while media is firewalled.
    Virtual,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Loopback => "loopback",
            Kind::Wired => "wired",
            Kind::Wifi => "Wi-Fi",
            Kind::Tunnel => "tunnel",
            Kind::Unknown => "unknown link",
            Kind::Virtual => "virtual bridge",
        }
    }

    /// Lower is preferred when two routes are about as fast.
    pub fn rank(self) -> u8 {
        match self {
            Kind::Loopback => 0,
            Kind::Wired => 1,
            Kind::Unknown => 2,
            Kind::Tunnel => 3,
            Kind::Wifi => 4,
            Kind::Virtual => 5,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interface {
    pub name: String,
    pub kind: Kind,
}

/// The interface the OS would send to `dest` from, by asking it to route a UDP socket there.
/// Sends nothing.
pub fn towards(dest: SocketAddr) -> Option<Interface> {
    let local = local_ip_towards(dest)?;
    let mut found = named(local)?;
    // One of this machine's own addresses: the packets never leave it.
    if local == dest.ip() && found.kind != Kind::Virtual {
        found.kind = Kind::Loopback;
    }
    Some(found)
}

/// The local address the OS would send to `dest` from. Sends nothing.
pub fn local_ip_towards(dest: SocketAddr) -> Option<IpAddr> {
    let bind: SocketAddr = if dest.is_ipv6() {
        "[::]:0".parse().ok()?
    } else {
        "0.0.0.0:0".parse().ok()?
    };
    let socket = UdpSocket::bind(bind).ok()?;
    socket.connect(dest).ok()?;
    Some(socket.local_addr().ok()?.ip())
}

/// A physical subnet can be reached without going through a router or VPN.
pub(crate) fn on_lan(dest: SocketAddr) -> bool {
    if dest.ip().is_loopback() {
        return true;
    }
    let Some(local) = local_ip_towards(dest) else {
        return false;
    };
    let Ok(interfaces) = if_addrs::get_if_addrs() else {
        return false;
    };
    interfaces
        .iter()
        .filter(|iface| iface.ip() == local)
        .any(|iface| {
            if iface.is_p2p() || matches!(kind_of(&iface.name), Kind::Tunnel | Kind::Virtual) {
                return false;
            }
            match (&iface.addr, dest.ip()) {
                (if_addrs::IfAddr::V4(net), IpAddr::V4(ip)) => {
                    let mask = u32::from(net.netmask);
                    u32::from(ip) & mask == u32::from(net.ip) & mask
                }
                (if_addrs::IfAddr::V6(net), IpAddr::V6(ip)) => {
                    let mask = u128::from(net.netmask);
                    u128::from(ip) & mask == u128::from(net.ip) & mask
                }
                _ => false,
            }
        })
}

/// Whether some interface still holds `ip`.
pub fn present(ip: IpAddr) -> bool {
    ip.is_loopback() || if_addrs::get_if_addrs().is_ok_and(|list| list.iter().any(|i| i.ip() == ip))
}

/// The interface holding `ip`.
pub fn named(ip: IpAddr) -> Option<Interface> {
    let list = if_addrs::get_if_addrs().ok()?;
    let found = list.iter().find(|i| i.ip() == ip)?;
    let kind = if found.is_loopback() {
        Kind::Loopback
    } else {
        kind_of(&found.name)
    };
    Some(Interface {
        name: found.name.clone(),
        kind,
    })
}

#[cfg(target_os = "linux")]
pub fn kind_of(name: &str) -> Kind {
    if VIRTUAL.iter().any(|p| name.starts_with(p)) {
        return Kind::Virtual;
    }
    let dir = std::path::Path::new("/sys/class/net").join(name);
    if dir.join("wireless").exists() || dir.join("phy80211").exists() {
        return Kind::Wifi;
    }
    if TUNNELS.iter().any(|p| name.starts_with(p)) {
        return Kind::Tunnel;
    }
    // Physical interfaces have a device; bridges, bonds and veths do not.
    if dir.join("device").exists() {
        return Kind::Wired;
    }
    Kind::Unknown
}

#[cfg(target_os = "macos")]
pub fn kind_of(name: &str) -> Kind {
    if VIRTUAL.iter().any(|p| name.starts_with(p)) {
        return Kind::Virtual;
    }
    use std::sync::OnceLock;
    // "Hardware Port: Wi-Fi\nDevice: en0\n…", read once.
    static PORTS: OnceLock<Vec<(String, String)>> = OnceLock::new();
    let ports = PORTS.get_or_init(|| {
        let out = std::process::Command::new("networksetup")
            .arg("-listallhardwareports")
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        let mut list = Vec::new();
        let mut port = None;
        for line in out.lines() {
            if let Some(p) = line.strip_prefix("Hardware Port: ") {
                port = Some(p.trim().to_string());
            } else if let (Some(d), Some(p)) = (line.strip_prefix("Device: "), port.take()) {
                list.push((d.trim().to_string(), p));
            }
        }
        list
    });
    if TUNNELS.iter().any(|p| name.starts_with(p)) {
        return Kind::Tunnel;
    }
    match ports.iter().find(|(device, _)| device == name) {
        Some((_, port)) if port.contains("Wi-Fi") || port.contains("AirPort") => Kind::Wifi,
        // "Thunderbolt 1": a member of the Thunderbolt Bridge, not an Ethernet port.
        Some((_, port)) if port.starts_with("Thunderbolt") && !port.contains("Ethernet") => {
            Kind::Virtual
        }
        Some(_) => Kind::Wired,
        None => Kind::Unknown,
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn kind_of(name: &str) -> Kind {
    if VIRTUAL.iter().any(|p| name.starts_with(p)) {
        return Kind::Virtual;
    }
    if TUNNELS.iter().any(|p| name.starts_with(p)) {
        Kind::Tunnel
    } else {
        Kind::Unknown
    }
}

const TUNNELS: [&str; 6] = ["tun", "tap", "wg", "tailscale", "utun", "zt"];
/// Container and VM bridges, which no other machine reaches.
pub const VIRTUAL: [&str; 8] = [
    "docker", "br-", "veth", "virbr", "vnet", "cni", "podman", "bridge",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_routes_through_loopback() {
        let i = towards("127.0.0.1:47810".parse().unwrap()).unwrap();
        assert_eq!(i.kind, Kind::Loopback);
        assert!(Kind::Wired.rank() < Kind::Wifi.rank());
    }
}

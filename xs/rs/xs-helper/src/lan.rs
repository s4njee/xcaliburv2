//! Finding a server of folders on the home network, by multicast DNS (`_xs._udp`).
//!
//! Anyone on the network can announce anything, so what is found is a hint: the ID is proven
//! only when a connection to it is made.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use iroh::{EndpointAddr, EndpointId};
use mdns_sd::{IfKind, ServiceDaemon, ServiceEvent, ServiceInfo};

pub const SERVICE: &str = "_xs._udp.local.";

/// This computer's name, without its domain.
pub fn computer_name() -> String {
    let mut buffer = [0u8; 256];
    // SAFETY: the length leaves the last byte zero, which ends a name that was cut.
    let failed = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len() - 1) } != 0;
    let name = buffer.split(|&byte| byte == 0 || byte == b'.').next().filter(|name| !failed && !name.is_empty());
    name.map_or("computer".into(), |name| String::from_utf8_lossy(name).into_owned())
}

fn daemon(loopback: bool) -> Result<ServiceDaemon> {
    let daemon = ServiceDaemon::new().context("starting multicast DNS")?;
    if loopback {
        daemon.disable_interface(IfKind::All)?;
        daemon.enable_interface(IfKind::LoopbackV4)?;
    }
    Ok(daemon)
}

/// An announcement, taken back when this is dropped.
pub struct Announced {
    daemon: ServiceDaemon,
    name: String,
}

impl Drop for Announced {
    fn drop(&mut self) {
        // Waited for, or the process ends before the goodbye is sent. It is only a courtesy.
        if let Ok(done) = self.daemon.unregister(&self.name) {
            let _ = done.recv_timeout(Duration::from_millis(500));
        }
        let _ = self.daemon.shutdown();
    }
}

/// Announce server `id` at UDP `port` as `name`, to this computer alone if `loopback`.
pub fn announce(name: &str, id: EndpointId, port: u16, loopback: bool) -> Result<Announced> {
    let daemon = daemon(loopback)?;
    // At most 63 bytes, and a dot would end it.
    let mut name = name.replace('.', "-");
    while name.len() > 63 {
        name.pop();
    }
    // The ID makes the host's name one that no other answers to with other addresses.
    let host = format!("xs-{}.local.", id.fmt_short());
    let properties = [("id", id.to_string())];
    let address = if loopback { "127.0.0.1" } else { "" };
    let service = ServiceInfo::new(SERVICE, &name, &host, address, port, &properties[..])?;
    let service = if loopback { service } else { service.enable_addr_auto() };
    let name = service.get_fullname().to_string();
    daemon.register(service)?;
    Ok(Announced { daemon, name })
}

/// The servers that answer within `wait`, by name.
pub fn find(wait: Duration, loopback: bool) -> Result<BTreeMap<String, EndpointAddr>> {
    let daemon = daemon(loopback)?;
    let events = daemon.browse(SERVICE)?;
    let end = Instant::now() + wait;
    let mut found = BTreeMap::new();
    while let Ok(event) = events.recv_timeout(end.saturating_duration_since(Instant::now())) {
        let ServiceEvent::ServiceResolved(service) = event else { continue };
        let Some(id) = service.get_property_val_str("id").and_then(|id| id.parse::<EndpointId>().ok()) else { continue };
        let name = service.get_fullname().strip_suffix(SERVICE).unwrap_or_default().trim_end_matches('.');
        // From anyone on the network, for a terminal.
        let name: String = name.chars().filter(|c| !c.is_control()).collect();
        let sockets = service.get_addresses_v4().into_iter().map(|ip| SocketAddr::from((ip, service.get_port())));
        found.insert(name, sockets.fold(EndpointAddr::from(id), EndpointAddr::with_ip_addr));
    }
    let _ = daemon.shutdown().map_err(|why| anyhow!("{why}"));
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_is_found_with_its_address_until_it_stops() {
        let id = iroh::SecretKey::generate().public();
        let name = format!("test.{}", id.fmt_short());
        let announced = announce(&name, id, 4711, true).unwrap();
        let found = find(Duration::from_secs(1), true).unwrap();
        let there = found.get(&name.replace('.', "-")).unwrap_or_else(|| panic!("not in {found:?}"));
        assert_eq!((there.id, there.ip_addrs().copied().collect::<Vec<_>>()), (id, vec!["127.0.0.1:4711".parse().unwrap()]));
        drop(announced);
        assert!(!find(Duration::from_secs(1), true).unwrap().values().any(|there| there.id == id));
    }
}

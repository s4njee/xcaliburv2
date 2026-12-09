//! `xv list` (XV-203): xv servers, and Streetlight hosts, announced on this network.

use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use serde::Serialize;
use xv_viewer::core::discovery::{self, Discovered};

use crate::hosts::Hosts;

/// One server, however many addresses it announced.
#[derive(Debug, Clone, Serialize)]
pub struct Found {
    pub name: String,
    /// The address `xv NAME` would use: see [`rank`].
    pub address: String,
    /// Every address announced, best first.
    pub addresses: Vec<String>,
    /// "xv" or "streetlight".
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// A saved host was last reached at this address.
    pub paired: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved_as: Option<String>,
}

/// Browses both services for `wait`, at the same time.
pub fn browse(wait: Duration, hosts: &Hosts) -> Vec<Found> {
    let streetlight = std::thread::spawn(move || discovery::browse(wait));
    let xv = discovery::browse_service(crate::cli::MDNS_SERVICE, wait);
    let streetlight = streetlight.join().unwrap_or_default();
    let mut found: Vec<Found> = group("xv", xv)
        .into_iter()
        .chain(group("streetlight", streetlight))
        .collect();
    for f in &mut found {
        let saved = f.addresses.iter().find_map(|a| hosts.at_address(a));
        f.paired = saved.is_some();
        f.saved_as = saved.map(|s| s.name);
    }
    found.sort_by(|a, b| (a.kind, &a.name, &a.address).cmp(&(b.kind, &b.name, &b.address)));
    found
}

/// One entry per announced instance (name and port), its addresses best first.
fn group(kind: &'static str, list: Vec<Discovered>) -> Vec<Found> {
    let mut groups: Vec<Found> = Vec::new();
    for d in list {
        let port = d.addr.parse::<SocketAddr>().map_or(0, |a| a.port());
        let same = |f: &Found| {
            f.name == d.name && f.address.parse::<SocketAddr>().map_or(0, |a| a.port()) == port
        };
        match groups.iter_mut().find(|f| same(f)) {
            Some(f) => f.addresses.push(d.addr),
            None => groups.push(Found {
                name: d.name,
                address: d.addr.clone(),
                addresses: vec![d.addr],
                kind,
                version: d.txt.get("version").cloned(),
                paired: false,
                saved_as: None,
            }),
        }
    }
    for f in &mut groups {
        f.addresses.sort_by_key(|a| (rank(a), a.clone()));
        f.addresses.dedup();
        f.address = f.addresses[0].clone();
    }
    groups
}

/// Lower is better: a private LAN IPv4 (192.168/16, 10/8), then other IPv4 (172.16/12 is usually a
/// container bridge), then IPv6 (link-local last), then loopback.
fn rank(addr: &str) -> u8 {
    match addr.parse::<SocketAddr>().map(|a| a.ip()) {
        Ok(IpAddr::V4(v4)) if v4.is_loopback() => 9,
        Ok(IpAddr::V4(v4)) if v4.octets()[0] == 192 || v4.octets()[0] == 10 => 0,
        Ok(IpAddr::V4(_)) => 1,
        Ok(IpAddr::V6(v6)) if v6.is_loopback() => 9,
        Ok(IpAddr::V6(v6)) if v6.segments()[0] & 0xffc0 == 0xfe80 => 3,
        Ok(IpAddr::V6(_)) => 2,
        Err(_) => 5,
    }
}

/// The best address of the one xv server announcing `name`, if exactly one does.
pub fn lookup(name: &str, wait: Duration) -> Option<String> {
    let mut found = group(
        "xv",
        discovery::browse_service(crate::cli::MDNS_SERVICE, wait),
    );
    found.retain(|f| f.name.eq_ignore_ascii_case(name));
    (found.len() == 1).then(|| found.remove(0).address)
}

pub fn print(found: &[Found], json: bool) {
    // Writes stop quietly when the reader goes away (`xv list | head`).
    let mut out = std::io::stdout().lock();
    if json {
        for f in found {
            if writeln!(out, "{}", serde_json::to_string(f).expect("serializable")).is_err() {
                return;
            }
        }
        return;
    }
    if found.is_empty() {
        eprintln!(
            "No servers found. Is `xv server` running there, and does this network pass mDNS?"
        );
        return;
    }
    let width = found
        .iter()
        .map(|f| f.name.chars().count())
        .max()
        .unwrap_or(4)
        .max(4);
    let shown = |f: &Found| match f.addresses.len() {
        1 => f.address.clone(),
        n => format!("{} (+{})", f.address, n - 1),
    };
    let addr_width = found
        .iter()
        .map(|f| shown(f).len())
        .max()
        .unwrap_or(7)
        .max(7);
    let _ = writeln!(
        out,
        "{:width$}  {:addr_width$}  {:11}  PAIRED",
        "NAME", "ADDRESS", "KIND"
    );
    for f in found {
        let kind = match &f.version {
            Some(v) => format!("{} {v}", f.kind),
            None => f.kind.to_string(),
        };
        let paired = match (&f.saved_as, f.paired) {
            (Some(saved), _) if *saved != f.name => format!("yes, as {saved}"),
            (_, true) => "yes".into(),
            _ => "no".into(),
        };
        if writeln!(
            out,
            "{:width$}  {:addr_width$}  {kind:11}  {paired}",
            f.name,
            shown(f)
        )
        .is_err()
        {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(name: &str, addr: &str) -> Discovered {
        Discovered {
            name: name.into(),
            addr: addr.into(),
            txt: Default::default(),
        }
    }

    #[test]
    fn groups_addresses_and_prefers_the_lan() {
        let found = group(
            "xv",
            vec![
                d("desk", "172.20.0.1:47810"),
                d("desk", "[fe80::1]:47810"),
                d("desk", "192.168.1.20:47810"),
                d("desk", "127.0.0.1:47810"),
                d("desk", "192.168.1.20:47820"),
            ],
        );
        assert_eq!(found.len(), 2, "two instances: two ports");
        let main = found
            .iter()
            .find(|f| f.address.ends_with(":47810"))
            .unwrap();
        assert_eq!(main.address, "192.168.1.20:47810");
        assert_eq!(main.addresses.last().unwrap(), "127.0.0.1:47810");
        assert_eq!(main.addresses.len(), 4);
    }
}

//! Which of several network paths to one peer carries the data.
//!
//! iroh compares round trips alone, and leaves a path only for one that is 5 ms quicker. Between
//! two machines on one LAN no path is, so chance decides at the start whether a cable or Wi-Fi is
//! used, and the choice stays. Round trips say nothing of how much a path carries, so compare the
//! links of this machine first.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::Duration;

use iroh::endpoint::transports::{
    FourTuple, PathSelection, PathSelectionContext, PathSelectionData, PathSelector,
};

/// Round trips this close say nothing about which path is better.
const ALIKE: Duration = Duration::from_millis(5);
/// How much longer a faster link's round trip may be. A busy machine's first answers take a while.
const FASTER: Duration = Duration::from_millis(20);
/// The same for the link in use, whose round trip grows with what it carries.
const LOADED: Duration = Duration::from_millis(50);

/// Megabits per second and the largest packet. Both are zero where they are unknown.
type Link = (u32, u32);

#[derive(Clone, Copy, Debug)]
struct Candidate {
    relay: bool,
    link: Link,
    rtt: Duration,
    current: bool,
}

/// The index of the path to use.
fn choose(paths: &[Candidate]) -> Option<usize> {
    let relay = paths.iter().all(|path| path.relay);
    let usable = || {
        paths
            .iter()
            .enumerate()
            .filter(|(_, path)| path.relay == relay)
    };
    let quickest = usable().map(|(_, path)| path.rtt).min()?;
    let near = || {
        usable()
            .filter(|(_, path)| path.rtt <= quickest + if path.current { LOADED } else { FASTER })
    };
    let fastest = near().map(|(_, path)| path.link).max()?;
    let (best, found) = near()
        .filter(|(_, path)| path.link == fastest)
        .min_by_key(|(_, path)| path.rtt)?;
    let current = near().find(|(_, path)| path.current && path.link == fastest);
    match current {
        Some((index, path)) if path.rtt < found.rtt + ALIKE => Some(index),
        _ => Some(best),
    }
}

#[derive(Debug)]
pub(crate) struct FastestLink;

impl PathSelector for FastestLink {
    fn select(&self, context: &PathSelectionContext<'_>) -> PathSelection {
        let paths: Vec<(PathSelectionData<'_>, Candidate)> = context
            .paths()
            .filter_map(|path| {
                let rtt = path.stats()?.rtt;
                let tuple = path.network_path();
                let candidate = Candidate {
                    relay: !tuple.is_ip(),
                    link: link(tuple),
                    rtt,
                    current: context.current() == Some(tuple),
                };
                Some((path, candidate))
            })
            .collect();
        let candidates: Vec<_> = paths.iter().map(|(_, candidate)| *candidate).collect();
        let mut selection = PathSelection::none();
        if let Some(index) = choose(&candidates) {
            selection.set(&paths[index].0);
        }
        selection
    }
}

fn link(path: &FourTuple) -> Link {
    let FourTuple::Ip { remote, local } = path else {
        return (0, 0);
    };
    let Some(name) = interface(*remote, *local) else {
        return (0, 0);
    };
    let read = |what: &str| {
        std::fs::read_to_string(format!("/sys/class/net/{name}/{what}"))
            .ok()
            // Wi-Fi has no fixed speed and reports an error, or -1.
            .and_then(|text| text.trim().parse().ok())
            .unwrap_or(0)
    };
    (read("speed"), read("mtu"))
}

/// Those of a peer's addresses that are on a network of this machine, the fastest link first.
pub fn by_link(addresses: impl IntoIterator<Item = SocketAddr>) -> Vec<SocketAddr> {
    let networks = networks();
    let mut known: Vec<SocketAddr> = Vec::new();
    for address in addresses {
        if !known.contains(&address) && networks.iter().any(|net| net.contains(address.ip())) {
            known.push(address);
        }
    }
    known.sort_by_cached_key(|remote| {
        std::cmp::Reverse(link(&FourTuple::Ip {
            remote: *remote,
            local: None,
        }))
    });
    known
}

struct Network {
    address: u128,
    mask: u128,
    v4: bool,
}

impl Network {
    fn contains(&self, address: IpAddr) -> bool {
        let (bits, v4) = bits(address);
        v4 == self.v4 && bits & self.mask == self.address & self.mask
    }
}

fn bits(address: IpAddr) -> (u128, bool) {
    match address.to_canonical() {
        IpAddr::V4(address) => (u32::from(address).into(), true),
        IpAddr::V6(address) => (address.into(), false),
    }
}

fn networks() -> Vec<Network> {
    let ip = |address: nix::sys::socket::SockaddrStorage| {
        let v4 = address.as_sockaddr_in().map(|a| IpAddr::V4(a.ip()));
        v4.or_else(|| Some(IpAddr::V6(address.as_sockaddr_in6()?.ip())))
    };
    let entries = nix::ifaddrs::getifaddrs().into_iter().flatten();
    entries
        .filter_map(|entry| {
            let (address, v4) = bits(ip(entry.address?)?);
            let (mask, _) = bits(ip(entry.netmask?)?);
            Some(Network { address, mask, v4 })
        })
        .collect()
}

/// The local interface that reaches an address.
fn interface(remote: SocketAddr, local: Option<IpAddr>) -> Option<String> {
    if let SocketAddr::V6(address) = remote
        && address.scope_id() != 0
    {
        let name = nix::net::if_::if_indextoname(address.scope_id()).ok()?;
        return name.into_string().ok();
    }
    let local = local.filter(|address| !address.is_unspecified());
    let local = local.or_else(|| route(remote).ok())?;
    nix::ifaddrs::getifaddrs().ok()?.find_map(|entry| {
        let address = entry.address?;
        let found = address
            .as_sockaddr_in()
            .map(|address| IpAddr::V4(address.ip()))
            .or_else(|| {
                let address = address.as_sockaddr_in6()?;
                Some(IpAddr::V6(address.ip()))
            });
        (found == Some(local.to_canonical())).then_some(entry.interface_name)
    })
}

/// The address that the system would send from. Connecting a UDP socket sends nothing.
fn route(remote: SocketAddr) -> std::io::Result<IpAddr> {
    let any: IpAddr = if remote.is_ipv4() {
        Ipv4Addr::UNSPECIFIED.into()
    } else {
        Ipv6Addr::UNSPECIFIED.into()
    };
    let socket = UdpSocket::bind((any, 0))?;
    socket.connect(remote)?;
    Ok(socket.local_addr()?.ip())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CABLE: Link = (10_000, 9000);
    const ETHERNET: Link = (1000, 1500);
    const WIRELESS: Link = (0, 1500);

    fn path(link: Link, rtt_ms: u64) -> Candidate {
        Candidate {
            relay: false,
            link,
            rtt: Duration::from_millis(rtt_ms),
            current: false,
        }
    }

    fn current(link: Link, rtt_ms: u64) -> Candidate {
        Candidate {
            current: true,
            ..path(link, rtt_ms)
        }
    }

    fn relay(rtt_ms: u64) -> Candidate {
        Candidate {
            relay: true,
            ..path((0, 0), rtt_ms)
        }
    }

    #[test]
    fn a_faster_link_wins_among_similar_round_trips() {
        assert_eq!(choose(&[path(ETHERNET, 1), path(CABLE, 8)]), Some(1));
        assert_eq!(choose(&[current(WIRELESS, 2), path(ETHERNET, 3)]), Some(1));
        // A transfer fills the queues of the link in use.
        assert_eq!(choose(&[current(CABLE, 40), path(ETHERNET, 1)]), Some(0));
        assert_eq!(choose(&[current(CABLE, 80), path(ETHERNET, 1)]), Some(1));
        // A fast interface may lead far away.
        assert_eq!(choose(&[path(CABLE, 60), path(ETHERNET, 1)]), Some(1));
    }

    #[test]
    fn equal_links_compare_round_trips_and_stay() {
        assert_eq!(choose(&[path(ETHERNET, 9), path(ETHERNET, 2)]), Some(1));
        assert_eq!(choose(&[current(ETHERNET, 6), path(ETHERNET, 2)]), Some(0));
        assert_eq!(choose(&[current(ETHERNET, 9), path(ETHERNET, 2)]), Some(1));
    }

    #[test]
    fn a_relay_is_the_last_resort() {
        assert_eq!(choose(&[current_relay(1), path(WIRELESS, 300)]), Some(1));
        assert_eq!(choose(&[relay(30), relay(20)]), Some(1));
        assert_eq!(choose(&[]), None);
    }

    fn current_relay(rtt_ms: u64) -> Candidate {
        Candidate {
            current: true,
            ..relay(rtt_ms)
        }
    }

    #[test]
    fn only_addresses_on_a_local_network_are_kept() {
        let here: SocketAddr = "127.0.0.1:1".parse().unwrap();
        let here6: SocketAddr = "[::1]:1".parse().unwrap();
        let away: SocketAddr = "192.0.2.1:1".parse().unwrap();
        assert_eq!(by_link([away, here, here]), [here]);
        assert_eq!(bits(here6.ip()), (1, false));
        let net = Network {
            address: bits("10.1.2.3".parse().unwrap()).0,
            mask: bits("255.255.0.0".parse().unwrap()).0,
            v4: true,
        };
        assert!(net.contains("10.1.9.9".parse().unwrap()));
        assert!(!net.contains("10.2.2.3".parse().unwrap()));
        assert!(!net.contains("::a01:203".parse().unwrap()));
    }

    #[test]
    fn an_interface_is_found_by_its_route() {
        let remote = "127.0.0.1:9".parse().unwrap();
        let name = interface(remote, None).unwrap();
        assert!(name.starts_with("lo"), "{name}");
        assert_eq!(interface(remote, Some([127, 0, 0, 1].into())), Some(name));
    }
}

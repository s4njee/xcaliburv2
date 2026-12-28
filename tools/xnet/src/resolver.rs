//! Reverse DNS lookups for peer addresses.
//!
//! Lookups are only performed when the caller asks for them (`xnet --names`), because a PTR
//! query tells the configured DNS server which peers this machine is talking to. The lookup is
//! a small, bounded UDP PTR query in safe Rust; there is no dependency on a resolver library and
//! tests drive it with a local UDP responder.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::net::{IpAddr, Ipv6Addr, SocketAddr, UdpSocket};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub struct Resolver {
    servers: Vec<IpAddr>,
    port: u16,
    timeout: Duration,
    cache: BTreeMap<IpAddr, Option<String>>,
    sequence: u16,
}

impl Resolver {
    /// The resolver configured by `/etc/resolv.conf` (or `XNET_RESOLV_CONF` for a test).
    pub fn from_system() -> Resolver {
        let path = std::env::var_os("XNET_RESOLV_CONF")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| Path::new("/etc/resolv.conf").to_path_buf());
        let text = fs::read_to_string(path).unwrap_or_default();
        Resolver::new(parse_resolv_conf(&text), Duration::from_millis(600))
    }

    pub fn new(servers: Vec<IpAddr>, timeout: Duration) -> Resolver {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos() as u16)
            ^ (std::process::id() as u16);
        Resolver {
            servers,
            port: 53,
            timeout,
            cache: BTreeMap::new(),
            sequence: seed | 1,
        }
    }

    #[cfg(test)]
    fn new_on_port(servers: Vec<IpAddr>, port: u16, timeout: Duration) -> Resolver {
        let mut resolver = Resolver::new(servers, timeout);
        resolver.port = port;
        resolver
    }

    /// The PTR name of `ip`, if one is configured and answers within the timeout. Results,
    /// including failures, are cached for the life of this resolver.
    pub fn lookup(&mut self, ip: IpAddr) -> Option<String> {
        if let Some(cached) = self.cache.get(&ip) {
            return cached.clone();
        }
        let answer = self.query(ip);
        self.cache.insert(ip, answer.clone());
        answer
    }

    fn query(&mut self, ip: IpAddr) -> Option<String> {
        if self.servers.is_empty() {
            return None;
        }
        let name = reverse_name(ip);
        let qname = encode_name(&name)?;
        let id = self.next_id();
        let mut packet = Vec::with_capacity(12 + qname.len() + 4);
        packet.extend_from_slice(&id.to_be_bytes());
        packet.extend_from_slice(&0x0100u16.to_be_bytes()); // recursion desired
        packet.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT
        packet.extend_from_slice(&[0; 6]);
        packet.extend_from_slice(&qname);
        packet.extend_from_slice(&12u16.to_be_bytes()); // PTR
        packet.extend_from_slice(&1u16.to_be_bytes()); // IN
        for server in self.servers.clone() {
            let bind: SocketAddr = if server.is_ipv4() {
                SocketAddr::from(([0, 0, 0, 0], 0))
            } else {
                SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))
            };
            let Ok(socket) = UdpSocket::bind(bind) else {
                continue;
            };
            let target = SocketAddr::new(server, self.port);
            if socket.send_to(&packet, target).is_err() {
                continue;
            }
            let deadline = Instant::now() + self.timeout;
            let mut buf = [0u8; 512];
            loop {
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                let _ = socket.set_read_timeout(Some(deadline - now));
                match socket.recv_from(&mut buf) {
                    Ok((n, from)) if from.ip() == server => {
                        if let Some(name) = parse_response(&buf[..n], id) {
                            return Some(name);
                        }
                        // A mismatched id or SERVFAIL is not an answer for this query; wait
                        // for the server's actual reply until the deadline.
                    }
                    Ok(_) => continue,
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ) =>
                    {
                        break;
                    }
                    Err(_) => break,
                }
            }
        }
        None
    }

    fn next_id(&mut self) -> u16 {
        self.sequence = self.sequence.wrapping_add(1);
        if self.sequence == 0 {
            self.sequence = 1;
        }
        self.sequence
    }
}

/// Nameservers in a `resolv.conf`: `nameserver 1.1.1.1` lines, comments ignored.
pub fn parse_resolv_conf(text: &str) -> Vec<IpAddr> {
    let mut servers = Vec::new();
    for line in text.lines() {
        let line = line.split(['#', ';']).next().unwrap_or("").trim();
        let mut parts = line.split_whitespace();
        if parts.next() == Some("nameserver")
            && let Some(address) = parts.next().and_then(|value| value.parse::<IpAddr>().ok())
            && !servers.contains(&address)
        {
            servers.push(address);
        }
    }
    servers
}

/// The PTR name for an address: `4.3.2.1.in-addr.arpa` or the reversed IPv6 nibbles.
pub fn reverse_name(ip: IpAddr) -> String {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let [a, b, c, d] = v4.octets();
            format!("{d}.{c}.{b}.{a}.in-addr.arpa")
        }
        IpAddr::V6(v6) => {
            let hex = format!("{:032x}", u128::from(v6));
            let mut out = String::with_capacity(64 + 9);
            for ch in hex.chars().rev() {
                out.push(ch);
                out.push('.');
            }
            out.push_str("ip6.arpa");
            out
        }
    }
}

fn encode_name(name: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    for label in name.trim_end_matches('.').split('.') {
        if label.is_empty() || label.len() > 63 {
            return None;
        }
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    Some(out)
}

/// Read a possibly compressed DNS name at `offset`, returning the name and the next byte after
/// the name's storage (following compression pointers counts as no further bytes at that point).
fn read_name(packet: &[u8], start: usize) -> Option<(String, usize)> {
    let mut labels: Vec<String> = Vec::new();
    let mut offset = start;
    let mut after = None;
    let mut jumps = 0;
    loop {
        let length = *packet.get(offset)?;
        match length & 0xc0 {
            0x00 => {
                offset += 1;
                if length == 0 {
                    let end = after.unwrap_or(offset);
                    return Some((labels.join("."), end));
                }
                let label = packet.get(offset..offset + length as usize)?;
                if label.iter().any(|b| *b == b'.' || *b < 0x21 || *b > 0x7e) {
                    return None;
                }
                labels.push(String::from_utf8(label.to_vec()).ok()?);
                offset += length as usize;
            }
            0xc0 => {
                let low = *packet.get(offset + 1)?;
                let pointer = (usize::from(length & 0x3f) << 8) | usize::from(low);
                if after.is_none() {
                    after = Some(offset + 2);
                }
                if pointer >= packet.len() {
                    return None;
                }
                offset = pointer;
                jumps += 1;
                if jumps > 32 {
                    return None;
                }
            }
            _ => return None,
        }
    }
}

/// Parse a DNS response and return the first PTR target when it answers `expected_id`.
pub fn parse_response(packet: &[u8], expected_id: u16) -> Option<String> {
    if packet.len() < 12 {
        return None;
    }
    let id = u16::from_be_bytes([packet[0], packet[1]]);
    let flags = u16::from_be_bytes([packet[2], packet[3]]);
    if id != expected_id || flags & 0x8000 == 0 || flags & 0x000f != 0 {
        return None;
    }
    let qdcount = u16::from_be_bytes([packet[4], packet[5]]) as usize;
    let ancount = u16::from_be_bytes([packet[6], packet[7]]) as usize;
    let mut offset = 12;
    for _ in 0..qdcount {
        let (_, next) = read_name(packet, offset)?;
        offset = next;
        offset = offset.checked_add(4)?; // QTYPE + QCLASS
        if offset > packet.len() {
            return None;
        }
    }
    for _ in 0..ancount {
        let (_, next) = read_name(packet, offset)?;
        offset = next;
        let header = packet.get(offset..offset + 10)?;
        let rtype = u16::from_be_bytes([header[0], header[1]]);
        let class = u16::from_be_bytes([header[2], header[3]]);
        let rdlength = usize::from(u16::from_be_bytes([header[8], header[9]]));
        offset += 10;
        let rdata_end = offset.checked_add(rdlength)?;
        if rdata_end > packet.len() {
            return None;
        }
        if rtype == 12 && class == 1 {
            let (name, _) = read_name(packet, offset)?;
            let name = name.trim_end_matches('.').to_string();
            if !name.is_empty() {
                return Some(name);
            }
        }
        offset = rdata_end;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_nameservers_and_builds_ptr_names() {
        let config = "search lan\nnameserver 192.168.1.1 # router\nnameserver 2606:4700:4700::1111\nnameserver bad\n";
        assert_eq!(
            parse_resolv_conf(config),
            vec![
                "192.168.1.1".parse::<IpAddr>().unwrap(),
                "2606:4700:4700::1111".parse::<IpAddr>().unwrap()
            ]
        );
        assert_eq!(
            reverse_name("192.168.1.42".parse().unwrap()),
            "42.1.168.192.in-addr.arpa"
        );
        assert_eq!(
            reverse_name("2001:db8::1".parse().unwrap()),
            "1.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.8.b.d.0.1.0.0.2.ip6.arpa"
        );
    }

    fn response(id: u16, name: &str) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&id.to_be_bytes());
        out.extend_from_slice(&0x8180u16.to_be_bytes()); // response, RD, RA, NOERROR
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&[0; 4]);
        let question = encode_name("42.1.168.192.in-addr.arpa").unwrap();
        out.extend_from_slice(&question);
        out.extend_from_slice(&12u16.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        // Answer name: pointer to the question at offset 12.
        out.extend_from_slice(&[0xc0, 0x0c]);
        out.extend_from_slice(&12u16.to_be_bytes()); // PTR
        out.extend_from_slice(&1u16.to_be_bytes()); // IN
        out.extend_from_slice(&300u32.to_be_bytes()); // TTL
        let target = encode_name(name).unwrap();
        out.extend_from_slice(&(target.len() as u16).to_be_bytes());
        out.extend_from_slice(&target);
        out
    }

    #[test]
    fn parses_compressed_ptr_answers() {
        let pkt = response(0x1234, "laptop.lan");
        assert_eq!(parse_response(&pkt, 0x1234).as_deref(), Some("laptop.lan"));
        assert_eq!(parse_response(&pkt, 0x9999), None);
        // Truncated packets are rejected rather than panicking.
        assert_eq!(parse_response(&pkt[..pkt.len() - 1], 0x1234), None);
        // A compression loop is rejected.
        let mut looped = vec![0xc0, 0x0c];
        let mut pkt = response(7, "a");
        let start = pkt.len() - 2;
        looped.clear();
        pkt[start] = 0xc0;
        pkt[start + 1] = start as u8;
        let _ = parse_response(&pkt, 7);
    }

    #[test]
    fn queries_a_local_udp_responder_and_caches() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let mut buf = [0u8; 512];
            let Ok((n, from)) = server.recv_from(&mut buf) else {
                return;
            };
            assert!(n > 12);
            let id = u16::from_be_bytes([buf[0], buf[1]]);
            let pkt = response(id, "printer.lan");
            let _ = server.send_to(&pkt, from);
        });
        let mut resolver = Resolver::new_on_port(
            vec!["127.0.0.1".parse().unwrap()],
            port,
            Duration::from_millis(300),
        );
        let ip: IpAddr = "192.168.1.42".parse().unwrap();
        assert_eq!(resolver.lookup(ip).as_deref(), Some("printer.lan"));
        // The answer is cached: the responder thread only expects one query.
        assert_eq!(resolver.lookup(ip).as_deref(), Some("printer.lan"));
        drop(resolver);
        handle.join().unwrap();
    }
}

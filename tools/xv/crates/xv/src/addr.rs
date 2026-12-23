//! Host addresses as typed on the command line, with xv's port filled in.

use std::net::IpAddr;

/// `host`, `host:port`, `v4`, `v4:port`, `v6`, `[v6]` or `[v6]:port`, with `port` added when none
/// is given. Streetlight's resolver would otherwise use Streetlight's port.
pub fn with_port(host: &str, port: u16) -> String {
    let host = host.trim();
    if let Some(rest) = host.strip_prefix('[') {
        return match rest.split_once(']') {
            Some((literal, "")) => format!("[{literal}]:{port}"),
            _ => host.to_string(),
        };
    }
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V6(v6)) => format!("[{v6}]:{port}"),
        Ok(IpAddr::V4(v4)) => format!("{v4}:{port}"),
        Err(_) if host.contains(':') => host.to_string(),
        Err(_) => format!("{host}:{port}"),
    }
}

/// The host part of an address from [`with_port`] or a socket address, without brackets.
pub fn host_part(addr: &str) -> &str {
    if let Some(rest) = addr.strip_prefix('[') {
        return rest.split_once(']').map_or(rest, |(h, _)| h);
    }
    match addr.rsplit_once(':') {
        Some((h, _)) if !h.contains(':') => h,
        _ => addr,
    }
}

/// True for an IP literal, bracketed or not, with or without a port.
pub fn is_ip(addr: &str) -> bool {
    host_part(addr).parse::<IpAddr>().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_the_port_only_when_missing() {
        let cases = [
            ("192.168.1.20", "192.168.1.20:47810"),
            ("192.168.1.20:5000", "192.168.1.20:5000"),
            ("desk.local", "desk.local:47810"),
            ("desk:5000", "desk:5000"),
            ("fe80::1", "[fe80::1]:47810"),
            ("[fe80::1]", "[fe80::1]:47810"),
            ("[fe80::1]:5000", "[fe80::1]:5000"),
        ];
        for (typed, want) in cases {
            assert_eq!(with_port(typed, 47810), want, "{typed}");
        }
    }

    #[test]
    fn host_part_strips_port_and_brackets() {
        assert_eq!(host_part("[fe80::1]:5000"), "fe80::1");
        assert_eq!(host_part("10.0.0.2:47810"), "10.0.0.2");
        assert_eq!(host_part("desk"), "desk");
        assert!(is_ip("[::1]:1") && is_ip("10.0.0.2:47810") && !is_ip("desk:1"));
    }
}

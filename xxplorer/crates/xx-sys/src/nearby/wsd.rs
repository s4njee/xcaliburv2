//! WS-Discovery, which is how Windows machines (and Linux ones running `wsdd`) announce file
//! sharing since SMB1's browse lists went (share backlog N13). A `Probe` for computers goes to
//! the multicast group; each answers with a `ProbeMatch` naming its endpoint and the web
//! address of its metadata, and a `Get` there gives its name (`FREYA/Workgroup:WORKGROUP`).
//!
//! Only what Network needs is read; the XML is searched by element name, not parsed in full.
//! Every wait has a timeout, and each machine's name is asked for on a thread of its own, so a
//! slow or silent host never holds the others up.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

/// Where probes go: WS-Discovery's IPv4 group and port.
pub const MULTICAST: SocketAddr =
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(239, 255, 255, 250)), 3702);

const ENVELOPE_OPEN: &str = concat!(
    r#"<?xml version="1.0" encoding="utf-8"?>"#,
    r#"<soap:Envelope xmlns:soap="http://www.w3.org/2003/05/soap-envelope" "#,
    r#"xmlns:wsa="http://schemas.xmlsoap.org/ws/2004/08/addressing" "#,
    r#"xmlns:wsd="http://schemas.xmlsoap.org/ws/2005/04/discovery" "#,
    r#"xmlns:wsdp="http://schemas.xmlsoap.org/ws/2006/02/devprof" "#,
    r#"xmlns:pub="http://schemas.microsoft.com/windows/pub/2005/07">"#
);

/// A computer that answered a probe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// Its endpoint, stable across restarts: `urn:uuid:…`.
    pub endpoint: String,
    /// Where its metadata is: `http://192.168.1.5:5357/…`.
    pub xaddrs: Vec<String>,
}

/// A new message id: `urn:uuid:` and 128 random bits.
fn message_id() -> String {
    let mut bits = [0u64; 2];
    for (i, b) in bits.iter_mut().enumerate() {
        let mut h = RandomState::new().build_hasher();
        h.write_usize(i);
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        );
        *b = h.finish();
    }
    let hex = format!("{:016x}{:016x}", bits[0], bits[1]);
    format!(
        "urn:uuid:{}-{}-4{}-a{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[13..16],
        &hex[17..20],
        &hex[20..32]
    )
}

/// A probe for computers.
pub fn probe_message() -> String {
    format!(
        "{ENVELOPE_OPEN}<soap:Header>\
         <wsa:To>urn:schemas-xmlsoap-org:ws:2005:04:discovery</wsa:To>\
         <wsa:Action>http://schemas.xmlsoap.org/ws/2005/04/discovery/Probe</wsa:Action>\
         <wsa:MessageID>{}</wsa:MessageID>\
         </soap:Header><soap:Body><wsd:Probe><wsd:Types>wsdp:Device pub:Computer</wsd:Types>\
         </wsd:Probe></soap:Body></soap:Envelope>",
        message_id()
    )
}

/// A metadata `Get` for `endpoint`.
pub fn get_message(endpoint: &str) -> String {
    format!(
        "{ENVELOPE_OPEN}<soap:Header>\
         <wsa:To>{}</wsa:To>\
         <wsa:Action>http://schemas.xmlsoap.org/ws/2004/09/transfer/Get</wsa:Action>\
         <wsa:MessageID>{}</wsa:MessageID>\
         <wsa:ReplyTo><wsa:Address>\
         http://schemas.xmlsoap.org/ws/2004/08/addressing/role/anonymous\
         </wsa:Address></wsa:ReplyTo>\
         </soap:Header><soap:Body/></soap:Envelope>",
        escape(endpoint),
        message_id()
    )
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// The text of each element named `local` (any namespace prefix) in `xml`, in order.
fn texts<'a>(xml: &'a str, local: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(at) = rest.find('<') {
        rest = &rest[at + 1..];
        let Some(end) = rest.find('>') else { break };
        let tag = &rest[..end];
        let name = tag.split_whitespace().next().unwrap_or("");
        let bare = name.rsplit(':').next().unwrap_or(name);
        if bare != local || tag.starts_with('/') || tag.ends_with('/') {
            continue;
        }
        let body = &rest[end + 1..];
        let close = format!("</{name}>");
        if let Some(stop) = body.find(&close) {
            out.push(body[..stop].trim());
        }
    }
    out
}

/// The computers in a `ProbeMatches` reply: matches whose types name a computer and that give
/// an endpoint and a metadata address. Printers and other devices are left out.
pub fn parse_probe_matches(xml: &str) -> Vec<Found> {
    texts(xml, "ProbeMatch")
        .into_iter()
        .filter(|m| {
            texts(m, "Types")
                .iter()
                .any(|types| types.split_whitespace().any(|t| t.ends_with(":Computer")))
        })
        .filter_map(|m| {
            let endpoint = unescape(texts(m, "Address").first()?);
            let xaddrs: Vec<String> = texts(m, "XAddrs")
                .first()?
                .split_whitespace()
                .map(unescape)
                .collect();
            (!endpoint.is_empty() && !xaddrs.is_empty()).then_some(Found { endpoint, xaddrs })
        })
        .collect()
}

/// A computer's name from its metadata: `FREYA/Workgroup:WORKGROUP` gives `FREYA`.
pub fn parse_computer(xml: &str) -> Option<String> {
    let computer = unescape(texts(xml, "Computer").first()?);
    let name = computer.split('/').next()?.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// The host of a metadata address (`http://[fe80::1%2]:5357/x` gives `fe80::1%2`), and its port.
pub fn host_of(xaddr: &str) -> Option<(String, u16)> {
    let rest = xaddr.strip_prefix("http://")?;
    let authority = rest.split('/').next()?;
    let (host, port) = match authority.strip_prefix('[') {
        Some(v6) => {
            let (host, rest) = v6.split_once(']')?;
            (host, rest.strip_prefix(':'))
        }
        None => match authority.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        },
    };
    let port = port.map_or(Some(80), |p| p.parse().ok())?;
    Some((host.to_owned(), port))
}

/// Where SMB on a computer found at `xaddr` is: `smb://192.168.1.5`. IPv6 link-local addresses
/// lose their zone, which an address can't carry; those computers are best reached by IPv4.
pub fn smb_address(xaddr: &str) -> Option<String> {
    let (host, _) = host_of(xaddr)?;
    let host = host.split('%').next()?;
    Some(super::resolved_address(super::Service::Smb, host, 0, None))
}

/// Send a probe to `target` from `socket` and gather the computers that answer within `wait`.
pub fn probe(
    socket: &UdpSocket,
    target: SocketAddr,
    wait: Duration,
) -> std::io::Result<Vec<Found>> {
    socket.send_to(probe_message().as_bytes(), target)?;
    let deadline = Instant::now() + wait;
    let mut found: Vec<Found> = Vec::new();
    let mut buf = vec![0u8; 65536];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        socket.set_read_timeout(Some(left))?;
        match socket.recv_from(&mut buf) {
            Ok((n, _)) => {
                let reply = String::from_utf8_lossy(&buf[..n]);
                for computer in parse_probe_matches(&reply) {
                    if !found.iter().any(|f| f.endpoint == computer.endpoint) {
                        found.push(computer);
                    }
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                break;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(found)
}

/// The name of the computer whose endpoint is `endpoint`, from its metadata at `xaddr`, within
/// `timeout` for connecting and again for the answer.
pub fn computer_name(xaddr: &str, endpoint: &str, timeout: Duration) -> std::io::Result<String> {
    let invalid =
        |what: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, what.to_owned());
    let (host, port) = host_of(xaddr).ok_or_else(|| invalid("not an http address"))?;
    let path = xaddr
        .strip_prefix("http://")
        .and_then(|rest| rest.find('/').map(|at| &rest[at..]))
        .unwrap_or("/");
    let at = (host.as_str(), port)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| invalid("no address"))?;
    let mut stream = TcpStream::connect_timeout(&at, timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    let body = get_message(endpoint);
    let authority = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    write!(
        stream,
        "POST {path} HTTP/1.1\r\nHost: {authority}\r\nContent-Type: application/soap+xml\r\n\
         User-Agent: wsd\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    let mut reply = Vec::new();
    // At most 1 MiB: metadata is a few kilobytes.
    stream.take(1 << 20).read_to_end(&mut reply)?;
    let reply = String::from_utf8_lossy(&reply);
    let (head, body) = reply
        .split_once("\r\n\r\n")
        .ok_or_else(|| invalid("no HTTP reply"))?;
    if !head.starts_with("HTTP/1.") || !head.split_whitespace().nth(1).is_some_and(|c| c == "200") {
        return Err(invalid("the metadata wasn't given"));
    }
    let chunked = head
        .lines()
        .any(|l| l.to_ascii_lowercase().starts_with("transfer-encoding:") && l.contains("chunked"));
    let body = if chunked {
        dechunk(body)
    } else {
        body.to_owned()
    };
    parse_computer(&body).ok_or_else(|| invalid("no computer name"))
}

/// An HTTP chunked body, joined.
fn dechunk(mut body: &str) -> String {
    let mut out = String::new();
    while let Some((size, rest)) = body.split_once("\r\n") {
        let size = size.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(size, 16) else {
            break;
        };
        if size == 0 || rest.len() < size {
            break;
        }
        out.push_str(&rest[..size]);
        body = rest[size..].strip_prefix("\r\n").unwrap_or(&rest[size..]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As `wsdd` answers a probe (a Windows machine's reply has the same shape).
    pub const PROBE_MATCHES: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<soap:Envelope xmlns:soap="http://www.w3.org/2003/05/soap-envelope" xmlns:wsa="http://schemas.xmlsoap.org/ws/2004/08/addressing" xmlns:wsd="http://schemas.xmlsoap.org/ws/2005/04/discovery" xmlns:wsdp="http://schemas.xmlsoap.org/ws/2006/02/devprof" xmlns:pub="http://schemas.microsoft.com/windows/pub/2005/07"><soap:Header><wsa:To>http://schemas.xmlsoap.org/ws/2004/08/addressing/role/anonymous</wsa:To><wsa:Action>http://schemas.xmlsoap.org/ws/2005/04/discovery/ProbeMatches</wsa:Action></soap:Header><soap:Body><wsd:ProbeMatches><wsd:ProbeMatch><wsa:EndpointReference><wsa:Address>urn:uuid:5b6e2c1a-0000-4000-8000-000000000001</wsa:Address></wsa:EndpointReference><wsd:Types>wsdp:Device pub:Computer</wsd:Types><wsd:XAddrs>http://192.168.1.20:5357/5b6e2c1a-0000-4000-8000-000000000001 http://[fe80::1%2]:5357/5b6e2c1a</wsd:XAddrs><wsd:MetadataVersion>1</wsd:MetadataVersion></wsd:ProbeMatch><wsd:ProbeMatch><wsa:EndpointReference><wsa:Address>urn:uuid:printer</wsa:Address></wsa:EndpointReference><wsd:Types>wsdp:Device wprt:PrintDeviceType</wsd:Types><wsd:XAddrs>http://192.168.1.30/printer</wsd:XAddrs></wsd:ProbeMatch></wsd:ProbeMatches></soap:Body></soap:Envelope>"#;

    #[test]
    fn computers_are_found_and_printers_left_out() {
        let found = parse_probe_matches(PROBE_MATCHES);
        assert_eq!(
            found,
            [Found {
                endpoint: "urn:uuid:5b6e2c1a-0000-4000-8000-000000000001".into(),
                xaddrs: vec![
                    "http://192.168.1.20:5357/5b6e2c1a-0000-4000-8000-000000000001".into(),
                    "http://[fe80::1%2]:5357/5b6e2c1a".into(),
                ],
            }]
        );
        assert_eq!(
            smb_address(&found[0].xaddrs[0]).as_deref(),
            Some("smb://192.168.1.20")
        );
        assert_eq!(
            smb_address(&found[0].xaddrs[1]).as_deref(),
            Some("smb://[fe80::1]")
        );
    }

    #[test]
    fn a_name_comes_from_the_metadata() {
        let reply = r#"<soap:Envelope><soap:Body><wsx:Metadata><wsx:MetadataSection Dialect="http://schemas.xmlsoap.org/ws/2006/02/devprof/Relationship"><wsdp:Relationship Type="http://schemas.xmlsoap.org/ws/2006/02/devprof/host"><wsdp:Host><wsa:EndpointReference><wsa:Address>urn:uuid:x</wsa:Address></wsa:EndpointReference><wsdp:Types>pub:Computer</wsdp:Types><wsdp:ServiceId>urn:uuid:x</wsdp:ServiceId><pub:Computer>DESKTOP-7Q&amp;2/Workgroup:WORKGROUP</pub:Computer></wsdp:Host></wsdp:Relationship></wsx:MetadataSection></wsx:Metadata></soap:Body></soap:Envelope>"#;
        assert_eq!(parse_computer(reply).as_deref(), Some("DESKTOP-7Q&2"));
        assert_eq!(parse_computer("<a>no name</a>"), None);
    }

    #[test]
    fn messages_carry_new_ids() {
        let a = probe_message();
        assert!(a.contains("<wsd:Types>wsdp:Device pub:Computer</wsd:Types>"));
        assert_ne!(a, probe_message());
        let get = get_message("urn:uuid:a&b");
        assert!(get.contains("<wsa:To>urn:uuid:a&amp;b</wsa:To>"));
        assert!(get.contains("/transfer/Get</wsa:Action>"));
    }

    #[test]
    fn addresses_and_chunks() {
        assert_eq!(host_of("http://nas:8080/x"), Some(("nas".into(), 8080)));
        assert_eq!(host_of("http://nas/x"), Some(("nas".into(), 80)));
        assert_eq!(host_of("https://nas/x"), None);
        assert_eq!(dechunk("4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n"), "Wikipedia");
    }
}

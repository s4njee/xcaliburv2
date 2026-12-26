//! `xnet path HOST`: hop-by-hop probes with unprivileged ICMP datagram sockets.
//!
//! Linux allows an ordinary user to open `SOCK_DGRAM` sockets with `IPPROTO_ICMP` (or
//! `IPPROTO_ICMPV6`) when the kernel's `ping_group_range` includes them. `ICMP_ECHO` probes are
//! sent with increasing TTL/hop-limit; echo replies arrive normally and time-exceeded notices
//! arrive on the socket's error queue (`IP_RECVERR`). No raw socket and no root are needed.

use std::fmt;
use std::net::{IpAddr, ToSocketAddrs};
use std::time::Duration;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PathHop {
    pub ttl: u8,
    pub address: Option<IpAddr>,
    pub sent: usize,
    pub received: usize,
    pub loss_percent: f64,
    pub best_ms: Option<f64>,
    pub avg_ms: Option<f64>,
    pub worst_ms: Option<f64>,
    pub last_ms: Option<f64>,
    pub reached_destination: bool,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PathReport {
    pub host: String,
    pub address: IpAddr,
    pub probes_per_hop: usize,
    pub timeout_ms: u64,
    pub max_hops: u8,
    pub hops: Vec<PathHop>,
    pub reached: bool,
    pub destination_loss_percent: Option<f64>,
    pub explanation: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct PathOptions {
    pub max_hops: u8,
    pub probes: usize,
    pub timeout: Duration,
}

impl Default for PathOptions {
    fn default() -> Self {
        PathOptions {
            max_hops: 30,
            probes: 3,
            timeout: Duration::from_secs(1),
        }
    }
}

#[derive(Debug)]
pub enum PathError {
    Unavailable(String),
    Resolve(String),
    Io(String),
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PathError::Unavailable(message)
            | PathError::Resolve(message)
            | PathError::Io(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for PathError {}

pub fn resolve(host: &str) -> Result<IpAddr, PathError> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(ip.to_canonical());
    }
    let mut addresses: Vec<IpAddr> = (host, 1)
        .to_socket_addrs()
        .map_err(|error| PathError::Resolve(format!("cannot resolve {host}: {error}")))?
        .map(|address| address.ip().to_canonical())
        .collect();
    if addresses.is_empty() {
        return Err(PathError::Resolve(format!(
            "cannot resolve {host}: no addresses"
        )));
    }
    // Prefer IPv4 when both families exist; IPv6-only hosts still work.
    addresses.sort_by_key(|ip| !ip.is_ipv4());
    Ok(addresses[0])
}

/// Probe every hop up to `max_hops`, stop once the destination answers or the hop limit ends.
pub fn probe(host: &str, options: &PathOptions) -> Result<PathReport, PathError> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (host, options);
        Err(PathError::Unavailable(
            "path diagnostics use unprivileged ICMP sockets, which are implemented on Linux only"
                .into(),
        ))
    }
    #[cfg(target_os = "linux")]
    {
        let address = resolve(host)?;
        linux::probe(host, address, options)
    }
}

/// Summarise hop loss, explaining loss at an intermediate hop that does not persist.
pub fn explain_loss(
    hops: &[PathHop],
    destination_ttl: Option<u8>,
    destination_loss_percent: Option<f64>,
) -> Vec<String> {
    let mut notes = Vec::new();
    for hop in hops {
        if hop.loss_percent <= 0.0 {
            continue;
        }
        if Some(hop.ttl) == destination_ttl {
            continue;
        }
        let missing = hop.sent.saturating_sub(hop.received);
        let downstream_ok = destination_ttl.is_some_and(|dest| dest > hop.ttl)
            && hops
                .iter()
                .any(|later| later.ttl > hop.ttl && later.received > 0);
        if downstream_ok {
            let message = format!(
                "Hop {} ({}) lost {:.0}% of probes ({missing}/{} unanswered), but later hops replied. \
                 Loss at one intermediate hop that does not persist downstream is harmless: routers \
                 commonly rate-limit or deprioritise ICMP replies, so it is not path loss.",
                hop.ttl,
                hop.address
                    .map_or_else(|| "unknown".into(), |a| a.to_string()),
                hop.loss_percent,
                hop.sent
            );
            notes.push(message);
        }
    }
    if let Some(loss) = destination_loss_percent {
        if loss > 0.0 {
            notes.push(format!(
                "The destination answered {:.0}% of probes; the missing replies may be ICMP rate limiting at the destination or a busy link. \
                 Compare with a TCP link test before calling it loss.",
                100.0 - loss
            ));
        } else if destination_ttl.is_some() && !notes.is_empty() {
            notes.push(
                "The destination itself answered every probe, so the path delivers packets; the intermediate loss above is not affecting this path."
                    .into(),
            );
        }
    }
    notes
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
mod linux {
    use super::*;
    use std::io;
    use std::mem::{size_of, zeroed};
    use std::net::{Ipv4Addr, Ipv6Addr};
    use std::thread;
    use std::time::Duration;
    use std::time::Instant;

    const ICMP_ECHO_REPLY: u8 = 0;
    const ICMP_DEST_UNREACH: u8 = 3;
    const ICMP_ECHO_REQUEST: u8 = 8;
    const ICMP_TIME_EXCEEDED: u8 = 11;
    const ICMPV6_ECHO_REQUEST: u8 = 128;
    const ICMPV6_ECHO_REPLY: u8 = 129;
    const ICMPV6_DEST_UNREACH: u8 = 1;
    const ICMPV6_TIME_EXCEEDED: u8 = 3;

    #[repr(C)]
    struct SockExtendedErr {
        ee_errno: u32,
        ee_origin: u8,
        ee_type: u8,
        ee_code: u8,
        ee_pad: u8,
        ee_info: u32,
        ee_data: u32,
    }

    enum Reply {
        Echo {
            seq: u16,
            from: IpAddr,
        },
        Error {
            seq: Option<u16>,
            kind: ErrorKind,
            from: IpAddr,
        },
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum ErrorKind {
        TimeExceeded,
        Unreachable(u8),
    }

    struct IcmpSocket {
        fd: libc::c_int,
        v6: bool,
    }

    impl Drop for IcmpSocket {
        fn drop(&mut self) {
            unsafe { libc::close(self.fd) };
        }
    }

    fn unprivileged_range() -> String {
        std::fs::read_to_string("/proc/sys/net/ipv4/ping_group_range")
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|_| "unknown".into())
    }

    fn open_socket(v6: bool) -> Result<IcmpSocket, PathError> {
        let (family, protocol) = if v6 {
            (libc::AF_INET6, libc::IPPROTO_ICMPV6)
        } else {
            (libc::AF_INET, libc::IPPROTO_ICMP)
        };
        #[allow(unsafe_code)]
        let fd = unsafe { libc::socket(family, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, protocol) };
        if fd < 0 {
            let error = io::Error::last_os_error();
            let code = error.raw_os_error().unwrap_or(0);
            if code == libc::EACCES || code == libc::EPERM || code == libc::EPROTONOSUPPORT {
                let hint = if v6 {
                    "net.ipv4.ping_group_range (or IPv6 ping sockets unsupported)"
                } else {
                    "net.ipv4.ping_group_range"
                };
                return Err(PathError::Unavailable(format!(
                    "unprivileged ICMP sockets are not permitted for this user ({hint} = {}); ask an administrator to allow your group, or run where ping sockets are enabled",
                    unprivileged_range()
                )));
            }
            return Err(PathError::Io(format!("cannot open ICMP socket: {error}")));
        }
        let on: libc::c_int = 1;
        #[allow(unsafe_code)]
        unsafe {
            let level = if v6 {
                libc::IPPROTO_IPV6
            } else {
                libc::IPPROTO_IP
            };
            let option = if v6 {
                libc::IPV6_RECVERR
            } else {
                libc::IP_RECVERR
            };
            let _ = libc::setsockopt(
                fd,
                level,
                option,
                &on as *const _ as *const libc::c_void,
                size_of::<libc::c_int>() as libc::socklen_t,
            );
        }
        Ok(IcmpSocket { fd, v6 })
    }

    fn set_ttl(socket: &IcmpSocket, ttl: u8) -> io::Result<()> {
        let value: libc::c_int = ttl.into();
        let level = if socket.v6 {
            libc::IPPROTO_IPV6
        } else {
            libc::IPPROTO_IP
        };
        let option = if socket.v6 {
            libc::IPV6_UNICAST_HOPS
        } else {
            libc::IP_TTL
        };
        #[allow(unsafe_code)]
        let result = unsafe {
            libc::setsockopt(
                socket.fd,
                level,
                option,
                &value as *const _ as *const libc::c_void,
                size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        if result == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    fn checksum(data: &[u8]) -> u16 {
        let mut sum: u32 = 0;
        let (chunks, remainder) = data.as_chunks::<2>();
        for chunk in chunks {
            sum += u32::from(u16::from_be_bytes(*chunk));
        }
        if let Some(byte) = remainder.first() {
            sum += u32::from(*byte) << 8;
        }
        while sum >> 16 != 0 {
            sum = (sum & 0xffff) + (sum >> 16);
        }
        !(sum as u16)
    }

    fn checksum_v6(src: &Ipv6Addr, dst: &Ipv6Addr, packet: &[u8]) -> u16 {
        let mut sum: u32 = 0;
        let mut add = |bytes: &[u8]| {
            let (chunks, remainder) = bytes.as_chunks::<2>();
            for chunk in chunks {
                sum += u32::from(u16::from_be_bytes(*chunk));
            }
            if let Some(byte) = remainder.first() {
                sum += u32::from(*byte) << 8;
            }
        };
        add(&src.octets());
        add(&dst.octets());
        add(&(packet.len() as u32).to_be_bytes());
        add(&[0, 0, 0, libc::IPPROTO_ICMPV6 as u8]);
        add(packet);
        while sum >> 16 != 0 {
            sum = (sum & 0xffff) + (sum >> 16);
        }
        !(sum as u16)
    }

    fn echo_request(
        v6: bool,
        seq: u16,
        source: Option<Ipv6Addr>,
        destination: Option<Ipv6Addr>,
    ) -> [u8; 24] {
        let mut packet = [0u8; 24];
        packet[0] = if v6 {
            ICMPV6_ECHO_REQUEST
        } else {
            ICMP_ECHO_REQUEST
        };
        let id = (std::process::id() & 0xffff) as u16;
        packet[4..6].copy_from_slice(&id.to_be_bytes());
        packet[6..8].copy_from_slice(&seq.to_be_bytes());
        // A small, recognisable payload; the sequence is in the header, the payload only makes
        // each probe long enough to be a normal echo.
        packet[8..16].copy_from_slice(b"xnetpath");
        if v6 {
            if let (Some(src), Some(dst)) = (source, destination) {
                let sum = checksum_v6(&src, &dst, &packet);
                packet[2..4].copy_from_slice(&sum.to_be_bytes());
            }
        } else {
            let sum = checksum(&packet);
            packet[2..4].copy_from_slice(&sum.to_be_bytes());
        }
        packet
    }

    fn send_probe(
        socket: &IcmpSocket,
        target: IpAddr,
        seq: u16,
        source_v6: Option<Ipv6Addr>,
    ) -> Result<(), PathError> {
        match target {
            IpAddr::V4(ip) => {
                let mut addr: libc::sockaddr_in = unsafe { zeroed() };
                addr.sin_family = libc::AF_INET as libc::sa_family_t;
                addr.sin_port = 0;
                addr.sin_addr = libc::in_addr {
                    s_addr: u32::from_ne_bytes(ip.octets()),
                };
                let packet = echo_request(false, seq, None, None);
                #[allow(unsafe_code)]
                let sent = unsafe {
                    libc::sendto(
                        socket.fd,
                        packet.as_ptr() as *const libc::c_void,
                        packet.len(),
                        0,
                        &addr as *const _ as *const libc::sockaddr,
                        size_of::<libc::sockaddr_in>() as libc::socklen_t,
                    )
                };
                if sent < 0 {
                    return Err(PathError::Io(format!(
                        "sending ICMP probe: {}",
                        io::Error::last_os_error()
                    )));
                }
            }
            IpAddr::V6(ip) => {
                let mut addr: libc::sockaddr_in6 = unsafe { zeroed() };
                addr.sin6_family = libc::AF_INET6 as libc::sa_family_t;
                addr.sin6_addr = libc::in6_addr {
                    s6_addr: ip.octets(),
                };
                let packet = echo_request(true, seq, source_v6, Some(ip));
                #[allow(unsafe_code)]
                let sent = unsafe {
                    libc::sendto(
                        socket.fd,
                        packet.as_ptr() as *const libc::c_void,
                        packet.len(),
                        0,
                        &addr as *const _ as *const libc::sockaddr,
                        size_of::<libc::sockaddr_in6>() as libc::socklen_t,
                    )
                };
                if sent < 0 {
                    return Err(PathError::Io(format!(
                        "sending ICMPv6 probe: {}",
                        io::Error::last_os_error()
                    )));
                }
            }
        }
        Ok(())
    }

    #[allow(unsafe_code)]
    fn socket_local_v6(fd: libc::c_int) -> Option<Ipv6Addr> {
        let mut storage: libc::sockaddr_storage = unsafe { zeroed() };
        let mut length = size_of::<libc::sockaddr_storage>() as libc::socklen_t;
        let ok = unsafe {
            libc::getsockname(
                fd,
                &mut storage as *mut _ as *mut libc::sockaddr,
                &mut length,
            )
        };
        if ok != 0 || i32::from(storage.ss_family) != libc::AF_INET6 {
            return None;
        }
        let addr = unsafe { &*(&storage as *const _ as *const libc::sockaddr_in6) };
        Some(Ipv6Addr::from(addr.sin6_addr.s6_addr))
    }

    fn sockaddr_ip(storage: &libc::sockaddr_storage) -> Option<IpAddr> {
        match i32::from(storage.ss_family) {
            libc::AF_INET => {
                let addr = unsafe { &*(storage as *const _ as *const libc::sockaddr_in) };
                Some(IpAddr::V4(Ipv4Addr::from(
                    addr.sin_addr.s_addr.to_ne_bytes(),
                )))
            }
            libc::AF_INET6 => {
                let addr = unsafe { &*(storage as *const _ as *const libc::sockaddr_in6) };
                Some(IpAddr::V6(Ipv6Addr::from(addr.sin6_addr.s6_addr)))
            }
            _ => None,
        }
    }

    fn extract_icmp(buf: &[u8], v6: bool) -> Option<&[u8]> {
        if buf.is_empty() {
            return None;
        }
        // A datagram ping socket returns the ICMP message without the IP header, but tolerate
        // a raw-style buffer too.
        if buf[0] >> 4 == 4 && !v6 {
            let ihl = usize::from(buf[0] & 0x0f) * 4;
            return buf.get(ihl..);
        }
        if buf[0] >> 4 == 6 && v6 {
            return buf.get(40..);
        }
        Some(buf)
    }

    #[allow(unsafe_code)]
    fn receive(socket: &IcmpSocket) -> Option<Reply> {
        let v6 = socket.v6;
        // Error queue first: time-exceeded and unreachable notices.
        let mut buf = [0u8; 1024];
        let mut control = [0u8; 512];
        let mut from: libc::sockaddr_storage = unsafe { zeroed() };
        let mut iov = libc::iovec {
            iov_base: buf.as_mut_ptr() as *mut libc::c_void,
            iov_len: buf.len(),
        };
        let mut msg: libc::msghdr = unsafe { zeroed() };
        msg.msg_name = &mut from as *mut _ as *mut libc::c_void;
        msg.msg_namelen = size_of::<libc::sockaddr_storage>() as libc::socklen_t;
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr() as *mut libc::c_void;
        msg.msg_controllen = control.len();
        let n =
            unsafe { libc::recvmsg(socket.fd, &mut msg, libc::MSG_ERRQUEUE | libc::MSG_DONTWAIT) };
        if n >= 0 {
            let len = n as usize;
            let icmp = extract_icmp(&buf[..len], v6);
            let seq = icmp.and_then(|bytes| {
                let expected = if v6 {
                    ICMPV6_ECHO_REQUEST
                } else {
                    ICMP_ECHO_REQUEST
                };
                (bytes.first().copied() == Some(expected) && bytes.len() >= 8)
                    .then(|| u16::from_be_bytes([bytes[6], bytes[7]]))
            });
            let mut error: Option<(ErrorKind, Option<IpAddr>)> = None;
            let mut offset = 0usize;
            let control_len = msg.msg_controllen as usize;
            let align = size_of::<usize>();
            while offset + size_of::<libc::cmsghdr>() <= control_len {
                let header = unsafe { &*(control.as_ptr().add(offset) as *const libc::cmsghdr) };
                let cmsg_len = header.cmsg_len;
                if cmsg_len < size_of::<libc::cmsghdr>() || offset + cmsg_len > control_len {
                    break;
                }
                let header_aligned = (size_of::<libc::cmsghdr>() + align - 1) & !(align - 1);
                let payload_offset = offset + header_aligned;
                let payload_len = cmsg_len.saturating_sub(header_aligned);
                let is_verr = if v6 {
                    header.cmsg_level == libc::IPPROTO_IPV6
                        && header.cmsg_type == libc::IPV6_RECVERR
                } else {
                    header.cmsg_level == libc::IPPROTO_IP && header.cmsg_type == libc::IP_RECVERR
                };
                if is_verr
                    && payload_len >= size_of::<SockExtendedErr>()
                    && payload_offset + size_of::<SockExtendedErr>() <= offset + cmsg_len
                {
                    let ee = unsafe {
                        &*(control.as_ptr().add(payload_offset) as *const SockExtendedErr)
                    };
                    let kind = if v6 {
                        match ee.ee_type {
                            ICMPV6_TIME_EXCEEDED => Some(ErrorKind::TimeExceeded),
                            ICMPV6_DEST_UNREACH => Some(ErrorKind::Unreachable(ee.ee_code)),
                            _ => None,
                        }
                    } else {
                        match ee.ee_type {
                            ICMP_TIME_EXCEEDED => Some(ErrorKind::TimeExceeded),
                            ICMP_DEST_UNREACH => Some(ErrorKind::Unreachable(ee.ee_code)),
                            _ => None,
                        }
                    };
                    let offender_offset = payload_offset + size_of::<SockExtendedErr>();
                    let cmsg_end = offset + cmsg_len;
                    let offender = if offender_offset + 2 <= cmsg_end {
                        let family = u16::from_ne_bytes(unsafe {
                            [
                                *control.as_ptr().add(offender_offset),
                                *control.as_ptr().add(offender_offset + 1),
                            ]
                        });
                        match i32::from(family) {
                            libc::AF_INET
                                if offender_offset + size_of::<libc::sockaddr_in>() <= cmsg_end =>
                            {
                                let addr = unsafe {
                                    &*(control.as_ptr().add(offender_offset)
                                        as *const libc::sockaddr_in)
                                };
                                Some(IpAddr::V4(Ipv4Addr::from(
                                    addr.sin_addr.s_addr.to_ne_bytes(),
                                )))
                            }
                            libc::AF_INET6
                                if offender_offset + size_of::<libc::sockaddr_in6>()
                                    <= cmsg_end =>
                            {
                                let addr = unsafe {
                                    &*(control.as_ptr().add(offender_offset)
                                        as *const libc::sockaddr_in6)
                                };
                                Some(IpAddr::V6(Ipv6Addr::from(addr.sin6_addr.s6_addr)))
                            }
                            _ => None,
                        }
                    } else {
                        None
                    };
                    if let Some(kind) = kind {
                        error = Some((kind, offender));
                    }
                }
                offset += (cmsg_len + align - 1) & !(align - 1);
            }
            if let Some((kind, offender)) = error {
                let from = offender.or_else(|| sockaddr_ip(&from))?;
                return Some(Reply::Error { seq, kind, from });
            }
        }
        // Normal receive: echo reply.
        let mut from: libc::sockaddr_storage = unsafe { zeroed() };
        let mut from_len = size_of::<libc::sockaddr_storage>() as libc::socklen_t;
        let n = unsafe {
            libc::recvfrom(
                socket.fd,
                buf.as_mut_ptr() as *mut libc::c_void,
                buf.len(),
                0,
                &mut from as *mut _ as *mut libc::sockaddr,
                &mut from_len,
            )
        };
        if n < 0 {
            return None;
        }
        let len = n as usize;
        let icmp = extract_icmp(&buf[..len], v6)?;
        let expected = if v6 {
            ICMPV6_ECHO_REPLY
        } else {
            ICMP_ECHO_REPLY
        };
        if icmp.len() < 8 || icmp[0] != expected {
            return None;
        }
        let seq = u16::from_be_bytes([icmp[6], icmp[7]]);
        let from = sockaddr_ip(&from)?;
        Some(Reply::Echo { seq, from })
    }

    pub fn probe(
        host: &str,
        address: IpAddr,
        options: &PathOptions,
    ) -> Result<PathReport, PathError> {
        let v6 = address.is_ipv6();
        let socket = open_socket(v6)?;
        let source_v6 = if v6 { socket_local_v6(socket.fd) } else { None };
        let probes = options.probes.max(1);
        let timeout = options.timeout.max(Duration::from_millis(10));
        let mut next_seq: u16 = 1;
        let mut hops = Vec::new();
        let mut destination_ttl = None;
        let mut destination_loss = None;

        for ttl in 1..=options.max_hops.max(1) {
            set_ttl(&socket, ttl).map_err(|e| PathError::Io(format!("setting TTL {ttl}: {e}")))?;
            let mut in_flight: Vec<(u16, Instant)> = Vec::new();
            for _ in 0..probes {
                let seq = next_seq.max(1);
                next_seq = next_seq.wrapping_add(1);
                if next_seq == 0 {
                    next_seq = 1;
                }
                send_probe(&socket, address, seq, source_v6)?;
                in_flight.push((seq, Instant::now()));
                thread::sleep(Duration::from_millis(5));
            }
            let deadline = Instant::now() + timeout;
            let mut results: Vec<(u16, IpAddr, f64, bool)> = Vec::new(); // seq, from, rtt, error
            let mut stop_after_hop = false;

            while Instant::now() < deadline && results.len() < in_flight.len() {
                let Some(reply) = receive(&socket) else {
                    thread::sleep(Duration::from_millis(1));
                    continue;
                };
                match reply {
                    Reply::Echo { seq, from } => {
                        if let Some((_, sent)) = in_flight.iter().find(|(s, _)| *s == seq)
                            && !results.iter().any(|(s, ..)| *s == seq)
                        {
                            let rtt = sent.elapsed().as_secs_f64() * 1000.0;
                            results.push((seq, from, rtt, false));
                        }
                    }
                    Reply::Error { seq, kind, from } => {
                        let seq = seq.or_else(|| {
                            in_flight
                                .iter()
                                .find(|(s, _)| !results.iter().any(|(r, ..)| r == s))
                                .map(|(s, _)| *s)
                        });
                        let Some(seq) = seq else { continue };
                        if results.iter().any(|(s, ..)| *s == seq) {
                            continue;
                        }
                        let Some((_, sent)) = in_flight.iter().find(|(s, _)| *s == seq) else {
                            continue;
                        };
                        let rtt = sent.elapsed().as_secs_f64() * 1000.0;
                        results.push((seq, from, rtt, true));
                        if matches!(kind, ErrorKind::Unreachable(_)) {
                            stop_after_hop = true;
                        }
                    }
                }
            }

            let received = results.len();
            let reached_destination = results.iter().any(|(_, from, _, is_error)| {
                !*is_error && from.to_canonical() == address.to_canonical()
            });
            let address_at_hop = if reached_destination {
                Some(address)
            } else {
                results.first().map(|(_, from, _, _)| *from)
            };
            let mut rtts: Vec<f64> = results.iter().map(|(_, _, rtt, _)| *rtt).collect();
            rtts.sort_by(|a, b| a.total_cmp(b));
            let loss_percent = if probes == 0 {
                100.0
            } else {
                (probes - received.min(probes)) as f64 * 100.0 / probes as f64
            };
            let best = rtts.first().copied();
            let worst = rtts.last().copied();
            let avg = (!rtts.is_empty()).then(|| rtts.iter().sum::<f64>() / rtts.len() as f64);
            let last = results.last().map(|(_, _, rtt, _)| *rtt);
            let mut notes = Vec::new();
            if stop_after_hop {
                notes.push("destination unreachable reported for this hop".into());
            }
            let hop = PathHop {
                ttl,
                address: address_at_hop,
                sent: probes,
                received: received.min(probes),
                loss_percent,
                best_ms: best,
                avg_ms: avg,
                worst_ms: worst,
                last_ms: last,
                reached_destination,
                notes,
            };
            hops.push(hop);
            if reached_destination {
                destination_ttl = Some(ttl);
                destination_loss = Some(loss_percent);
                break;
            }
            if stop_after_hop {
                break;
            }
        }
        let reached = destination_ttl.is_some();
        let explanation = explain_loss(&hops, destination_ttl, destination_loss);
        Ok(PathReport {
            host: host.to_string(),
            address,
            probes_per_hop: probes,
            timeout_ms: timeout.as_millis() as u64,
            max_hops: options.max_hops,
            hops,
            reached,
            destination_loss_percent: destination_loss,
            explanation,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hop(ttl: u8, received: usize, loss: f64) -> PathHop {
        PathHop {
            ttl,
            address: Some("10.0.0.1".parse().unwrap()),
            sent: 3,
            received,
            loss_percent: loss,
            ..PathHop::default()
        }
    }

    #[test]
    fn intermediate_loss_that_does_not_persist_is_explained_without_blaming_the_path() {
        let hops = vec![
            hop(1, 3, 0.0),
            hop(2, 1, 66.666),
            hop(3, 3, 0.0),
            PathHop {
                reached_destination: true,
                address: Some("203.0.113.10".parse().unwrap()),
                ..hop(4, 3, 0.0)
            },
        ];
        let notes = explain_loss(&hops, Some(4), Some(0.0));
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(notes[0].contains("Hop 2"));
        assert!(notes[0].contains("not path loss"));
        assert!(notes[1].contains("answered every probe"));
    }

    #[test]
    fn destination_loss_is_reported_as_such() {
        let hops = vec![PathHop {
            reached_destination: true,
            ..hop(8, 2, 33.3)
        }];
        let notes = explain_loss(&hops, Some(8), Some(33.3));
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("destination answered 67%"));
        assert!(explain_loss(&[hop(1, 3, 0.0)], None, None).is_empty());
    }

    #[test]
    fn resolves_literals_without_dns() {
        assert_eq!(
            resolve("127.0.0.1").unwrap(),
            "127.0.0.1".parse::<IpAddr>().unwrap()
        );
        assert_eq!(
            resolve("::ffff:127.0.0.1").unwrap(),
            "127.0.0.1".parse::<IpAddr>().unwrap()
        );
    }
}

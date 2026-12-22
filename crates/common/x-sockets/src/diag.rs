use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};

use netlink_packet_core::{
    NLM_F_DUMP, NLM_F_DUMP_INTR, NLM_F_REQUEST, NLMSG_DONE, NLMSG_ERROR, NLMSG_OVERRUN,
    NetlinkBuffer, NlasIterator, parse_i32, parse_u32, parse_u64,
};
use netlink_sys::{Socket, SocketAddr as NetlinkAddr, protocols::NETLINK_SOCK_DIAG};
use nix::sys::{socket, time::TimeVal};

const SOCK_DIAG_BY_FAMILY: u16 = 20;
const HEADER_LEN: usize = 16;
const INET_DIAG_INFO: u16 = 2;

/// Inode joins owners to a socket. The kernel cookie distinguishes reused inodes across dumps.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SocketId {
    pub inode: u32,
    pub cookie: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Transport {
    Tcp,
    Udp,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TcpCounters {
    pub received: Option<u64>,
    pub sent: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct InetSocket {
    pub id: SocketId,
    pub transport: Transport,
    /// Linux TCP state number as reported by sock_diag (also used for UDP).
    pub state: u8,
    pub local: SocketAddr,
    pub peer: Option<SocketAddr>,
    pub interface_index: u32,
    pub uid: u32,
    pub counters: TcpCounters,
}

#[derive(Clone, Debug)]
pub struct UnixSocket {
    pub id: SocketId,
    pub kind: u8,
    pub state: u8,
    /// Raw UNIX address, including a leading NUL for an abstract name.
    pub name: Option<Vec<u8>>,
    pub peer_inode: Option<u32>,
}

/// Dump named IPv4/IPv6 sockets in the current network namespace.
pub fn inet_sockets(transport: Transport) -> io::Result<Vec<InetSocket>> {
    let request = |family: i32| {
        // struct inet_diag_req_v2: family, protocol, extensions, states, sockid.
        let mut body = [0; 56];
        body[0] = family as u8;
        body[1] = match transport {
            Transport::Tcp => libc::IPPROTO_TCP as u8,
            Transport::Udp => libc::IPPROTO_UDP as u8,
        };
        if transport == Transport::Tcp {
            body[2] = 1 << (INET_DIAG_INFO - 1);
        }
        body[4..8].copy_from_slice(&u32::MAX.to_ne_bytes());
        body[48..56].fill(0xff); // INET_DIAG_NOCOOKIE
        dump(&body, |message| parse_inet(message, transport))
    };
    let mut sockets = request(libc::AF_INET)?;
    match request(libc::AF_INET6) {
        Ok(ipv6) => sockets.extend(ipv6),
        Err(e)
            if matches!(
                e.raw_os_error(),
                Some(libc::EAFNOSUPPORT | libc::EPROTONOSUPPORT)
            ) => {}
        Err(e) => return Err(e),
    }
    Ok(sockets)
}

/// Dump UNIX socket addresses and peer inodes in the current network namespace.
pub fn unix_sockets() -> io::Result<Vec<UnixSocket>> {
    // struct unix_diag_req, with UDIAG_SHOW_NAME | UDIAG_SHOW_PEER.
    let mut body = [0; 24];
    body[0] = libc::AF_UNIX as u8;
    body[4..8].copy_from_slice(&u32::MAX.to_ne_bytes());
    body[12..16].copy_from_slice(&5u32.to_ne_bytes());
    body[16..24].fill(0xff);
    dump(&body, parse_unix)
}

fn dump<T>(body: &[u8], parse: impl Fn(&[u8]) -> io::Result<T>) -> io::Result<Vec<T>> {
    // A dump interrupted by changes in the socket tables must be retried from the beginning.
    for _ in 0..2 {
        match dump_once(body, &parse) {
            Err(e)
                if e.kind() == io::ErrorKind::Interrupted
                    || e.raw_os_error() == Some(libc::ENOBUFS) => {}
            result => return result,
        }
    }
    dump_once(body, &parse)
}

fn dump_once<T>(body: &[u8], parse: &impl Fn(&[u8]) -> io::Result<T>) -> io::Result<Vec<T>> {
    let mut socket = Socket::new(NETLINK_SOCK_DIAG)?;
    let local = socket.bind_auto()?;
    let kernel = NetlinkAddr::new(0, 0);
    socket::setsockopt(
        &socket,
        socket::sockopt::ReceiveTimeout,
        &TimeVal::new(2, 0),
    )?;
    let mut request = vec![0; HEADER_LEN + body.len()];
    let length = request.len() as u32;
    let mut header = NetlinkBuffer::new(&mut request);
    header.set_length(length);
    header.set_flags(NLM_F_REQUEST | NLM_F_DUMP);
    header.set_message_type(SOCK_DIAG_BY_FAMILY);
    header.set_sequence_number(1);
    header.set_port_number(local.port_number());
    header.payload_mut().copy_from_slice(body);
    socket.send_to(&request, &kernel, 0)?;

    let mut entries = Vec::new();
    loop {
        let (packet, sender) = socket.recv_from_full()?;
        if sender != kernel {
            continue;
        }
        let mut rest = packet.as_slice();
        while !rest.is_empty() {
            let msg = NetlinkBuffer::new_checked(rest).map_err(invalid)?;
            let aligned_len = (msg.length() as usize).next_multiple_of(4);
            rest = rest
                .get(aligned_len..)
                .ok_or_else(|| invalid("netlink alignment"))?;
            if msg.sequence_number() != 1 {
                continue;
            }
            if msg.flags() & NLM_F_DUMP_INTR != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "socket table changed during dump",
                ));
            }
            match msg.message_type() {
                SOCK_DIAG_BY_FAMILY => entries.push(parse(msg.payload())?),
                NLMSG_OVERRUN => return Err(io::Error::from_raw_os_error(libc::ENOBUFS)),
                NLMSG_ERROR => check_status(msg.payload())?,
                NLMSG_DONE => {
                    if !msg.payload().is_empty() {
                        check_status(msg.payload())?;
                    }
                    return Ok(entries);
                }
                _ => {}
            }
        }
    }
}

fn check_status(payload: &[u8]) -> io::Result<()> {
    let status =
        parse_i32(payload.get(..4).ok_or_else(|| invalid("netlink status"))?).map_err(invalid)?;
    match status {
        0 => Ok(()),
        n if n < 0 => Err(io::Error::from_raw_os_error(n.saturating_neg())),
        _ => Err(invalid("unexpected netlink status")),
    }
}

fn parse_inet(message: &[u8], transport: Transport) -> io::Result<InetSocket> {
    let (header, attrs) = message
        .split_at_checked(72)
        .ok_or_else(|| invalid("short inet_diag_msg"))?;
    let interface_index = parse_u32(&header[40..44]).map_err(invalid)?;
    let address = |offset: usize, port: usize| -> io::Result<SocketAddr> {
        let port = u16::from_be_bytes(header[port..port + 2].try_into().unwrap());
        match i32::from(header[0]) {
            libc::AF_INET => {
                let octets: [u8; 4] = header[offset..offset + 4].try_into().unwrap();
                Ok(SocketAddrV4::new(Ipv4Addr::from(octets), port).into())
            }
            libc::AF_INET6 => {
                let octets: [u8; 16] = header[offset..offset + 16].try_into().unwrap();
                let ip = Ipv6Addr::from(octets);
                let scope = if ip.is_unicast_link_local() {
                    interface_index
                } else {
                    0
                };
                Ok(SocketAddrV6::new(ip, port, 0, scope).into())
            }
            _ => Err(invalid("unexpected inet_diag address family")),
        }
    };
    let peer = address(24, 6)?;
    let mut counters = TcpCounters::default();
    if transport == Transport::Tcp {
        for attr in NlasIterator::new(attrs) {
            let attr = attr.map_err(invalid)?;
            if attr.kind() == INET_DIAG_INFO {
                // tcp_info is append-only. Older kernels may end before either u64 field.
                let field = |offset| {
                    attr.value()
                        .get(offset..offset + 8)
                        .and_then(|b| parse_u64(b).ok())
                };
                counters.received = field(128); // tcpi_bytes_received
                counters.sent = field(200); // tcpi_bytes_sent
                break;
            }
        }
    }
    Ok(InetSocket {
        id: socket_id(header, 68, 44),
        transport,
        state: header[1],
        local: address(8, 4)?,
        peer: (peer.port() != 0 && !peer.ip().is_unspecified()).then_some(peer),
        interface_index,
        uid: parse_u32(&header[64..68]).map_err(invalid)?,
        counters,
    })
}

fn parse_unix(message: &[u8]) -> io::Result<UnixSocket> {
    let (header, attrs) = message
        .split_at_checked(16)
        .ok_or_else(|| invalid("short unix_diag_msg"))?;
    let mut entry = UnixSocket {
        id: socket_id(header, 4, 8),
        kind: header[1],
        state: header[2],
        name: None,
        peer_inode: None,
    };
    for attr in NlasIterator::new(attrs) {
        let attr = attr.map_err(invalid)?;
        match attr.kind() {
            0 => entry.name = Some(attr.value().to_vec()), // UNIX_DIAG_NAME
            2 => entry.peer_inode = Some(parse_u32(attr.value()).map_err(invalid)?), // UNIX_DIAG_PEER
            _ => {}
        }
    }
    Ok(entry)
}

fn socket_id(header: &[u8], inode: usize, cookie: usize) -> SocketId {
    let inode = u32::from_ne_bytes(header[inode..inode + 4].try_into().unwrap());
    let low = u32::from_ne_bytes(header[cookie..cookie + 4].try_into().unwrap());
    let high = u32::from_ne_bytes(header[cookie + 4..cookie + 8].try_into().unwrap());
    SocketId {
        inode,
        cookie: (u64::from(high) << 32) | u64::from(low),
    }
}

fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("sock_diag: {error}"))
}

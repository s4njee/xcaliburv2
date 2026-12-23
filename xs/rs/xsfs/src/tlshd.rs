//! A TLS handshake agent for the kernel's `net/handshake` upcall, enough for `xsfs.ko`.
//!
//! The kernel's TLS consumers (xsfs here; NFS and NVMe in the kernel) cannot run a
//! handshake themselves. They submit a connected socket, and the kernel announces it on the
//! `handshake` generic-netlink family's `tlshd` group. An agent then:
//!
//! 1. sends ACCEPT, and the kernel installs the socket in the agent as a descriptor, with
//!    the peer name to verify and the authentication mode;
//! 2. runs the TLS 1.3 handshake, here with rustls, verifying the server's certificate for
//!    that name and presenting its own client certificate;
//! 3. installs the session's keys and sequence numbers on the socket with kTLS;
//! 4. sends DONE with a status, and closes its descriptor.
//!
//! `tlshd` from ktls-utils is the general agent; this one does client-side x509 only.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, ConnectionTrafficSecrets};

const GENL_ID_CTRL: u16 = 0x10;
const CTRL_CMD_GETFAMILY: u8 = 3;
const CTRL_ATTR_FAMILY_ID: u16 = 1;
const CTRL_ATTR_FAMILY_NAME: u16 = 2;
const CTRL_ATTR_MCAST_GROUPS: u16 = 7;
const CTRL_ATTR_MCAST_GRP_NAME: u16 = 1;
const CTRL_ATTR_MCAST_GRP_ID: u16 = 2;
const NLM_F_REQUEST: u16 = 1;
const NLM_F_ACK: u16 = 4;
const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const NLA_TYPE_MASK: u16 = 0x3fff;
const SOL_NETLINK: libc::c_int = 270;
const NETLINK_ADD_MEMBERSHIP: libc::c_int = 1;

// include/uapi/linux/handshake.h
const HANDSHAKE_FAMILY: &str = "handshake";
const HANDSHAKE_GROUP: &str = "tlshd";
const HANDSHAKE_CMD_READY: u8 = 1;
const HANDSHAKE_CMD_ACCEPT: u8 = 2;
const HANDSHAKE_CMD_DONE: u8 = 3;
const HANDLER_CLASS_TLSHD: u32 = 1;
const A_ACCEPT_SOCKFD: u16 = 1;
const A_ACCEPT_HANDLER_CLASS: u16 = 2;
const A_ACCEPT_MESSAGE_TYPE: u16 = 3;
const A_ACCEPT_TIMEOUT: u16 = 4;
const A_ACCEPT_AUTH_MODE: u16 = 5;
const A_ACCEPT_PEERNAME: u16 = 8;
const A_DONE_STATUS: u16 = 1;
const A_DONE_SOCKFD: u16 = 2;
const MSG_TYPE_CLIENTHELLO: u32 = 1;
const AUTH_X509: u32 = 3;

// include/uapi/linux/tls.h
const SOL_TLS: libc::c_int = 282;
const TLS_TX: libc::c_int = 1;
const TLS_RX: libc::c_int = 2;
const TCP_ULP: libc::c_int = 31;
const TLS_1_3_VERSION: u16 = 0x0304;
const TLS_CIPHER_AES_GCM_128: u16 = 51;
const TLS_CIPHER_AES_GCM_256: u16 = 52;
const TLS_CIPHER_CHACHA20_POLY1305: u16 = 54;

fn cvt(ret: libc::c_int) -> io::Result<libc::c_int> {
    if ret < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(ret)
    }
}

fn setsockopt(fd: RawFd, level: libc::c_int, name: libc::c_int, value: &[u8]) -> io::Result<()> {
    cvt(unsafe { libc::setsockopt(fd, level, name, value.as_ptr().cast(), value.len() as libc::socklen_t) }).map(drop)
}

fn attr(buf: &mut Vec<u8>, kind: u16, data: &[u8]) {
    let len = 4 + data.len();
    buf.extend_from_slice(&(len as u16).to_ne_bytes());
    buf.extend_from_slice(&kind.to_ne_bytes());
    buf.extend_from_slice(data);
    buf.resize(buf.len() + (4 - len % 4) % 4, 0);
}

/// A message's attributes as (type, payload), in order.
fn attrs(mut buf: &[u8]) -> Vec<(u16, &[u8])> {
    let mut out = Vec::new();
    while buf.len() >= 4 {
        let len = u16::from_ne_bytes([buf[0], buf[1]]) as usize;
        let kind = u16::from_ne_bytes([buf[2], buf[3]]) & NLA_TYPE_MASK;
        if len < 4 || len > buf.len() {
            break;
        }
        out.push((kind, &buf[4..len]));
        buf = &buf[((len + 3) & !3).min(buf.len())..];
    }
    out
}

fn attr_u32(a: &[(u16, &[u8])], kind: u16) -> Option<u32> {
    a.iter().find(|(k, _)| *k == kind).and_then(|(_, v)| Some(u32::from_ne_bytes(v.get(..4)?.try_into().ok()?)))
}

fn attr_str(a: &[(u16, &[u8])], kind: u16) -> Option<String> {
    let (_, v) = a.iter().find(|(k, _)| *k == kind)?;
    let v = v.split(|&b| b == 0).next().unwrap_or(&[]);
    Some(String::from_utf8_lossy(v).into_owned())
}

/// One generic-netlink socket.
struct Genl {
    fd: OwnedFd,
    seq: u32,
}

impl Genl {
    fn open() -> io::Result<Genl> {
        let fd = cvt(unsafe { libc::socket(libc::AF_NETLINK, libc::SOCK_RAW | libc::SOCK_CLOEXEC, libc::NETLINK_GENERIC) })?;
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        addr.nl_family = libc::AF_NETLINK as libc::sa_family_t;
        cvt(unsafe {
            libc::bind(
                fd.as_raw_fd(),
                (&addr as *const libc::sockaddr_nl).cast(),
                std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
            )
        })?;
        Ok(Genl { fd, seq: 0 })
    }

    fn send(&mut self, family: u16, flags: u16, cmd: u8, payload: &[u8]) -> io::Result<u32> {
        self.seq += 1;
        let len = 16 + 4 + payload.len();
        let mut msg = Vec::with_capacity(len);
        msg.extend_from_slice(&(len as u32).to_ne_bytes());
        msg.extend_from_slice(&family.to_ne_bytes());
        msg.extend_from_slice(&flags.to_ne_bytes());
        msg.extend_from_slice(&self.seq.to_ne_bytes());
        msg.extend_from_slice(&0u32.to_ne_bytes());
        msg.extend_from_slice(&[cmd, 1, 0, 0]);
        msg.extend_from_slice(payload);
        let n = unsafe { libc::send(self.fd.as_raw_fd(), msg.as_ptr().cast(), msg.len(), 0) };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(self.seq)
    }

    /// The messages of one datagram: (type, seq, payload after the netlink header).
    fn recv(&self) -> io::Result<Vec<(u16, u32, Vec<u8>)>> {
        let mut buf = vec![0u8; 65536];
        let n = loop {
            let n = unsafe { libc::recv(self.fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), 0) };
            if n >= 0 {
                break n as usize;
            }
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::Interrupted {
                return Err(err);
            }
        };
        let mut out = Vec::new();
        let mut at = &buf[..n];
        while at.len() >= 16 {
            let len = u32::from_ne_bytes(at[0..4].try_into().unwrap()) as usize;
            if len < 16 || len > at.len() {
                break;
            }
            let kind = u16::from_ne_bytes([at[4], at[5]]);
            let seq = u32::from_ne_bytes(at[8..12].try_into().unwrap());
            out.push((kind, seq, at[16..len].to_vec()));
            at = &at[((len + 3) & !3).min(at.len())..];
        }
        Ok(out)
    }

    /// Sends a request and returns the attributes of its reply (empty for a bare ack).
    fn request(&mut self, family: u16, cmd: u8, payload: &[u8]) -> io::Result<Vec<u8>> {
        let seq = self.send(family, NLM_F_REQUEST | NLM_F_ACK, cmd, payload)?;
        let mut data = Vec::new();
        loop {
            for (kind, s, body) in self.recv()? {
                if s != seq {
                    continue;
                }
                match kind {
                    NLMSG_ERROR => {
                        let code = i32::from_ne_bytes(body.get(..4).unwrap_or(&[0; 4]).try_into().unwrap());
                        if code < 0 {
                            return Err(io::Error::from_raw_os_error(-code));
                        }
                        return Ok(data);
                    }
                    NLMSG_DONE => return Ok(data),
                    _ => data = body.get(4..).unwrap_or(&[]).to_vec(),
                }
            }
        }
    }
}

/// The `handshake` family's number and its `tlshd` group's.
fn resolve_family(g: &mut Genl) -> io::Result<(u16, u32)> {
    let mut payload = Vec::new();
    attr(&mut payload, CTRL_ATTR_FAMILY_NAME, format!("{HANDSHAKE_FAMILY}\0").as_bytes());
    let reply = g.request(GENL_ID_CTRL, CTRL_CMD_GETFAMILY, &payload).map_err(|e| {
        io::Error::new(e.kind(), format!("the kernel has no {HANDSHAKE_FAMILY} netlink family (CONFIG_NET_HANDSHAKE): {e}"))
    })?;
    let a = attrs(&reply);
    let family = a
        .iter()
        .find(|(k, _)| *k == CTRL_ATTR_FAMILY_ID)
        .and_then(|(_, v)| Some(u16::from_ne_bytes(v.get(..2)?.try_into().ok()?)))
        .ok_or_else(|| io::Error::other("GETFAMILY gave no family id"))?;
    let groups = a.iter().find(|(k, _)| *k == CTRL_ATTR_MCAST_GROUPS).map(|(_, v)| *v).unwrap_or(&[]);
    for (_, group) in attrs(groups) {
        let g = attrs(group);
        if attr_str(&g, CTRL_ATTR_MCAST_GRP_NAME).as_deref() == Some(HANDSHAKE_GROUP) {
            if let Some(id) = attr_u32(&g, CTRL_ATTR_MCAST_GRP_ID) {
                return Ok((family, id));
            }
        }
    }
    Err(io::Error::other("the handshake family has no tlshd group"))
}

/// The kTLS parameters for one direction, as `struct tls12_crypto_info_*` lays them out.
fn crypto_info(seq: u64, secrets: &ConnectionTrafficSecrets) -> io::Result<Vec<u8>> {
    let mut v = TLS_1_3_VERSION.to_ne_bytes().to_vec();
    match secrets {
        ConnectionTrafficSecrets::Aes128Gcm { key, iv } | ConnectionTrafficSecrets::Aes256Gcm { key, iv } => {
            let cipher = if key.as_ref().len() == 16 { TLS_CIPHER_AES_GCM_128 } else { TLS_CIPHER_AES_GCM_256 };
            v.extend_from_slice(&cipher.to_ne_bytes());
            v.extend_from_slice(&iv.as_ref()[4..]); // iv: the nonce's last 8 bytes
            v.extend_from_slice(key.as_ref());
            v.extend_from_slice(&iv.as_ref()[..4]); // salt: its first 4
        }
        ConnectionTrafficSecrets::Chacha20Poly1305 { key, iv } => {
            v.extend_from_slice(&TLS_CIPHER_CHACHA20_POLY1305.to_ne_bytes());
            v.extend_from_slice(iv.as_ref());
            v.extend_from_slice(key.as_ref());
        }
        _ => return Err(io::Error::other("a cipher suite kTLS does not take")),
    }
    v.extend_from_slice(&seq.to_be_bytes());
    Ok(v)
}

/// Runs the handshake on the kernel's socket and leaves it with kTLS in both directions.
fn handshake(sock: &std::net::TcpStream, peername: &str, timeout: Duration, cfg: &Arc<ClientConfig>) -> Result<(), i32> {
    let name = ServerName::try_from(peername.to_owned()).map_err(|_| libc::EINVAL)?;
    let mut conn = ClientConnection::new(cfg.clone(), name).map_err(|_| libc::EIO)?;
    let _ = sock.set_read_timeout(Some(timeout));
    let _ = sock.set_write_timeout(Some(timeout));
    let mut io = sock;
    while conn.is_handshaking() {
        if let Err(e) = conn.complete_io(&mut io) {
            eprintln!("xsfs-tlshd: handshake with {peername} failed: {e}");
            return Err(match e.get_ref().and_then(|inner| inner.downcast_ref::<rustls::Error>()) {
                Some(rustls::Error::InvalidCertificate(_)) | Some(rustls::Error::AlertReceived(_)) => libc::EACCES,
                _ if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut => libc::ETIMEDOUT,
                _ => libc::EIO,
            });
        }
    }
    while conn.wants_write() {
        conn.write_tls(&mut io).map_err(|_| libc::EIO)?;
    }
    // The kernel owns the socket from here: leave it without the agent's timeouts.
    let _ = sock.set_read_timeout(None);
    let _ = sock.set_write_timeout(None);
    let secrets = conn.dangerous_extract_secrets().map_err(|e| {
        eprintln!("xsfs-tlshd: cannot take the session keys: {e}");
        libc::EIO
    })?;
    let fd = sock.as_raw_fd();
    let install = || -> io::Result<()> {
        setsockopt(fd, libc::SOL_TCP, TCP_ULP, b"tls")?;
        setsockopt(fd, SOL_TLS, TLS_TX, &crypto_info(secrets.tx.0, &secrets.tx.1)?)?;
        setsockopt(fd, SOL_TLS, TLS_RX, &crypto_info(secrets.rx.0, &secrets.rx.1)?)
    };
    install().map_err(|e| {
        eprintln!("xsfs-tlshd: cannot install kTLS: {e}");
        e.raw_os_error().unwrap_or(libc::EIO)
    })
}

/// Takes one pending handshake request from the kernel, runs it, and reports the result.
fn serve_one(family: u16, cfg: &Arc<ClientConfig>) -> io::Result<()> {
    let mut g = Genl::open()?;
    let mut payload = Vec::new();
    attr(&mut payload, A_ACCEPT_HANDLER_CLASS, &HANDLER_CLASS_TLSHD.to_ne_bytes());
    let reply = match g.request(family, HANDSHAKE_CMD_ACCEPT, &payload) {
        Ok(reply) => reply,
        // Another agent took it, or the consumer cancelled it.
        Err(e) if e.raw_os_error() == Some(libc::ENOENT) => return Ok(()),
        Err(e) => return Err(e),
    };
    let a = attrs(&reply);
    let fd = attr_u32(&a, A_ACCEPT_SOCKFD).ok_or_else(|| io::Error::other("ACCEPT gave no socket"))? as RawFd;
    let sock = unsafe { std::net::TcpStream::from_raw_fd(fd) };
    let peername = attr_str(&a, A_ACCEPT_PEERNAME).unwrap_or_default();
    let timeout = Duration::from_millis(u64::from(attr_u32(&a, A_ACCEPT_TIMEOUT).filter(|&t| t > 0).unwrap_or(10_000)));
    let status = if attr_u32(&a, A_ACCEPT_MESSAGE_TYPE) != Some(MSG_TYPE_CLIENTHELLO)
        || attr_u32(&a, A_ACCEPT_AUTH_MODE) != Some(AUTH_X509)
    {
        eprintln!("xsfs-tlshd: only client x509 handshakes are supported");
        libc::EOPNOTSUPP
    } else if peername.is_empty() {
        eprintln!("xsfs-tlshd: refusing a handshake with no server name to verify");
        libc::EINVAL
    } else {
        match handshake(&sock, &peername, timeout, cfg) {
            Ok(()) => {
                eprintln!("xsfs-tlshd: TLS 1.3 session with {peername} handed to the kernel");
                0
            }
            Err(errno) => errno,
        }
    };
    let mut done = Vec::new();
    attr(&mut done, A_DONE_STATUS, &(status as u32).to_ne_bytes());
    attr(&mut done, A_DONE_SOCKFD, &fd.to_ne_bytes());
    g.request(family, HANDSHAKE_CMD_DONE, &done)?;
    drop(sock);
    Ok(())
}

/// Joins the kernel's handshake group and serves requests until an error.
/// `ready` is called once the agent is listening.
pub fn run(cfg: Arc<ClientConfig>, ready: impl FnOnce()) -> io::Result<()> {
    let mut listen = Genl::open()?;
    let (family, group) = resolve_family(&mut listen)?;
    setsockopt(listen.fd.as_raw_fd(), SOL_NETLINK, NETLINK_ADD_MEMBERSHIP, &group.to_ne_bytes())?;
    ready();
    loop {
        for (kind, _, body) in listen.recv()? {
            if kind == family && body.first() == Some(&HANDSHAKE_CMD_READY) {
                let cfg = cfg.clone();
                std::thread::spawn(move || {
                    if let Err(e) = serve_one(family, &cfg) {
                        eprintln!("xsfs-tlshd: {e}");
                    }
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attributes_round_trip_with_padding() {
        let mut buf = Vec::new();
        attr(&mut buf, 8, b"nas\0");
        attr(&mut buf, 1, &7u32.to_ne_bytes());
        attr(&mut buf, 3, b"x");
        assert_eq!(buf.len(), 8 + 8 + 8);
        let a = attrs(&buf);
        assert_eq!(attr_str(&a, 8).as_deref(), Some("nas"));
        assert_eq!(attr_u32(&a, 1), Some(7));
        assert_eq!(a[2], (3, &b"x"[..]));
    }

    #[test]
    fn ktls_parameters_follow_the_kernel_layout() {
        // rustls builds keys of its longest length only, so this is AES-256-GCM.
        let key: [u8; 32] = std::array::from_fn(|i| i as u8);
        let iv: [u8; 12] = std::array::from_fn(|i| 0xA0 + i as u8);
        let info = crypto_info(0x0102, &ConnectionTrafficSecrets::Aes256Gcm { key: key.into(), iv: iv.into() }).unwrap();
        assert_eq!(info.len(), 4 + 8 + 32 + 4 + 8); // tls12_crypto_info_aes_gcm_256
        assert_eq!(&info[..4], &[0x04, 0x03, 52, 0]);
        assert_eq!(&info[4..12], &iv[4..]);
        assert_eq!(&info[12..44], &key);
        assert_eq!(&info[44..48], &iv[..4]);
        assert_eq!(&info[48..], &[0, 0, 0, 0, 0, 0, 1, 2]);
    }
}

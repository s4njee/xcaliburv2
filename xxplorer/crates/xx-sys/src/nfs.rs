//! What an NFS server exports, asked directly (share backlog N2/N6): the portmapper's port for
//! the MOUNT service, then MOUNT's EXPORT call, as `showmount -e` does, over TCP with a
//! deadline. GVfs answers every failed NFS mount with "Mount point does not exist", so asking
//! first is also how Connect to Server tells "no server there", "not responding" and "not
//! exported" apart.
//!
//! ONC RPC (RFC 5531) with AUTH_NONE, record marking over TCP; the portmapper is version 2
//! (RFC 1833), MOUNT version 3 (RFC 1813 appendix I).

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

const PORTMAP: u32 = 100_000;
const PORTMAP_PORT: u16 = 111;
const PMAPPROC_GETPORT: u32 = 3;
const MOUNT: u32 = 100_005;
const MOUNTPROC3_MNT: u32 = 1;
const MOUNTPROC3_UMNT: u32 = 3;
const MOUNTPROC3_EXPORT: u32 = 5;
const IPPROTO_TCP: u32 = 6;
/// Replies are small; a server answering with more than this is not one to trust.
const MAX_REPLY: usize = 4 << 20;

/// One exported folder and the clients the server names for it (hosts, netgroups, networks;
/// empty means everyone).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Export {
    pub path: Vec<u8>,
    pub groups: Vec<String>,
}

/// Why the export list couldn't be read, worded for people by [`std::fmt::Display`].
#[derive(Debug)]
pub enum Error {
    /// The name doesn't resolve.
    UnknownHost(String),
    /// Nothing listens on the portmapper's port.
    Refused(String),
    /// No answer before the deadline (a firewall that drops, or a server that is down).
    NotResponding(String),
    /// The portmapper answers but no MOUNT service is registered (an NFSv4-only server).
    NoMountService(String),
    /// The server answered something this client doesn't understand.
    Protocol(String, String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::UnknownHost(host) => write!(f, "Can't find a server called “{host}”"),
            Error::Refused(host) => write!(f, "No NFS server answers on “{host}”"),
            Error::NotResponding(host) => write!(f, "“{host}” isn't responding"),
            Error::NoMountService(host) => write!(
                f,
                "“{host}” doesn't offer NFS version 3, the only version xxplorer can mount \
                 without the fast mount"
            ),
            Error::Protocol(host, what) => {
                write!(f, "“{host}” gave an answer that isn't NFS ({what})")
            }
        }
    }
}

impl std::error::Error for Error {}

/// The exports of `host` (a name, an IPv4 address or an IPv6 address without brackets),
/// asking its portmapper on port 111. Gives up after `deadline` in all.
pub fn exports(host: &str, deadline: Duration) -> Result<Vec<Export>, Error> {
    let started = Instant::now();
    let addresses: Vec<SocketAddr> = (host, PORTMAP_PORT)
        .to_socket_addrs()
        .map_err(|_| Error::UnknownHost(host.to_owned()))?
        .collect();
    if addresses.is_empty() {
        return Err(Error::UnknownHost(host.to_owned()));
    }
    let mut last = None;
    for address in addresses {
        let left = deadline.saturating_sub(started.elapsed());
        if left.is_zero() {
            break;
        }
        match exports_at(host, address, left) {
            Ok(list) => return Ok(list),
            // Another address of the same name may answer (IPv6 first, then IPv4).
            Err(error @ (Error::Refused(_) | Error::NotResponding(_))) => last = Some(error),
            Err(error) => return Err(error),
        }
    }
    Err(last.unwrap_or_else(|| Error::NotResponding(host.to_owned())))
}

/// [`exports`] with the portmapper at `portmapper`; `host` names the server in errors.
pub fn exports_at(
    host: &str,
    portmapper: SocketAddr,
    deadline: Duration,
) -> Result<Vec<Export>, Error> {
    let started = Instant::now();
    let left = || deadline.saturating_sub(started.elapsed());
    let mount = mount_service(host, portmapper, left())?;
    let reply = call(host, mount, MOUNT, 3, MOUNTPROC3_EXPORT, &[], left())?;
    parse_exports(&reply)
        .ok_or_else(|| Error::Protocol(host.to_owned(), "an export list that doesn't parse".into()))
}

/// What a server answers when asked for an exported folder, as a mount asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MountAnswer {
    Granted,
    /// MOUNT's status: 13 (access) when the export's hosts leave this computer out, or when it
    /// is `secure` and the asking port isn't a privileged one.
    Refused(u32),
}

/// Whether `host` would let this computer mount `path`, asked from an ordinary port: what a
/// macOS user's NFS mount does, so a refusal comes back in milliseconds rather than after
/// minutes of the mount retrying. A granted folder is released again at once.
pub fn would_mount(host: &str, path: &[u8], deadline: Duration) -> Result<MountAnswer, Error> {
    let started = Instant::now();
    let left = || deadline.saturating_sub(started.elapsed());
    let portmapper = (host, PORTMAP_PORT)
        .to_socket_addrs()
        .map_err(|_| Error::UnknownHost(host.to_owned()))?
        .next()
        .ok_or_else(|| Error::UnknownHost(host.to_owned()))?;
    would_mount_at(host, portmapper, path, left())
}

/// [`would_mount`] with the portmapper at `portmapper`.
pub fn would_mount_at(
    host: &str,
    portmapper: SocketAddr,
    path: &[u8],
    deadline: Duration,
) -> Result<MountAnswer, Error> {
    let started = Instant::now();
    let left = || deadline.saturating_sub(started.elapsed());
    let mount = mount_service(host, portmapper, left())?;
    let mut dirpath = Vec::new();
    put_opaque(&mut dirpath, path);
    let reply = call(host, mount, MOUNT, 3, MOUNTPROC3_MNT, &dirpath, left())?;
    let status = Reader::new(&reply)
        .u32()
        .ok_or_else(|| Error::Protocol(host.to_owned(), "a short MOUNT reply".into()))?;
    if status != 0 {
        return Ok(MountAnswer::Refused(status));
    }
    // Only a courtesy: the server's list of who has what mounted.
    let _ = call(host, mount, MOUNT, 3, MOUNTPROC3_UMNT, &dirpath, left());
    Ok(MountAnswer::Granted)
}

/// The address of `host`'s MOUNT service (version 3, TCP), from its portmapper.
fn mount_service(
    host: &str,
    portmapper: SocketAddr,
    deadline: Duration,
) -> Result<SocketAddr, Error> {
    let started = Instant::now();
    let left = || deadline.saturating_sub(started.elapsed());
    let mut getport = Vec::new();
    for word in [MOUNT, 3, IPPROTO_TCP, 0] {
        put_u32(&mut getport, word);
    }
    let reply = call(
        host,
        portmapper,
        PORTMAP,
        2,
        PMAPPROC_GETPORT,
        &getport,
        left(),
    )?;
    let port = Reader::new(&reply)
        .u32()
        .ok_or_else(|| Error::Protocol(host.to_owned(), "a short portmapper reply".into()))?;
    let port = u16::try_from(port)
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| Error::NoMountService(host.to_owned()))?;
    Ok(SocketAddr::new(portmapper.ip(), port))
}

/// The export holding `path` (bytes, absolute): the longest whose path is `path` or a folder
/// above it, as the server's MOUNT matches.
pub fn export_for<'a>(exports: &'a [Export], path: &[u8]) -> Option<&'a Export> {
    exports
        .iter()
        .filter(|export| {
            let base = trim_slashes(&export.path);
            let path = trim_slashes(path);
            base.is_empty()
                || path == base
                || (path.starts_with(base) && path.get(base.len()) == Some(&b'/'))
        })
        .max_by_key(|export| trim_slashes(&export.path).len())
}

fn trim_slashes(path: &[u8]) -> &[u8] {
    let path = path.strip_suffix(b"/").unwrap_or(path);
    path.strip_prefix(b"/").unwrap_or(path)
}

/// One RPC call on a fresh connection; the accepted reply's results.
fn call(
    host: &str,
    address: SocketAddr,
    program: u32,
    version: u32,
    procedure: u32,
    arguments: &[u8],
    deadline: Duration,
) -> Result<Vec<u8>, Error> {
    let not_responding = || Error::NotResponding(host.to_owned());
    if deadline.is_zero() {
        return Err(not_responding());
    }
    let started = Instant::now();
    let mut stream = TcpStream::connect_timeout(&address, deadline).map_err(|error| {
        if error.kind() == io::ErrorKind::ConnectionRefused {
            Error::Refused(host.to_owned())
        } else {
            not_responding()
        }
    })?;
    let io_error = |error: io::Error| match error.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => not_responding(),
        io::ErrorKind::ConnectionRefused => Error::Refused(host.to_owned()),
        _ => Error::Protocol(host.to_owned(), error.to_string()),
    };
    let xid = std::process::id() ^ started.elapsed().subsec_nanos() ^ procedure;
    let message = call_message(xid, program, version, procedure, arguments);
    stream
        .set_write_timeout(Some(
            deadline.saturating_sub(started.elapsed()).max(MIN_WAIT),
        ))
        .map_err(io_error)?;
    stream.write_all(&message).map_err(io_error)?;
    let mut reply = Vec::new();
    loop {
        let left = deadline.saturating_sub(started.elapsed());
        if left.is_zero() {
            return Err(not_responding());
        }
        stream.set_read_timeout(Some(left)).map_err(io_error)?;
        let mut header = [0; 4];
        stream.read_exact(&mut header).map_err(io_error)?;
        let header = u32::from_be_bytes(header);
        let length = (header & 0x7fff_ffff) as usize;
        if reply.len() + length > MAX_REPLY {
            return Err(Error::Protocol(
                host.to_owned(),
                "a reply that is too long".into(),
            ));
        }
        let start = reply.len();
        reply.resize(start + length, 0);
        stream.read_exact(&mut reply[start..]).map_err(io_error)?;
        if header & 0x8000_0000 != 0 {
            break;
        }
    }
    accepted_results(xid, &reply)
        .map(<[u8]>::to_vec)
        .map_err(|what| Error::Protocol(host.to_owned(), what.into()))
}

/// A socket timeout of zero means "none"; never ask for that.
const MIN_WAIT: Duration = Duration::from_millis(1);

/// A CALL with AUTH_NONE, framed as one last fragment.
fn call_message(xid: u32, program: u32, version: u32, procedure: u32, arguments: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(40 + arguments.len());
    // xid, CALL, RPC version 2, program, version, procedure, then credential and verifier
    // (AUTH_NONE with no body).
    for word in [xid, 0, 2, program, version, procedure, 0, 0, 0, 0] {
        put_u32(&mut body, word);
    }
    body.extend_from_slice(arguments);
    let mut message = Vec::with_capacity(4 + body.len());
    put_u32(&mut message, 0x8000_0000 | body.len() as u32);
    message.extend_from_slice(&body);
    message
}

/// The results of a REPLY to `xid` that was accepted and succeeded.
fn accepted_results(xid: u32, reply: &[u8]) -> Result<&[u8], &'static str> {
    let mut r = Reader::new(reply);
    let short = "a short reply";
    if r.u32().ok_or(short)? != xid {
        return Err("a reply to another call");
    }
    if r.u32().ok_or(short)? != 1 {
        return Err("not a reply");
    }
    if r.u32().ok_or(short)? != 0 {
        return Err("the call was refused");
    }
    // The verifier: flavour, then opaque bytes.
    r.u32().ok_or(short)?;
    r.opaque().ok_or(short)?;
    match r.u32().ok_or(short)? {
        0 => Ok(r.rest()),
        1 | 2 => Err("the program isn't offered"),
        3 => Err("the procedure isn't offered"),
        _ => Err("the call failed"),
    }
}

/// MOUNT's `exports`: a list of (path, list of group names).
fn parse_exports(results: &[u8]) -> Option<Vec<Export>> {
    let mut r = Reader::new(results);
    let mut exports = Vec::new();
    while r.u32()? == 1 {
        let path = r.opaque()?.to_vec();
        let mut groups = Vec::new();
        while r.u32()? == 1 {
            groups.push(String::from_utf8_lossy(r.opaque()?).into_owned());
        }
        exports.push(Export { path, groups });
        if exports.len() > 10_000 {
            return None;
        }
    }
    Some(exports)
}

fn put_opaque(out: &mut Vec<u8>, data: &[u8]) {
    put_u32(out, data.len() as u32);
    out.extend_from_slice(data);
    out.resize(out.len().next_multiple_of(4), 0);
}

fn put_u32(out: &mut Vec<u8>, word: u32) {
    out.extend_from_slice(&word.to_be_bytes());
}

/// XDR, big-endian words; opaque data is padded to four bytes.
struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes }
    }

    fn u32(&mut self) -> Option<u32> {
        let (word, rest) = self.bytes.split_first_chunk::<4>()?;
        self.bytes = rest;
        Some(u32::from_be_bytes(*word))
    }

    fn opaque(&mut self) -> Option<&'a [u8]> {
        let length = self.u32()? as usize;
        let padded = length.checked_add(3)? & !3;
        if padded > self.bytes.len() {
            return None;
        }
        let data = &self.bytes[..length];
        self.bytes = &self.bytes[padded..];
        Some(data)
    }

    fn rest(&self) -> &'a [u8] {
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn opaque(out: &mut Vec<u8>, data: &[u8]) {
        put_u32(out, data.len() as u32);
        out.extend_from_slice(data);
        out.resize(out.len().next_multiple_of(4), 0);
    }

    fn export_list(exports: &[(&[u8], &[&str])]) -> Vec<u8> {
        let mut out = Vec::new();
        for (path, groups) in exports {
            put_u32(&mut out, 1);
            opaque(&mut out, path);
            for group in *groups {
                put_u32(&mut out, 1);
                opaque(&mut out, group.as_bytes());
            }
            put_u32(&mut out, 0);
        }
        put_u32(&mut out, 0);
        out
    }

    /// A reply to `xid`: accepted, a verifier with a body, then `results`.
    fn reply(xid: u32, accept: u32, results: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for word in [xid, 1, 0, 1] {
            put_u32(&mut out, word);
        }
        opaque(&mut out, b"verf");
        put_u32(&mut out, accept);
        out.extend_from_slice(results);
        out
    }

    /// Makes a reply from (program, procedure, xid).
    type Answer = Box<dyn FnOnce(u32, u32, u32) -> Vec<u8> + Send>;

    /// Serve one connection per entry of `answers`: read a call, answer with what the closure
    /// makes of (program, procedure, xid), split into `fragments` record fragments.
    fn serve(answers: Vec<Answer>, fragments: usize) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for answer in answers {
                let (mut stream, _) = listener.accept().unwrap();
                let mut header = [0; 4];
                stream.read_exact(&mut header).unwrap();
                let mut call = vec![0; (u32::from_be_bytes(header) & 0x7fff_ffff) as usize];
                stream.read_exact(&mut call).unwrap();
                let mut r = Reader::new(&call);
                let xid = r.u32().unwrap();
                assert_eq!(r.u32(), Some(0), "a CALL");
                assert_eq!(r.u32(), Some(2), "RPC version 2");
                let program = r.u32().unwrap();
                let _version = r.u32().unwrap();
                let procedure = r.u32().unwrap();
                let body = answer(program, procedure, xid);
                let size = body.len().div_ceil(fragments).max(1);
                let chunks: Vec<_> = body.chunks(size).collect();
                for (i, chunk) in chunks.iter().enumerate() {
                    let last = if i + 1 == chunks.len() {
                        0x8000_0000
                    } else {
                        0
                    };
                    stream
                        .write_all(&(last | chunk.len() as u32).to_be_bytes())
                        .unwrap();
                    stream.write_all(chunk).unwrap();
                }
            }
        });
        address
    }

    /// The portmapper and MOUNT on one port, as small servers do.
    fn nfs_server(exports: Vec<u8>, fragments: usize) -> SocketAddr {
        let port = std::sync::Arc::new(std::sync::Mutex::new(0u16));
        let at = port.clone();
        let address = serve(
            vec![
                Box::new(move |program, procedure, xid| {
                    assert_eq!((program, procedure), (PORTMAP, PMAPPROC_GETPORT));
                    let mut out = Vec::new();
                    put_u32(&mut out, u32::from(*at.lock().unwrap()));
                    reply(xid, 0, &out)
                }),
                Box::new(move |program, procedure, xid| {
                    assert_eq!((program, procedure), (MOUNT, MOUNTPROC3_EXPORT));
                    reply(xid, 0, &exports)
                }),
            ],
            fragments,
        );
        *port.lock().unwrap() = address.port();
        address
    }

    #[test]
    fn a_mount_is_asked_for_and_released_or_refused() {
        for (status, expected) in [(0, MountAnswer::Granted), (13, MountAnswer::Refused(13))] {
            let port = std::sync::Arc::new(std::sync::Mutex::new(0u16));
            let at = port.clone();
            let released = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let told = released.clone();
            let mut answers: Vec<Answer> = vec![
                Box::new(move |program, procedure, xid| {
                    assert_eq!((program, procedure), (PORTMAP, PMAPPROC_GETPORT));
                    let mut out = Vec::new();
                    put_u32(&mut out, u32::from(*at.lock().unwrap()));
                    reply(xid, 0, &out)
                }),
                Box::new(move |program, procedure, xid| {
                    assert_eq!((program, procedure), (MOUNT, MOUNTPROC3_MNT));
                    let mut out = Vec::new();
                    put_u32(&mut out, status);
                    if status == 0 {
                        opaque(&mut out, b"handle");
                        put_u32(&mut out, 1);
                        put_u32(&mut out, 1);
                    }
                    reply(xid, 0, &out)
                }),
            ];
            if status == 0 {
                answers.push(Box::new(move |program, procedure, xid| {
                    assert_eq!((program, procedure), (MOUNT, MOUNTPROC3_UMNT));
                    told.store(true, std::sync::atomic::Ordering::SeqCst);
                    reply(xid, 0, &[])
                }));
            }
            let address = serve(answers, 1);
            *port.lock().unwrap() = address.port();
            let answer = would_mount_at("nas", address, b"/srv/media", Duration::from_secs(5));
            assert_eq!(answer.unwrap(), expected);
            assert_eq!(
                released.load(std::sync::atomic::Ordering::SeqCst),
                status == 0
            );
        }
    }

    #[test]
    fn lists_exports_with_their_groups() {
        let list = export_list(&[
            (b"/srv/media", &["192.168.1.0/24", "@family"]),
            (b"/srv/backup \xff", &[]),
        ]);
        for fragments in [1, 3] {
            let at = nfs_server(list.clone(), fragments);
            let exports = exports_at("nas", at, Duration::from_secs(5)).unwrap();
            assert_eq!(
                exports,
                vec![
                    Export {
                        path: b"/srv/media".to_vec(),
                        groups: vec!["192.168.1.0/24".into(), "@family".into()],
                    },
                    Export {
                        path: b"/srv/backup \xff".to_vec(),
                        groups: vec![],
                    },
                ]
            );
        }
    }

    #[test]
    fn no_mount_service_means_no_nfs3() {
        let at = serve(
            vec![Box::new(|_, _, xid| {
                let mut out = Vec::new();
                put_u32(&mut out, 0);
                reply(xid, 0, &out)
            })],
            1,
        );
        let error = exports_at("nas", at, Duration::from_secs(5)).unwrap_err();
        assert!(matches!(error, Error::NoMountService(_)), "{error}");
        assert!(error.to_string().contains("version 3"), "{error}");
    }

    #[test]
    fn a_refused_call_and_a_stranger_are_protocol_errors() {
        let at = serve(vec![Box::new(|_, _, xid| reply(xid, 1, &[]))], 1);
        let error = exports_at("nas", at, Duration::from_secs(5)).unwrap_err();
        assert!(error.to_string().contains("isn't offered"), "{error}");
        let at = serve(vec![Box::new(|_, _, xid| reply(xid ^ 1, 0, &[]))], 1);
        let error = exports_at("nas", at, Duration::from_secs(5)).unwrap_err();
        assert!(error.to_string().contains("another call"), "{error}");
    }

    #[test]
    fn nobody_listening_is_refused() {
        let free = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let error = exports_at("nas", free, Duration::from_secs(5)).unwrap_err();
        assert!(matches!(error, Error::Refused(_)), "{error}");
        assert_eq!(error.to_string(), "No NFS server answers on “nas”");
    }

    #[test]
    fn a_silent_server_runs_out_the_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = listener.local_addr().unwrap();
        let started = Instant::now();
        let error = exports_at("nas", at, Duration::from_millis(300)).unwrap_err();
        assert!(matches!(error, Error::NotResponding(_)), "{error}");
        assert!(started.elapsed() < Duration::from_secs(3));
        drop(listener);
    }

    #[test]
    fn unknown_names_say_so() {
        let error = exports("no-such-host.invalid", Duration::from_secs(5)).unwrap_err();
        assert!(matches!(error, Error::UnknownHost(_)), "{error}");
    }

    #[test]
    fn the_longest_export_holds_a_path() {
        let export = |path: &[u8]| Export {
            path: path.to_vec(),
            groups: vec![],
        };
        let list = [export(b"/mnt"), export(b"/mnt/raid6/"), export(b"/srv")];
        let found = |path: &[u8]| export_for(&list, path).map(|e| e.path.clone());
        assert_eq!(found(b"/mnt/raid6/temp"), Some(b"/mnt/raid6/".to_vec()));
        assert_eq!(found(b"/mnt/raid6"), Some(b"/mnt/raid6/".to_vec()));
        assert_eq!(found(b"/mnt/raid60"), Some(b"/mnt".to_vec()));
        assert_eq!(found(b"/srvx"), None);
        assert_eq!(found(b"/"), None);
        let root = [export(b"/")];
        assert_eq!(
            export_for(&root, b"/anything").map(|e| &e.path[..]),
            Some(&b"/"[..])
        );
    }

    #[test]
    fn truncated_lists_dont_parse() {
        let list = export_list(&[(b"/srv", &["a"])]);
        for cut in 0..list.len() {
            assert_eq!(parse_exports(&list[..cut]), None, "cut at {cut}");
        }
        assert_eq!(parse_exports(&list).map(|l| l.len()), Some(1));
    }
}

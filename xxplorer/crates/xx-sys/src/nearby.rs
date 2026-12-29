//! Computers nearby, as Finder's Network shows them (MAC-N2): every machine that advertises
//! file sharing over Bonjour (SMB, `_smb._tcp`, or AFP, `_afpovertcp._tcp`) or screen sharing
//! (`_rfb._tcp`, MAC-N6), named as it names itself, with the kind of machine its
//! `_device-info._tcp` record gives (a Mac laptop, another Mac, or a server). Machines that take
//! an SSH sign-in (SFTP, `_sftp-ssh._tcp`, or xs, `_xs._tcp`) are kept too, for Connect via SFTP.
//!
//! [`Neighbourhood`] keeps what Bonjour said and is the same everywhere; on a Mac, [`watch`]
//! feeds it from `dns_sd` (mDNSResponder) on a thread of its own. On Linux (share backlog N13)
//! it is fed from Avahi (SMB and NFS, `_nfs._tcp`) and from WS-Discovery, which is how Windows
//! machines announce themselves; there a machine is listed once its address is resolved, as
//! Linux can't open a Bonjour service name as a host. Windows is fed from its own DNS service (SMB,
//! NFS, SFTP and xs) in the same way, without WS-Discovery.

use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The kind of machine, for its icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Laptop,
    Desktop,
    Server,
}

/// What a machine offers, each through a Bonjour service type of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Service {
    Smb,
    Afp,
    /// Screen Sharing (VNC).
    Screen,
    /// NFS exports (Linux).
    Nfs,
    /// SFTP over SSH: a Mac with Remote Login, or a server that says so.
    Sftp,
    /// xs through SSH, at SSH's port (`xs/scripts/avahi-xs.service`).
    Xs,
    /// `xs-helper serve`. The port is that server's own; xxplorer goes through SSH.
    XsHelper,
}

impl Service {
    pub const ALL: [Service; 6] = [
        Service::Smb,
        Service::Afp,
        Service::Screen,
        Service::Sftp,
        Service::Xs,
        Service::XsHelper,
    ];
    /// The ones reached through SSH, the ones that give SSH's port first.
    pub const ALL_SSH: [Service; 3] = [Service::Xs, Service::Sftp, Service::XsHelper];
    /// The ones that share files, in the order Connect to Server prefers them.
    pub const ALL_FILES: [Service; 3] = [Service::Smb, Service::Afp, Service::Nfs];

    /// Its Bonjour service type.
    pub fn kind(self) -> &'static str {
        match self {
            Service::Smb => "_smb._tcp",
            Service::Afp => "_afpovertcp._tcp",
            Service::Screen => "_rfb._tcp",
            Service::Nfs => "_nfs._tcp",
            Service::Sftp => "_sftp-ssh._tcp",
            Service::Xs => "_xs._tcp",
            Service::XsHelper => "_xs._udp",
        }
    }

    fn scheme(self) -> &'static str {
        match self {
            Service::Smb => "smb",
            Service::Afp => "afp",
            Service::Screen => "vnc",
            Service::Nfs => "nfs",
            Service::Sftp => "sftp",
            Service::Xs | Service::XsHelper => "xs",
        }
    }

    /// The port a server uses unless it says otherwise.
    pub fn default_port(self) -> u16 {
        match self {
            Service::Smb => 445,
            Service::Afp => 548,
            Service::Screen => 5900,
            Service::Nfs => 2049,
            Service::Sftp | Service::Xs | Service::XsHelper => 22,
        }
    }
}

/// One computer nearby.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Computer {
    /// As it names itself: "Sam's MacBook Pro", "FREYA".
    pub name: String,
    pub kind: Kind,
    /// What Connect to Server opens when it shares files: SMB if it offers it, else AFP, by
    /// its Bonjour name (`smb://FREYA._smb._tcp.local`) as Finder mounts it, so it keeps
    /// working when the machine's address changes. `None` for a Mac that shares only its screen.
    pub address: Option<String>,
    /// It shares its screen.
    pub screen: bool,
    /// It offers SFTP or xs.
    pub remote: Option<Remote>,
}

impl Computer {
    /// Whether it belongs under Network: it shares files or its screen.
    pub fn shares(&self) -> bool {
        self.address.is_some() || self.screen
    }
}

/// How a computer nearby is reached through SSH.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    /// It announces xs.
    pub xs: bool,
    /// The announcement that says where it is.
    pub through: Service,
    /// Where it is, once resolved (Linux and Windows); [`remote_address`] finds it otherwise.
    pub address: Option<String>,
}

/// `host` as `xs://` or `sftp://`, for Connect via SFTP. Anyone on the network can announce
/// anything, so a name that isn't a plain host is refused.
fn ssh_address(xs: bool, host: &str, port: u16) -> Option<String> {
    let service = if xs { Service::Xs } else { Service::Sftp };
    plain_host(host).then(|| resolved_address(service, host, port, None))
}

fn plain_host(host: &str) -> bool {
    let host = host.trim_end_matches('.');
    !host.is_empty()
        && !host.starts_with('-')
        && (host.bytes()).all(|b| b.is_ascii_alphanumeric() || b"._-:".contains(&b))
}

/// The host of a computer that only `xs-helper` announces: its own name, `freya.local`, if this
/// computer can look that up. What the announcement gives (`xs-1a2b3c.local`) lasts only as long
/// as the server runs, and isn't the name whose SSH key is known.
fn xs_host(name: &str, announced: &str) -> String {
    use std::net::ToSocketAddrs;
    let own = format!("{name}.local");
    let known = ssh_address(true, &own, 0).is_some()
        && (own.as_str(), 22)
            .to_socket_addrs()
            .is_ok_and(|mut at| at.next().is_some());
    if known { own } else { announced.to_owned() }
}

/// The address to connect to for a computer nearby. It may ask the network, for some seconds.
pub fn remote_address(name: &str, remote: &Remote) -> std::io::Result<String> {
    if let Some(address) = &remote.address {
        return Ok(address.clone());
    }
    #[cfg(target_os = "macos")]
    {
        let timeout = std::time::Duration::from_secs(5);
        let (mut host, mut port) = resolve(name, remote.through, timeout)?;
        if remote.through == Service::XsHelper {
            (host, port) = (xs_host(name, &host), 0);
        }
        if let Some(address) = ssh_address(remote.xs, &host, port) {
            return Ok(address);
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        format!("{name} gave no address to connect to"),
    ))
}

/// What Bonjour has said so far: each name with the services and network interfaces it was
/// seen with (a machine on Wi-Fi and Ethernet is seen twice, and is gone only when gone from
/// both), and the model each machine gave.
#[derive(Debug, Default)]
pub struct Neighbourhood {
    seen: BTreeMap<String, BTreeSet<(Service, u32)>>,
    models: HashMap<String, String>,
    /// Where each service of each machine is, once resolved: `smb://freya.local`.
    addresses: HashMap<(String, Service), String>,
    /// List a machine only once a service of it is resolved (Linux and Windows): its Bonjour name isn't a
    /// host there.
    resolving: bool,
    /// This computer's own names: it is under Locations already, not under Network.
    own: Vec<String>,
}

impl Neighbourhood {
    pub fn new(own: impl IntoIterator<Item = String>) -> Self {
        Self {
            own: own.into_iter().collect(),
            ..Self::default()
        }
    }

    /// As [`Neighbourhood::new`], listing machines only once resolved (Linux and Windows).
    pub fn resolving(own: impl IntoIterator<Item = String>) -> Self {
        Self {
            resolving: true,
            ..Self::new(own)
        }
    }

    /// `name`'s `service` is at `address` (`smb://freya.local`). Ignored if the name has gone
    /// meanwhile. True when that changes what is listed.
    pub fn resolved(&mut self, name: &str, service: Service, address: String) -> bool {
        if !self.seen.contains_key(name) {
            return false;
        }
        self.addresses
            .insert((name.to_owned(), service), address.clone())
            != Some(address)
    }

    /// Every (name, service, interface) seen on an interface `which` picks.
    pub fn found_on(&self, which: &dyn Fn(u32) -> bool) -> Vec<(String, Service, u32)> {
        self.seen
            .iter()
            .flat_map(|(name, seen)| {
                seen.iter()
                    .filter(|(_, interface)| which(*interface))
                    .map(|(service, interface)| (name.clone(), *service, *interface))
            })
            .collect()
    }

    /// Whether `name` offers `service` anywhere.
    pub fn offers(&self, name: &str, service: Service) -> bool {
        self.seen
            .get(name)
            .is_some_and(|seen| seen.iter().any(|(s, _)| *s == service))
    }

    /// `name` offers `service` on `interface`. True when the name is new.
    pub fn found(&mut self, name: &str, service: Service, interface: u32) -> bool {
        let seen = self.seen.entry(name.to_owned()).or_default();
        let new = seen.is_empty();
        seen.insert((service, interface));
        new
    }

    /// `name` stopped offering `service` on `interface`. True when the name is gone: nothing
    /// left on any interface.
    pub fn lost(&mut self, name: &str, service: Service, interface: u32) -> bool {
        let Some(seen) = self.seen.get_mut(name) else {
            return false;
        };
        seen.remove(&(service, interface));
        if !seen.iter().any(|(s, _)| *s == service) {
            self.addresses.remove(&(name.to_owned(), service));
        }
        if !seen.is_empty() {
            return false;
        }
        self.seen.remove(name);
        self.models.remove(name);
        true
    }

    /// `name`'s `_device-info._tcp` TXT record.
    pub fn device_info(&mut self, name: &str, txt: &[u8]) {
        if let Some(model) = txt_value(txt, "model") {
            self.model(name, model);
        }
    }

    fn model(&mut self, name: &str, model: String) {
        self.models.insert(name.to_owned(), model);
    }

    /// The computers, by name as people read it (case aside), without this one.
    pub fn computers(&self) -> Vec<Computer> {
        let mut computers: Vec<_> = self
            .seen
            .iter()
            .filter(|(name, _)| !(self.own.iter()).any(|own| own.eq_ignore_ascii_case(name)))
            .filter_map(|(name, seen)| {
                let offers = |service| seen.iter().any(|(s, _)| *s == service);
                let at = |service| {
                    let resolved = self.addresses.get(&(name.clone(), service)).cloned();
                    match self.resolving {
                        true => resolved,
                        false => resolved.or_else(|| Some(address(name, service))),
                    }
                };
                let files = Service::ALL_FILES
                    .into_iter()
                    .filter(|s| offers(*s))
                    .find_map(at);
                let screen = offers(Service::Screen);
                let xs = offers(Service::Xs) || offers(Service::XsHelper);
                let scheme = if xs { Service::Xs } else { Service::Sftp }.scheme();
                let remote = (Service::ALL_SSH.into_iter())
                    .filter(|service| offers(*service))
                    .find_map(|through| {
                        let at = self.addresses.get(&(name.clone(), through));
                        let address = at
                            .and_then(|at| at.split_once("://"))
                            .map(|(_, at)| format!("{scheme}://{at}"));
                        (address.is_some() || !self.resolving).then_some(Remote {
                            xs,
                            through,
                            address,
                        })
                    });
                if files.is_none() && !screen && remote.is_none() {
                    return None;
                }
                Some(Computer {
                    name: name.clone(),
                    kind: kind(self.models.get(name).map(String::as_str)),
                    address: files,
                    screen,
                    remote,
                })
            })
            .collect();
        computers.sort_by_cached_key(|computer| computer.name.to_lowercase());
        computers
    }
}

/// The kind of machine for a `_device-info._tcp` model: `MacBookPro18,1` is a laptop; `iMac`,
/// `Macmini`, `MacPro` and the newer `Mac14,2` (which are laptops and desktops alike) show as a
/// Mac; servers and NAS boxes (`Xserve`, `RackMac`, Samba's `MacSamba`, `TimeCapsule`) and
/// machines that give no model are servers.
pub fn kind(model: Option<&str>) -> Kind {
    let Some(model) = model else {
        return Kind::Server;
    };
    if model.starts_with("MacBook") {
        Kind::Laptop
    } else if ["iMac", "Macmini", "MacPro", "Mac1", "Mac2", "Mac3", "Mac4"]
        .iter()
        .any(|prefix| model.starts_with(prefix))
    {
        Kind::Desktop
    } else {
        Kind::Server
    }
}

/// The address of `service` on a Bonjour name, its bytes escaped for a URL's host:
/// `smb://FREYA._smb._tcp.local`.
pub fn address(name: &str, service: Service) -> String {
    let mut host = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_~".contains(&byte) {
            host.push(byte as char);
        } else {
            host.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("{}://{host}.{}.local", service.scheme(), service.kind())
}

/// Where a resolved service is, as Connect to Server opens it: `smb://freya.local`,
/// `smb://[fe80::1]:4455`, `nfs://nas.local/export` (an NFS server's TXT record names its
/// export with `path=`).
pub fn resolved_address(service: Service, host: &str, port: u16, path: Option<&str>) -> String {
    let host = host.trim_end_matches('.');
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    let port = match port {
        0 => String::new(),
        p if p == service.default_port() => String::new(),
        p => format!(":{p}"),
    };
    let path = path
        .filter(|p| p.starts_with('/') && *p != "/")
        .unwrap_or("");
    format!("{}://{host}{port}{path}", service.scheme())
}

/// The value of `key` in a DNS TXT record: strings of `key=value`, each after its length byte.
pub fn txt_value(txt: &[u8], key: &str) -> Option<String> {
    let mut rest = txt;
    while let Some((&length, tail)) = rest.split_first() {
        let entry = tail.get(..length as usize)?;
        rest = &tail[length as usize..];
        let (name, value) = match entry.iter().position(|&b| b == b'=') {
            Some(at) => (&entry[..at], &entry[at + 1..]),
            None => (entry, &[][..]),
        };
        if name.eq_ignore_ascii_case(key.as_bytes()) {
            return Some(String::from_utf8_lossy(value).into_owned());
        }
    }
    None
}

#[cfg(target_os = "macos")]
pub use macos::{resolve, screen_address, watch};

#[cfg(target_os = "linux")]
mod avahi;
#[cfg(target_os = "linux")]
pub mod wsd;
#[cfg(target_os = "linux")]
pub use avahi::watch;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::watch;

#[cfg(target_os = "macos")]
mod macos {
    use std::collections::HashMap;
    use std::ffi::{CStr, CString, c_char, c_void};
    use std::time::Duration;

    use super::{Computer, Neighbourhood, Service};

    /// A `DNSServiceRef`.
    type Ref = *mut c_void;
    type BrowseReply =
        extern "C" fn(Ref, u32, u32, i32, *const c_char, *const c_char, *const c_char, *mut c_void);
    type QueryReply = extern "C" fn(
        Ref,
        u32,
        u32,
        i32,
        *const c_char,
        u16,
        u16,
        u16,
        *const c_void,
        u32,
        *mut c_void,
    );

    type ResolveReply = extern "C" fn(
        Ref,
        u32,
        u32,
        i32,
        *const c_char,
        *const c_char,
        u16,
        u16,
        *const u8,
        *mut c_void,
    );

    // dns_sd.h, in libSystem.
    unsafe extern "C" {
        fn DNSServiceCreateConnection(service: *mut Ref) -> i32;
        fn DNSServiceBrowse(
            service: *mut Ref,
            flags: u32,
            interface: u32,
            kind: *const c_char,
            domain: *const c_char,
            reply: BrowseReply,
            context: *mut c_void,
        ) -> i32;
        fn DNSServiceQueryRecord(
            service: *mut Ref,
            flags: u32,
            interface: u32,
            name: *const c_char,
            rrtype: u16,
            rrclass: u16,
            reply: QueryReply,
            context: *mut c_void,
        ) -> i32;
        fn DNSServiceConstructFullName(
            full: *mut c_char,
            service: *const c_char,
            kind: *const c_char,
            domain: *const c_char,
        ) -> i32;
        fn DNSServiceResolve(
            service: *mut Ref,
            flags: u32,
            interface: u32,
            name: *const c_char,
            kind: *const c_char,
            domain: *const c_char,
            reply: ResolveReply,
            context: *mut c_void,
        ) -> i32;
        fn DNSServiceRefSockFD(service: Ref) -> i32;
        fn DNSServiceProcessResult(service: Ref) -> i32;
        fn DNSServiceRefDeallocate(service: Ref);
    }

    const MORE_COMING: u32 = 0x1;
    const ADD: u32 = 0x2;
    const SHARE_CONNECTION: u32 = 0x4000;
    const TXT: u16 = 16;
    const IN: u16 = 1;
    /// kDNSServiceMaxDomainName.
    const FULL_NAME: usize = 1009;

    /// Call `on_change` with the computers nearby whenever they change, from a thread of its
    /// own, for as long as the app runs. If mDNSResponder goes away (it restarts with the
    /// system's network settings), the list empties and browsing starts again.
    pub fn watch(on_change: impl Fn(Vec<Computer>) + Send + 'static) -> std::io::Result<()> {
        std::thread::Builder::new()
            .name("bonjour".into())
            .spawn(move || {
                // Bonjour's name for this Mac, and the one that xs-helper announces.
                let own = [crate::drives::computer_name(), host_name()];
                loop {
                    let own = own.iter().flatten().cloned();
                    let error = browse(Neighbourhood::new(own), &on_change);
                    tracing::info!("Bonjour browsing stopped ({error}); starting again");
                    on_change(Vec::new());
                    std::thread::sleep(Duration::from_secs(5));
                }
            })
            .map(drop)
    }

    /// This Mac's host name, without its domain.
    fn host_name() -> Option<String> {
        let mut buffer = [0u8; 256];
        // SAFETY: the length leaves the last byte zero, which ends a name that was cut.
        let error = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len() - 1) };
        let name = buffer.split(|&b| b == 0 || b == b'.').next()?;
        (error == 0 && !name.is_empty()).then(|| String::from_utf8_lossy(name).into_owned())
    }

    /// Where `name` offers `service`: its host (`mbp.local`) and port, as Bonjour resolves it
    /// right now, within `timeout`.
    pub fn resolve(
        name: &str,
        service: Service,
        timeout: Duration,
    ) -> std::io::Result<(String, u16)> {
        let not_found = || {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("{name} isn't answering on the network"),
            )
        };
        let service_name = CString::new(name).map_err(|_| not_found())?;
        let kind = CString::new(service.kind()).expect("no NUL");
        let mut found: Option<(String, u16)> = None;
        let mut operation: Ref = std::ptr::null_mut();
        // SAFETY: an out pointer; NUL-terminated strings; `found` outlives the operation,
        // which is deallocated before this returns.
        let error = unsafe {
            DNSServiceResolve(
                &mut operation,
                0,
                0,
                service_name.as_ptr(),
                kind.as_ptr(),
                c"local.".as_ptr(),
                resolved,
                (&mut found as *mut Option<(String, u16)>).cast(),
            )
        };
        if error != 0 {
            return Err(not_found());
        }
        // SAFETY: a live operation.
        let fd = unsafe { DNSServiceRefSockFD(operation) };
        let deadline = std::time::Instant::now() + timeout;
        while found.is_none() {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let mut poll = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let millis = left.as_millis().min(i32::MAX as u128) as i32;
            // SAFETY: one pollfd.
            if left.is_zero() || unsafe { libc::poll(&mut poll, 1, millis) } <= 0 {
                break;
            }
            // SAFETY: the operation is live and has a reply waiting.
            if unsafe { DNSServiceProcessResult(operation) } != 0 {
                break;
            }
        }
        // SAFETY: deallocated once; nothing calls back afterwards.
        unsafe { DNSServiceRefDeallocate(operation) };
        found.ok_or_else(not_found)
    }

    /// The `vnc://` address that opens `name`'s screen in Screen Sharing (MAC-N6).
    pub fn screen_address(name: &str) -> std::io::Result<String> {
        let (host, port) = resolve(name, Service::Screen, Duration::from_secs(5))?;
        Ok(if port == 5900 {
            format!("vnc://{host}")
        } else {
            format!("vnc://{host}:{port}")
        })
    }

    extern "C" fn resolved(
        _service: Ref,
        _flags: u32,
        _interface: u32,
        error: i32,
        _full: *const c_char,
        host: *const c_char,
        port: u16,
        _txt_length: u16,
        _txt: *const u8,
        context: *mut c_void,
    ) {
        if error != 0 || host.is_null() {
            return;
        }
        // SAFETY: the Option given to DNSServiceResolve, alive while it runs.
        let found = unsafe { &mut *context.cast::<Option<(String, u16)>>() };
        // SAFETY: dns_sd passes a NUL-terminated host name.
        let host = unsafe { CStr::from_ptr(host) }.to_string_lossy();
        *found = Some((host.trim_end_matches('.').to_owned(), u16::from_be(port)));
    }

    /// What the replies change, kept between calls of `DNSServiceProcessResult`.
    struct Browser {
        place: Neighbourhood,
        changed: bool,
        more_coming: bool,
        to_query: Vec<String>,
        to_stop: Vec<String>,
    }

    /// One service type's browse: its replies need to know which.
    struct Browse {
        browser: *mut Browser,
        service: Service,
    }

    /// One machine's device-info query: its reply needs the name as Bonjour gave it, unescaped.
    struct Query {
        browser: *mut Browser,
        name: String,
    }

    /// Browse until mDNSResponder fails; the error code.
    fn browse(place: Neighbourhood, on_change: &impl Fn(Vec<Computer>)) -> i32 {
        let mut browser = Box::new(Browser {
            place,
            changed: false,
            more_coming: false,
            to_query: Vec::new(),
            to_stop: Vec::new(),
        });
        let context: *mut Browser = &mut *browser;
        let mut connection: Ref = std::ptr::null_mut();
        // SAFETY: an out pointer, filled on success.
        let error = unsafe { DNSServiceCreateConnection(&mut connection) };
        if error != 0 {
            return error;
        }
        let browses: Vec<Box<Browse>> = Service::ALL
            .into_iter()
            .map(|service| {
                Box::new(Browse {
                    browser: context,
                    service,
                })
            })
            .collect();
        let error = browses
            .iter()
            .map(|browse| {
                let kind = CString::new(browse.service.kind()).expect("no NUL");
                let mut operation = connection;
                // SAFETY: `operation` starts as the shared connection, as ShareConnection
                // requires; the strings are NUL-terminated and the boxed context outlives the
                // connection (deallocated below).
                unsafe {
                    DNSServiceBrowse(
                        &mut operation,
                        SHARE_CONNECTION,
                        0,
                        kind.as_ptr(),
                        c"local.".as_ptr(),
                        browsed,
                        (&**browse as *const Browse).cast_mut().cast(),
                    )
                }
            })
            .find(|error| *error != 0)
            .unwrap_or(0);
        let mut queries: HashMap<String, (Ref, Box<Query>)> = HashMap::new();
        let error = if error != 0 {
            error
        } else {
            loop {
                // SAFETY: the connection is live; this blocks until a reply comes and calls
                // `browsed` or `queried` with the contexts given above.
                let error = unsafe { DNSServiceProcessResult(connection) };
                if error != 0 {
                    break error;
                }
                for name in std::mem::take(&mut browser.to_stop) {
                    if let Some((query, _context)) = queries.remove(&name) {
                        // SAFETY: a live query on this connection, deallocated once.
                        unsafe { DNSServiceRefDeallocate(query) };
                    }
                }
                for name in std::mem::take(&mut browser.to_query) {
                    if let Some(query) = query_device_info(connection, context, &name) {
                        queries.insert(name, query);
                    }
                }
                if browser.changed && !browser.more_coming {
                    browser.changed = false;
                    on_change(browser.place.computers());
                }
            }
        };
        // SAFETY: deallocating the shared connection ends every operation on it; nothing
        // calls back afterwards, so the contexts may go.
        unsafe { DNSServiceRefDeallocate(connection) };
        drop((queries, browses));
        error
    }

    /// Ask for `name`'s `_device-info._tcp` TXT record, for the kind of machine.
    fn query_device_info(
        connection: Ref,
        browser: *mut Browser,
        name: &str,
    ) -> Option<(Ref, Box<Query>)> {
        let service = CString::new(name).ok()?;
        let mut full = [0 as c_char; FULL_NAME];
        // SAFETY: `full` is the size dns_sd.h asks for; the strings are NUL-terminated.
        let error = unsafe {
            DNSServiceConstructFullName(
                full.as_mut_ptr(),
                service.as_ptr(),
                c"_device-info._tcp".as_ptr(),
                c"local.".as_ptr(),
            )
        };
        if error != 0 {
            return None;
        }
        let mut context = Box::new(Query {
            browser,
            name: name.to_owned(),
        });
        let mut query = connection;
        // SAFETY: as for the browse; the boxed context lives until the query is deallocated.
        let error = unsafe {
            DNSServiceQueryRecord(
                &mut query,
                SHARE_CONNECTION,
                0,
                full.as_ptr(),
                TXT,
                IN,
                queried,
                (&mut *context as *mut Query).cast(),
            )
        };
        (error == 0).then_some((query, context))
    }

    extern "C" fn browsed(
        _service: Ref,
        flags: u32,
        interface: u32,
        error: i32,
        name: *const c_char,
        _kind: *const c_char,
        _domain: *const c_char,
        context: *mut c_void,
    ) {
        // SAFETY: the boxed Browse given to DNSServiceBrowse, alive with the connection.
        let browse = unsafe { &*context.cast::<Browse>() };
        // SAFETY: its browser outlives the connection, used on this thread only.
        let browser = unsafe { &mut *browse.browser };
        browser.more_coming = flags & MORE_COMING != 0;
        if error != 0 || name.is_null() {
            return;
        }
        // SAFETY: dns_sd passes a NUL-terminated UTF-8 name.
        let name = unsafe { CStr::from_ptr(name) }
            .to_string_lossy()
            .into_owned();
        // A new service of a machine already listed changes it too.
        browser.changed = true;
        if flags & ADD != 0 {
            if browser.place.found(&name, browse.service, interface) {
                browser.to_query.push(name);
            }
        } else if browser.place.lost(&name, browse.service, interface) {
            browser.to_stop.push(name);
        }
    }

    extern "C" fn queried(
        _service: Ref,
        flags: u32,
        _interface: u32,
        error: i32,
        _full: *const c_char,
        rrtype: u16,
        _rrclass: u16,
        length: u16,
        data: *const c_void,
        _ttl: u32,
        context: *mut c_void,
    ) {
        // SAFETY: the boxed Query given to DNSServiceQueryRecord, alive while it is.
        let query = unsafe { &*context.cast::<Query>() };
        // SAFETY: its browser outlives every query.
        let browser = unsafe { &mut *query.browser };
        browser.more_coming = flags & MORE_COMING != 0;
        if error != 0 || flags & ADD == 0 || rrtype != TXT || data.is_null() {
            return;
        }
        // SAFETY: dns_sd passes `length` bytes of record data.
        let txt = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), length.into()) };
        browser.place.device_info(&query.name, txt);
        browser.changed = true;
    }

    #[cfg(test)]
    mod tests {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        use super::super::Kind;
        use super::*;

        unsafe extern "C" {
            fn DNSServiceRegister(
                service: *mut Ref,
                flags: u32,
                interface: u32,
                name: *const c_char,
                kind: *const c_char,
                domain: *const c_char,
                host: *const c_char,
                port: u16,
                txt_length: u16,
                txt: *const c_void,
                reply: *const c_void,
                context: *mut c_void,
            ) -> i32;
        }

        /// kDNSServiceInterfaceIndexLocalOnly: seen by this Mac only, never on the network.
        const LOCAL_ONLY: u32 = u32::MAX;

        /// A service on this Mac alone; gone when dropped.
        struct Advert(Ref);

        impl Advert {
            fn new(name: &str, kind: &CStr, port: u16, txt: &[u8]) -> Advert {
                let name = CString::new(name).unwrap();
                let mut service = std::ptr::null_mut();
                // SAFETY: an out pointer, NUL-terminated strings, `txt.len()` bytes; no reply
                // callback, which dns_sd allows.
                let error = unsafe {
                    DNSServiceRegister(
                        &mut service,
                        0,
                        LOCAL_ONLY,
                        name.as_ptr(),
                        kind.as_ptr(),
                        std::ptr::null(),
                        std::ptr::null(),
                        port.to_be(),
                        txt.len() as u16,
                        txt.as_ptr().cast(),
                        std::ptr::null(),
                        std::ptr::null_mut(),
                    )
                };
                assert_eq!(error, 0, "registering {name:?}");
                Advert(service)
            }
        }

        impl Drop for Advert {
            fn drop(&mut self) {
                // SAFETY: registered above, deallocated once.
                unsafe { DNSServiceRefDeallocate(self.0) };
            }
        }

        fn wait_for(
            changes: &mpsc::Receiver<Vec<Computer>>,
            what: &str,
            mut done: impl FnMut(&[Computer]) -> bool,
        ) -> Duration {
            let start = Instant::now();
            loop {
                let left = Duration::from_secs(10).saturating_sub(start.elapsed());
                let computers = changes
                    .recv_timeout(left)
                    .unwrap_or_else(|_| panic!("{what}"));
                if done(&computers) {
                    return start.elapsed();
                }
            }
        }

        #[test]
        fn a_machine_that_shares_comes_and_goes() {
            let name = format!("xxplorer test {}", std::process::id());
            let (tx, changes) = mpsc::channel();
            watch(move |computers| {
                let _ = tx.send(computers);
            })
            .unwrap();
            let smb = Advert::new(&name, c"_smb._tcp", 445, &[]);
            let info = Advert::new(&name, c"_device-info._tcp", 9, b"\x14model=MacBookPro18,1");
            let found = |computers: &[Computer]| {
                computers
                    .iter()
                    .any(|c| c.name == name && c.kind == Kind::Laptop)
            };
            let took = wait_for(&changes, "it appears, as a laptop", found);
            println!("found in {took:?}");
            let listed = super::super::address(&name, Service::Smb);
            assert!(crate::network::Server::parse(&listed).is_ok(), "{listed}");
            // Screen Sharing turned on: the same machine shares its screen, and Bonjour says
            // where.
            let screen = Advert::new(&name, c"_rfb._tcp", 5901, &[]);
            wait_for(&changes, "it shares its screen", |computers| {
                computers.iter().any(|c| c.name == name && c.screen)
            });
            let (host, port) = resolve(&name, Service::Screen, Duration::from_secs(5)).unwrap();
            // Registered for this Mac alone, it is at `localhost`; a Mac nearby is at its
            // `.local` name.
            assert!(!host.is_empty() && port == 5901, "{host}:{port}");
            let vnc = screen_address(&name).unwrap();
            assert_eq!(vnc, format!("vnc://{host}:5901"));
            drop((smb, info, screen));
            wait_for(&changes, "it goes away", |computers| {
                !computers.iter().any(|c| c.name == name)
            });
        }

        /// A real announcement: found, told from SFTP alone, and resolved with SSH's port.
        #[test]
        fn a_machine_with_xs_or_sftp_is_found_with_its_address() {
            let name = format!("xxplorer-ssh-test-{}", std::process::id());
            let (tx, changes) = mpsc::channel();
            watch(move |computers| {
                let _ = tx.send(computers);
            })
            .unwrap();
            let remote = |computers: &[Computer]| {
                let found = computers.iter().find(|c| c.name == name)?;
                assert!(!found.shares(), "not under Network");
                found.remote.clone()
            };
            let find = |what: &str, xs, through| {
                let mut found = None;
                wait_for(&changes, what, |c| {
                    found = remote(c).filter(|r| r.xs == xs && r.through == through);
                    found.is_some()
                });
                super::super::remote_address(&name, &found.unwrap()).unwrap()
            };
            let helper = Advert::new(&name, c"_xs._udp", 47111, &[]);
            let address = find("xs-helper", true, Service::XsHelper);
            assert!(address.starts_with("xs://"), "{address}");
            assert!(!address.contains("47111"), "xs-helper's port: {address}");
            let sftp = Advert::new(&name, c"_sftp-ssh._tcp", 2222, &[]);
            let address = find("SFTP too", true, Service::Sftp);
            assert!(address.starts_with("xs://") && address.ends_with(":2222"));
            drop(helper);
            let address = find("SFTP alone", false, Service::Sftp);
            assert!(address.starts_with("sftp://") && address.ends_with(":2222"));
            let xs = Advert::new(&name, c"_xs._tcp", 2200, &[]);
            let address = find("xs through SSH", true, Service::Xs);
            assert!(address.starts_with("xs://") && address.ends_with(":2200"));
            drop((xs, sftp));
            wait_for(&changes, "it goes away", |c| remote(c).is_none());
        }

        /// XXPLORER_NEARBY=FREYA: a machine Finder shows on this network appears in time.
        #[test]
        #[ignore = "needs a machine on the network that shares files"]
        fn finder_s_neighbours_appear_within_five_seconds() {
            let expected = std::env::var("XXPLORER_NEARBY").unwrap();
            let (tx, changes) = mpsc::channel();
            watch(move |computers| {
                let _ = tx.send(computers);
            })
            .unwrap();
            let took = wait_for(&changes, "it appears", |computers| {
                println!("{computers:?}");
                computers.iter().any(|c| c.name == expected)
            });
            println!("{expected} in {took:?}");
            assert!(took < Duration::from_secs(5));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machine_is_gone_only_when_gone_from_every_interface() {
        use Service::{Screen, Smb};
        let mut place = Neighbourhood::new(Some("This Mac".into()));
        assert!(place.found("FREYA", Smb, 11));
        assert!(
            !place.found("FREYA", Smb, 4),
            "the same machine on another network"
        );
        assert!(place.found("This Mac", Smb, 1));
        assert!(place.found("alpha", Screen, 11));
        place.device_info("FREYA", b"\x0emodel=MacSamba");
        let names: Vec<_> = place.computers().into_iter().map(|c| c.name).collect();
        assert_eq!(
            names,
            ["alpha", "FREYA"],
            "by name, case aside, without this Mac"
        );
        assert!(!place.lost("FREYA", Smb, 11));
        assert_eq!(place.computers().len(), 2);
        assert!(place.lost("FREYA", Smb, 4));
        assert!(!place.lost("FREYA", Smb, 4), "already gone");
        assert_eq!(place.computers().len(), 1);
        // Its model went with it.
        place.found("FREYA", Smb, 11);
        assert_eq!(place.computers()[1].kind, Kind::Server);
    }

    /// N13: on Linux a machine is listed once resolved, at its resolved address; SMB before
    /// NFS; this machine is left out whatever the case of its name.
    #[test]
    fn linux_lists_machines_once_resolved() {
        use Service::{Nfs, Smb};
        let mut place = Neighbourhood::resolving(Some("freya".into()));
        assert!(place.found("NAS", Nfs, 4));
        assert!(place.computers().is_empty(), "not resolved yet");
        assert!(place.resolved("NAS", Nfs, "nfs://nas.local/export".into()));
        assert!(
            !place.resolved("NAS", Nfs, "nfs://nas.local/export".into()),
            "no change"
        );
        assert_eq!(
            place.computers()[0].address.as_deref(),
            Some("nfs://nas.local/export")
        );
        place.found("NAS", Smb, 4);
        place.resolved("NAS", Smb, "smb://nas.local".into());
        assert_eq!(
            place.computers()[0].address.as_deref(),
            Some("smb://nas.local")
        );
        // SMB gone: NFS again.
        place.lost("NAS", Smb, 4);
        assert_eq!(
            place.computers()[0].address.as_deref(),
            Some("nfs://nas.local/export")
        );
        // Resolved after it went: ignored.
        assert!(!place.resolved("Gone", Smb, "smb://gone".into()));
        place.found("FREYA", Smb, 5);
        place.resolved("FREYA", Smb, "smb://freya.local".into());
        assert_eq!(place.computers().len(), 1, "this machine, by any case");
        let wsd = place.found_on(&|interface| interface == 4);
        assert_eq!(wsd, [("NAS".into(), Nfs, 4)]);
    }

    #[test]
    fn resolved_addresses_read_as_typed() {
        assert_eq!(
            resolved_address(Service::Smb, "freya.local.", 445, None),
            "smb://freya.local"
        );
        assert_eq!(
            resolved_address(Service::Smb, "fe80::1", 4455, None),
            "smb://[fe80::1]:4455"
        );
        assert_eq!(
            resolved_address(Service::Nfs, "nas.local", 2049, Some("/srv/media")),
            "nfs://nas.local/srv/media"
        );
        assert_eq!(
            resolved_address(Service::Nfs, "nas.local", 2049, Some("/")),
            "nfs://nas.local"
        );
    }

    #[test]
    fn files_open_over_smb_before_afp_and_screens_are_shared() {
        use Service::{Afp, Screen, Smb};
        let mut place = Neighbourhood::default();
        place.found("Old Mac", Afp, 4);
        place.found("Studio", Screen, 4);
        place.found("Studio", Smb, 4);
        place.found("Studio", Afp, 4);
        place.found("Screen only", Screen, 4);
        let computers = place.computers();
        let find = |name: &str| computers.iter().find(|c| c.name == name).unwrap().clone();
        let old = find("Old Mac");
        assert_eq!(
            old.address.as_deref(),
            Some("afp://Old%20Mac._afpovertcp._tcp.local")
        );
        assert!(!old.screen);
        let studio = find("Studio");
        assert_eq!(
            studio.address.as_deref(),
            Some("smb://Studio._smb._tcp.local")
        );
        assert!(studio.screen);
        let screen = find("Screen only");
        assert_eq!(screen.address, None, "nothing to connect to, only a screen");
        assert!(screen.screen);
        // Turning screen sharing off leaves the files.
        assert!(!place.lost("Studio", Screen, 4));
        assert!(
            !place
                .computers()
                .iter()
                .any(|c| c.name == "Studio" && c.screen)
        );
    }

    #[test]
    fn models_say_what_kind_of_machine() {
        assert_eq!(kind(Some("MacBookPro18,1")), Kind::Laptop);
        assert_eq!(kind(Some("MacBookAir10,1")), Kind::Laptop);
        for desktop in ["iMac21,1", "Macmini9,1", "MacPro7,1", "Mac14,13", "Mac16,1"] {
            assert_eq!(kind(Some(desktop)), Kind::Desktop, "{desktop}");
        }
        for server in [
            "MacSamba",
            "Xserve",
            "RackMac",
            "TimeCapsule8,119",
            "Synology",
        ] {
            assert_eq!(kind(Some(server)), Kind::Server, "{server}");
        }
        assert_eq!(kind(None), Kind::Server);
    }

    #[test]
    fn computers_with_xs_or_sftp_are_kept_apart_from_shares() {
        use Service::{Sftp, Smb, XsHelper};
        let mut place = Neighbourhood::resolving(["here".to_owned()]);
        for (name, service) in [
            ("freya", XsHelper),
            ("freya", Sftp),
            ("nas", Smb),
            ("mbp", Sftp),
            ("HERE", XsHelper),
        ] {
            place.found(name, service, 1);
        }
        assert!(place.computers().is_empty(), "none is resolved");
        place.resolved("freya", XsHelper, "xs://freya.local".into());
        place.resolved("freya", Sftp, "sftp://freya.local:2222".into());
        place.resolved("nas", Smb, "smb://nas.local".into());
        place.resolved("mbp", Sftp, "sftp://mbp.local".into());
        place.resolved("HERE", XsHelper, "xs://here.local".into());
        let seen: Vec<_> = (place.computers().into_iter())
            .map(|c| (c.name.clone(), c.shares(), c.remote.and_then(|r| r.address)))
            .collect();
        assert_eq!(
            seen,
            [
                (
                    "freya".into(),
                    false,
                    Some("xs://freya.local:2222".to_owned())
                ),
                ("mbp".into(), false, Some("sftp://mbp.local".to_owned())),
                ("nas".into(), true, None),
            ]
        );
    }

    #[test]
    fn an_announced_name_that_is_no_host_is_refused() {
        assert_eq!(
            ssh_address(true, "freya.local.", 0).as_deref(),
            Some("xs://freya.local")
        );
        assert_eq!(
            ssh_address(false, "fe80::1", 2222).as_deref(),
            Some("sftp://[fe80::1]:2222")
        );
        for host in ["", "-oProxyCommand=x", "a b", "me@evil.com", "a/b", "a%b"] {
            assert_eq!(ssh_address(true, host, 22), None, "{host}");
        }
    }

    #[test]
    fn txt_records_are_read_by_key() {
        let txt = b"\x05flags\x0emodel=MacSamba\x0bosxvers=21";
        assert_eq!(txt_value(txt, "model").as_deref(), Some("MacSamba"));
        assert_eq!(txt_value(txt, "MODEL").as_deref(), Some("MacSamba"));
        assert_eq!(txt_value(txt, "flags").as_deref(), Some(""));
        assert_eq!(
            txt_value(txt, "osxvers"),
            None,
            "cut short: its length runs past the end"
        );
        assert_eq!(txt_value(b"", "model"), None);
    }

    #[test]
    fn names_become_addresses_connect_to_server_takes() {
        assert_eq!(
            address("FREYA", Service::Smb),
            "smb://FREYA._smb._tcp.local"
        );
        let smb = address("Sam’s MacBook Pro", Service::Smb);
        assert_eq!(smb, "smb://Sam%E2%80%99s%20MacBook%20Pro._smb._tcp.local");
        let server = crate::network::Server::parse(&smb).unwrap();
        assert_eq!(server.protocol(), crate::network::Protocol::Smb);
        assert_eq!(
            address("Time Capsule", Service::Afp),
            "afp://Time%20Capsule._afpovertcp._tcp.local"
        );
    }
}

//! The computers nearby on Linux (share backlog N13): Avahi's service browsers on the system
//! bus for SMB, NFS and the kind of machine, and WS-Discovery probes for Windows machines,
//! feeding one [`Neighbourhood`].
//!
//! Each service found is resolved on a thread of its own (Avahi gives up after a few seconds),
//! so a slow host never holds the others up; a machine is listed once one of its file services
//! has an address. Avahi's own name for a host (`freya.local`) is used when this machine can
//! look it up, else its IPv4 address.

use std::collections::{HashMap, HashSet};
use std::net::{ToSocketAddrs, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type;
use zbus::zvariant::OwnedObjectPath;
use zbus::{MatchRule, Message};

use super::{Computer, Neighbourhood, Service, wsd};

const AVAHI: &str = "org.freedesktop.Avahi";
const BROWSER: &str = "org.freedesktop.Avahi.ServiceBrowser";
const DEVICE_INFO: &str = "_device-info._tcp";
/// `AVAHI_LOOKUP_RESULT_LOCAL | AVAHI_LOOKUP_RESULT_OUR_OWN`: this machine's own services.
const OWN: u32 = 0x8 | 0x10;
/// `AVAHI_PROTO_INET`.
const INET: i32 = 0;
/// The interface key WS-Discovery's finds are kept under (Avahi's are real interfaces).
const WSD: u32 = u32::MAX - 1;
/// How often computers are probed for, and how many probes one may miss before it's gone.
const PROBE_EVERY: Duration = Duration::from_secs(30);
const MISSES: u32 = 2;

/// What both browsers share: the model, who to tell, and the resolves under way.
struct Shared {
    place: Neighbourhood,
    on_change: Box<dyn Fn(Vec<Computer>) + Send>,
    pending: HashSet<(String, Option<Service>)>,
}

type State = Arc<Mutex<Shared>>;

fn tell(shared: &mut Shared) {
    (shared.on_change)(shared.place.computers());
}

/// Call `on_change` with the computers nearby whenever they change, from threads of their own,
/// for as long as the app runs. Without Avahi only WS-Discovery's are found; if Avahi goes
/// away, browsing starts again when it's back.
pub fn watch(on_change: impl Fn(Vec<Computer>) + Send + 'static) -> std::io::Result<()> {
    let state: State = Arc::new(Mutex::new(Shared {
        place: Neighbourhood::resolving(own_name()),
        on_change: Box::new(on_change),
        pending: HashSet::new(),
    }));
    let avahi = state.clone();
    std::thread::Builder::new()
        .name("avahi".into())
        .spawn(move || {
            loop {
                match browse(&avahi) {
                    Ok(()) => tracing::info!("Avahi browsing stopped; starting again"),
                    Err(error) => tracing::debug!("not browsing with Avahi: {error}"),
                }
                forget(&avahi, |interface| interface != WSD);
                std::thread::sleep(Duration::from_secs(30));
            }
        })?;
    std::thread::Builder::new()
        .name("ws-discovery".into())
        .spawn(move || {
            loop {
                if let Err(error) = discover(&state) {
                    tracing::debug!("not probing with WS-Discovery: {error}");
                }
                forget(&state, |interface| interface == WSD);
                std::thread::sleep(PROBE_EVERY);
            }
        })?;
    Ok(())
}

/// This machine's name, which Network leaves out (WS-Discovery finds its own `wsdd`).
fn own_name() -> Option<String> {
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").ok()?;
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// Drop what the interfaces `which` picks found (a browser stopped), and tell.
fn forget(state: &State, which: impl Fn(u32) -> bool) {
    let mut shared = state.lock().unwrap();
    let gone = shared.place.found_on(&which);
    if gone.is_empty() {
        return;
    }
    for (name, service, interface) in gone {
        shared.place.lost(&name, service, interface);
    }
    tell(&mut shared);
}

/// Browse until Avahi stops or fails.
fn browse(state: &State) -> zbus::Result<()> {
    let conn = Connection::system()?;
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .interface(BROWSER)?
        .build();
    let messages = MessageIterator::for_match_rule(rule, &conn, Some(256))?;
    let mut browsers: HashMap<OwnedObjectPath, Option<Service>> = HashMap::new();
    for (kind, service) in [
        (Service::Smb.kind(), Some(Service::Smb)),
        (Service::Nfs.kind(), Some(Service::Nfs)),
        (Service::Sftp.kind(), Some(Service::Sftp)),
        (Service::Xs.kind(), Some(Service::Xs)),
        (Service::XsHelper.kind(), Some(Service::XsHelper)),
        (DEVICE_INFO, None),
    ] {
        browsers.insert(start_browser(&conn, kind)?, service);
    }
    for message in messages {
        let message = message?;
        let header = message.header();
        let Some(path) = header.path() else { continue };
        let Some(&service) = browsers.get(&OwnedObjectPath::from(path.to_owned())) else {
            continue;
        };
        match header.member().map(|m| m.as_str()) {
            Some("ItemNew") => item_new(state, &conn, &message, service),
            Some("ItemRemove") => item_remove(state, &message, service),
            Some("Failure") => {
                let error: String = message.body().deserialize().unwrap_or_default();
                return Err(zbus::Error::Failure(error));
            }
            _ => {}
        }
    }
    Ok(())
}

/// A browser for `kind`, started once its signals can be heard (Avahi 0.8's `Prepare`), or
/// on older Avahi one that starts at once.
fn start_browser(conn: &Connection, kind: &str) -> zbus::Result<OwnedObjectPath> {
    let args = (-1i32, -1i32, kind, "", 0u32);
    match conn.call_method(
        Some(AVAHI),
        "/",
        Some("org.freedesktop.Avahi.Server2"),
        "ServiceBrowserPrepare",
        &args,
    ) {
        Ok(reply) => {
            let path: OwnedObjectPath = reply.body().deserialize()?;
            conn.call_method(Some(AVAHI), &path, Some(BROWSER), "Start", &())?;
            Ok(path)
        }
        Err(_) => {
            let reply = conn.call_method(
                Some(AVAHI),
                "/",
                Some("org.freedesktop.Avahi.Server"),
                "ServiceBrowserNew",
                &args,
            )?;
            Ok(reply.body().deserialize()?)
        }
    }
}

type Item = (i32, i32, String, String, String, u32);

/// Avahi's (interface, protocol) as one key: a machine is gone when gone from all.
fn interface_key(interface: i32, protocol: i32) -> u32 {
    (interface.max(0) as u32) << 1 | u32::from(protocol == 1)
}

fn item_new(state: &State, conn: &Connection, message: &Message, service: Option<Service>) {
    let Ok((interface, protocol, name, kind, domain, flags)) = message.body().deserialize::<Item>()
    else {
        return;
    };
    if flags & OWN != 0 {
        return;
    }
    let mut shared = state.lock().unwrap();
    if let Some(service) = service {
        shared
            .place
            .found(&name, service, interface_key(interface, protocol));
    }
    // Resolve once per name and service; a machine on two networks resolves on the first.
    let key = (name.clone(), service);
    if !shared.pending.insert(key.clone()) {
        return;
    }
    drop(shared);
    let (state, conn) = (state.clone(), conn.clone());
    let started = std::thread::Builder::new()
        .name("avahi-resolve".into())
        .spawn(move || {
            let resolved = resolve(&conn, interface, protocol, &name, &kind, &domain);
            let mut shared = state.lock().unwrap();
            let changed = match (resolved, service) {
                (Some((address, _)), Some(service)) => {
                    shared.place.resolved(&name, service, address)
                }
                (Some((_, txt)), None) => {
                    shared.place.device_info(&name, &txt);
                    true
                }
                (None, _) => {
                    // Asked again when it's next announced.
                    shared.pending.remove(&key);
                    false
                }
            };
            if changed {
                tell(&mut shared);
            }
        });
    if started.is_err() {
        tracing::warn!("couldn't start a thread to resolve a computer nearby");
    }
}

fn item_remove(state: &State, message: &Message, service: Option<Service>) {
    let Ok((interface, protocol, name, _, _, _)) = message.body().deserialize::<Item>() else {
        return;
    };
    let Some(service) = service else { return };
    let mut shared = state.lock().unwrap();
    let key = interface_key(interface, protocol);
    let had = shared.place.offers(&name, service);
    shared.place.lost(&name, service, key);
    if !shared.place.offers(&name, service) {
        shared.pending.remove(&(name.clone(), Some(service)));
    }
    if had {
        tell(&mut shared);
    }
}

type Resolved = (
    i32,
    i32,
    String,
    String,
    String,
    String,
    i32,
    String,
    u16,
    Vec<Vec<u8>>,
    u32,
);

/// Where a service is (its address for Connect to Server) and its TXT record in DNS's form.
fn resolve(
    conn: &Connection,
    interface: i32,
    protocol: i32,
    name: &str,
    kind: &str,
    domain: &str,
) -> Option<(String, Vec<u8>)> {
    let ask = |aprotocol: i32| {
        conn.call_method(
            Some(AVAHI),
            "/",
            Some("org.freedesktop.Avahi.Server"),
            "ResolveService",
            &(interface, protocol, name, kind, domain, aprotocol, 0u32),
        )
        .ok()?
        .body()
        .deserialize::<Resolved>()
        .ok()
    };
    // IPv4 first: an IPv6 link-local address needs a zone an address can't carry.
    let (_, _, _, _, _, host, _, ip, port, txt, _) = ask(INET).or_else(|| ask(-1))?;
    let mut record = Vec::new();
    for entry in &txt {
        let entry = &entry[..entry.len().min(255)];
        record.push(entry.len() as u8);
        record.extend_from_slice(entry);
    }
    let service = (Service::ALL_FILES.into_iter())
        .chain(Service::ALL_SSH)
        .find(|s| s.kind() == kind);
    let Some(service) = service else {
        return Some((String::new(), record));
    };
    // Its port is xs-helper's own, not SSH's.
    if service == Service::XsHelper {
        let host = super::xs_host(name, &ip);
        return Some((super::ssh_address(true, &host, 0)?, record));
    }
    // The host's name if this machine can look it up (nss-mdns or systemd-resolved), so the
    // address outlives a new DHCP lease; else where it is now.
    let named = (host.as_str(), port)
        .to_socket_addrs()
        .is_ok_and(|mut at| at.next().is_some());
    let path = super::txt_value(&record, "path");
    let host = if named { &host } else { &ip };
    if Service::ALL_SSH.contains(&service) {
        let xs = service == Service::Xs;
        return Some((super::ssh_address(xs, host, port)?, record));
    }
    Some((
        super::resolved_address(service, host, port, path.as_deref()),
        record,
    ))
}

/// Probe for computers until probing fails: every [`PROBE_EVERY`], from one socket.
fn discover(state: &State) -> std::io::Result<()> {
    let socket = UdpSocket::bind("0.0.0.0:0")?;
    socket.set_multicast_ttl_v4(1)?;
    // Endpoint: its name and address once known, and probes missed in a row.
    let mut known: HashMap<String, (Option<(String, String)>, u32)> = HashMap::new();
    let named: Arc<Mutex<HashMap<String, (String, String)>>> = Arc::default();
    loop {
        let found = wsd::probe(&socket, wsd::MULTICAST, Duration::from_secs(3))?;
        let mut shared = state.lock().unwrap();
        let mut changed = false;
        // Names found since the last probe; one whose machine went quiet meanwhile goes.
        for (endpoint, both) in named.lock().unwrap().drain() {
            match known.get_mut(&endpoint) {
                Some(entry) => entry.0 = Some(both),
                None => changed |= shared.place.lost(&both.0, Service::Smb, WSD),
            }
        }
        for entry in known.values_mut() {
            entry.1 += 1;
        }
        for computer in found {
            let entry = known.entry(computer.endpoint.clone()).or_insert((None, 1));
            entry.1 = 0;
            if entry.0.is_none() {
                ask_name(&computer, named.clone(), state.clone());
            }
        }
        known.retain(|_, (both, missed)| {
            if *missed < MISSES {
                if let Some((name, address)) = both {
                    let new = !shared.place.offers(name, Service::Smb);
                    shared.place.found(name, Service::Smb, WSD);
                    changed |= shared.place.resolved(name, Service::Smb, address.clone()) || new;
                }
                return true;
            }
            if let Some((name, _)) = both {
                changed |= shared.place.lost(name, Service::Smb, WSD);
            }
            false
        });
        if changed {
            tell(&mut shared);
        }
        drop(shared);
        std::thread::sleep(PROBE_EVERY);
    }
}

/// Ask `computer` its name on a thread of its own, and list it at once when it answers.
fn ask_name(
    computer: &wsd::Found,
    named: Arc<Mutex<HashMap<String, (String, String)>>>,
    state: State,
) {
    let computer = computer.clone();
    let started = std::thread::Builder::new()
        .name("ws-discovery-name".into())
        .spawn(move || {
            for xaddr in &computer.xaddrs {
                let Some(address) = wsd::smb_address(xaddr) else {
                    continue;
                };
                let Ok(name) =
                    wsd::computer_name(xaddr, &computer.endpoint, Duration::from_secs(3))
                else {
                    continue;
                };
                let mut shared = state.lock().unwrap();
                shared.place.found(&name, Service::Smb, WSD);
                if shared.place.resolved(&name, Service::Smb, address.clone()) {
                    tell(&mut shared);
                }
                drop(shared);
                named
                    .lock()
                    .unwrap()
                    .insert(computer.endpoint, (name, address));
                return;
            }
        });
    if started.is_err() {
        tracing::warn!("couldn't start a thread to ask a computer its name");
    }
}

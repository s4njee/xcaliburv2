//! Finding peers on the local network, with multicast DNS.
//!
//! The daemon answers when someone asks for `_xsh._udp.local`, and announces itself when its
//! addresses change. Both ends ask only while they look for a peer. Nothing here has a timer that
//! runs at rest, and on Linux the kernel drops what other devices send, so that their traffic does
//! not wake the daemon.
//!
//! The answers are hints. Whoever is at an address proves its identity in the handshake.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_lite::stream::{self, Boxed, StreamExt};
use hickory_proto::op::{Message, MessageType, OpCode, Query};
use hickory_proto::rr::rdata::{A, AAAA, PTR, SRV, TXT};
use hickory_proto::rr::{DNSClass, Name, RData, Record, RecordType};
use iroh::address_lookup::{
    AddressLookup, AddressLookupBuilder, AddressLookupBuilderError, EndpointData, EndpointInfo,
    Error, Item,
};
use iroh::{Endpoint, EndpointId};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;
use tokio::sync::{Notify, watch};
use tokio::task::AbortHandle;
use tokio::time::{Instant, sleep_until, timeout_at};

const PORT: u16 = 5353;
const GROUP_V4: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const GROUP_V6: Ipv6Addr = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 0xfb);
const SERVICE: &str = "_xsh._udp.local.";
/// The fingerprint, in the TXT record.
const USER_DATA: &str = "user-data";
/// How long an answer is good for.
const TTL: Duration = Duration::from_secs(120);
/// When a lookup asks. It stops once the peer has answered.
const ASK: [Duration; 4] = [
    Duration::ZERO,
    Duration::from_millis(250),
    Duration::from_secs(1),
    Duration::from_secs(3),
];
const LOOKUP: Duration = Duration::from_secs(10);
/// Several peers may ask at the same time. One answer is enough for all of them.
const BETWEEN_ANSWERS: Duration = Duration::from_millis(100);
/// What fits in one packet, next to the other records.
const MOST_ADDRESSES: usize = 32;
const MOST_PEERS: usize = 256;
const LARGEST_PACKET: usize = 1472;

#[derive(Debug)]
pub(crate) struct LanLookup {
    pub advertise: bool,
}

impl AddressLookupBuilder for LanLookup {
    fn into_address_lookup(
        self,
        endpoint: &Endpoint,
    ) -> Result<impl AddressLookup, AddressLookupBuilderError> {
        Lan::start(endpoint.id(), self.advertise)
            .map_err(|error| AddressLookupBuilderError::from_err("mdns", error))
    }
}

/// Stops listening when the endpoint is gone.
#[derive(Debug)]
struct Lan {
    shared: Arc<Shared>,
    listening: AbortHandle,
}

#[derive(Debug)]
struct Shared {
    sockets: [Option<UdpSocket>; 2],
    id: EndpointId,
    advertise: bool,
    answer: Mutex<Option<Vec<u8>>>,
    /// The answer has changed.
    announce: Notify,
    peers: Mutex<HashMap<EndpointId, Known>>,
    /// Counts what the listener has learned.
    learned: watch::Sender<u64>,
}

#[derive(Debug, Clone)]
struct Known {
    data: EndpointData,
    heard: Instant,
}

impl Lan {
    fn start(id: EndpointId, advertise: bool) -> io::Result<Self> {
        let v4 = socket(Domain::IPV4);
        let v6 = socket(Domain::IPV6).ok();
        let v4 = if v6.is_some() { v4.ok() } else { Some(v4?) };
        let shared = Arc::new(Shared {
            sockets: [v4, v6],
            id,
            advertise,
            answer: Mutex::default(),
            announce: Notify::new(),
            peers: Mutex::default(),
            learned: watch::Sender::new(0),
        });
        shared.join();
        let listening = tokio::spawn(listen(shared.clone())).abort_handle();
        Ok(Self { shared, listening })
    }
}

impl Drop for Lan {
    fn drop(&mut self) {
        self.listening.abort();
    }
}

impl AddressLookup for Lan {
    fn publish(&self, data: &EndpointData) {
        if !self.shared.advertise {
            return;
        }
        // The addresses have changed, and perhaps the interfaces as well.
        self.shared.join();
        let answer = answer(self.shared.id, data.ip_addrs().copied());
        let mut current = self.shared.answer.lock().unwrap();
        if *current != answer {
            *current = answer;
            self.shared.announce.notify_one();
        }
    }

    fn resolve(&self, id: EndpointId) -> Option<Boxed<Result<Item, Error>>> {
        let started = Instant::now();
        let lookup = Lookup {
            learned: self.shared.learned.subscribe(),
            shared: self.shared.clone(),
            id,
            started,
            told: None,
            asked: 0,
        };
        let found = stream::unfold(lookup, |mut lookup| async move {
            let data = lookup.next().await?;
            let item = Item::new(EndpointInfo::from_parts(lookup.id, data), "mdns", None);
            Some((Ok(item), lookup))
        });
        Some(found.boxed())
    }
}

struct Lookup {
    shared: Arc<Shared>,
    learned: watch::Receiver<u64>,
    id: EndpointId,
    started: Instant,
    told: Option<EndpointData>,
    /// How many of `ASK` are done.
    asked: usize,
}

impl Lookup {
    /// The next addresses that differ from the last ones.
    async fn next(&mut self) -> Option<EndpointData> {
        let end = self.started + LOOKUP;
        loop {
            self.learned.borrow_and_update();
            let known = self.shared.peers.lock().unwrap().get(&self.id).cloned();
            let known = known.filter(|known| known.heard.elapsed() < TTL);
            if let Some(known) = &known
                && self.told.as_ref() != Some(&known.data)
            {
                self.told = Some(known.data.clone());
                return self.told.clone();
            }
            // Addresses from before the lookup may be old, but there is no hurry to ask again.
            let answered = known
                .as_ref()
                .is_some_and(|known| known.heard >= self.started);
            if known.is_some() && self.asked == 0 {
                self.asked = 2;
            }
            let ask = ASK.get(self.asked).filter(|_| !answered);
            let until = ask.map_or(end, |after| self.started + *after);
            match timeout_at(until, self.learned.changed()).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => return None,
                Err(_) if ask.is_none() => return None,
                Err(_) => {
                    self.asked += 1;
                    let question = question();
                    for family in [0, 1] {
                        self.shared.send(family, &question).await;
                    }
                }
            }
        }
    }
}

impl Shared {
    /// Hear the group on every interface. The kernel refuses those that it knows already.
    fn join(&self) {
        let Ok(interfaces) = nix::ifaddrs::getifaddrs() else {
            return;
        };
        for interface in interfaces {
            let address = interface.address.as_ref();
            if let (Some(socket), Some(address)) =
                (&self.sockets[0], address.and_then(|a| a.as_sockaddr_in()))
            {
                let _ = socket.join_multicast_v4(GROUP_V4, address.ip());
            }
            if let (Some(socket), Some(address)) =
                (&self.sockets[1], address.and_then(|a| a.as_sockaddr_in6()))
                && address.scope_id() != 0
            {
                let _ = socket.join_multicast_v6(&GROUP_V6, address.scope_id());
            }
        }
    }

    /// A machine may well have no route for one of the two families.
    async fn send(&self, family: usize, packet: &[u8]) {
        let group = [IpAddr::V4(GROUP_V4), IpAddr::V6(GROUP_V6)][family];
        if let Some(socket) = &self.sockets[family] {
            let _ = socket.send_to(packet, SocketAddr::new(group, PORT)).await;
        }
    }

    async fn send_answer(&self, families: [bool; 2]) {
        let answer = self.answer.lock().unwrap().clone();
        if let Some(answer) = answer {
            for family in [0, 1] {
                if families[family] {
                    self.send(family, &answer).await;
                }
            }
        }
    }

    fn learn(&self, found: Vec<(EndpointId, EndpointData)>) {
        let mut peers = self.peers.lock().unwrap();
        for (id, data) in found {
            if id == self.id {
                continue;
            }
            if peers.len() >= MOST_PEERS && !peers.contains_key(&id) {
                let oldest = peers.iter().min_by_key(|(_, known)| known.heard);
                let oldest = oldest.map(|(id, _)| *id);
                oldest.map(|id| peers.remove(&id));
            }
            let heard = Instant::now();
            peers.insert(id, Known { data, heard });
            self.learned.send_modify(|learned| *learned += 1);
        }
    }
}

async fn listen(shared: Arc<Shared>) {
    let mut buffers = [[0; LARGEST_PACKET]; 2];
    let [v4, v6] = &mut buffers;
    // Who has asked, and when they get an answer.
    let mut asked = [false; 2];
    let mut due: Option<Instant> = None;
    let mut last: Option<Instant> = None;
    loop {
        let heard = tokio::select! {
            packet = receive(&shared.sockets[0], v4) => Some((0, packet)),
            packet = receive(&shared.sockets[1], v6) => Some((1, packet)),
            () = shared.announce.notified() => {
                asked = [true; 2];
                due = Some(Instant::now());
                None
            }
            () = sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => {
                shared.send_answer(std::mem::take(&mut asked)).await;
                last = due.take();
                None
            }
        };
        match heard.and_then(|(family, packet)| Some((family, read(packet)?))) {
            Some((family, Heard::Question)) if shared.advertise => {
                asked[family] = true;
                let earliest = Instant::now() + a_little();
                let next = last.map_or(earliest, |last| earliest.max(last + BETWEEN_ANSWERS));
                due.get_or_insert(next);
            }
            Some((_, Heard::Peers(found))) => shared.learn(found),
            _ => {}
        }
    }
}

async fn receive<'a>(socket: &Option<UdpSocket>, buffer: &'a mut [u8]) -> &'a [u8] {
    let Some(socket) = socket else {
        return std::future::pending().await;
    };
    match socket.recv(buffer).await {
        Ok(length) => &buffer[..length],
        Err(_) => {
            // For example, the interface went down.
            tokio::time::sleep(Duration::from_secs(1)).await;
            &[]
        }
    }
}

/// Not everyone should answer at once. RFC 6762 asks for 20 to 120 ms.
fn a_little() -> Duration {
    let mut random = [0];
    let _ = aws_lc_rs::rand::fill(&mut random);
    Duration::from_millis(20 + u64::from(random[0]) * 100 / 255)
}

fn socket(domain: Domain) -> io::Result<UdpSocket> {
    let socket = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    // The system's own mDNS service has the port as well.
    socket.set_reuse_port(true)?;
    #[cfg(target_os = "linux")]
    let _ = socket.attach_filter(&filter());
    let address: IpAddr = if domain == Domain::IPV4 {
        // Without a route for multicast, this fails, and `Shared::join` still may not.
        let _ = socket.join_multicast_v4(&GROUP_V4, &Ipv4Addr::UNSPECIFIED);
        socket.set_multicast_ttl_v4(16)?;
        Ipv4Addr::UNSPECIFIED.into()
    } else {
        socket.set_only_v6(true)?;
        let _ = socket.join_multicast_v6(&GROUP_V6, 0);
        Ipv6Addr::UNSPECIFIED.into()
    };
    socket.bind(&SocketAddr::new(address, PORT).into())?;
    socket.set_nonblocking(true)?;
    UdpSocket::from_std(socket.into())
}

/// Only lets packets through whose first record is about xsh: `_xsh…`, or the name of a peer and
/// then `_xsh…`. Phones, printers and televisions send several packets a second on some networks.
#[cfg(target_os = "linux")]
fn filter() -> [socket2::SockFilter; 8] {
    // A filter sees the UDP header of 8 bytes first. The DNS header has 12.
    const NAME: u32 = 8 + 12;
    const PEER: u32 = 52;
    let service = u32::from_be_bytes(*b"\x04_xs");
    let op = |code: u32, jt, jf, k| socket2::SockFilter::new(code as u16, jt, jf, k);
    let word = |at| op(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, 0, 0, at);
    let byte = |at| op(libc::BPF_LD | libc::BPF_B | libc::BPF_ABS, 0, 0, at);
    let equal = |to, jt, jf| op(libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K, jt, jf, to);
    let finish = |length| op(libc::BPF_RET | libc::BPF_K, 0, 0, length);
    // Reading past the end drops the packet.
    [
        word(NAME),
        equal(service, 4, 0),
        byte(NAME),
        equal(PEER, 0, 3),
        word(NAME + 1 + PEER),
        equal(service, 0, 1),
        finish(u32::MAX),
        finish(0),
    ]
}

fn service() -> Name {
    Name::from_str(SERVICE).expect("a valid name")
}

/// Peers have their key in base 32 as their name.
fn peer_label(id: EndpointId) -> String {
    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut label = String::new();
    let (mut bits, mut count) = (0u32, 0);
    for byte in id.as_bytes() {
        bits = bits << 8 | u32::from(*byte);
        count += 8;
        while count >= 5 {
            count -= 5;
            label.push(ALPHABET[(bits >> count & 31) as usize].into());
        }
    }
    label.push(ALPHABET[(bits << (5 - count) & 31) as usize].into());
    label
}

fn question() -> Vec<u8> {
    let mut message = Message::new(0, MessageType::Query, OpCode::Query);
    message.add_query(Query::query(service(), RecordType::PTR));
    message.to_vec().expect("a valid question")
}

/// The records of this peer, or nothing while it has no address.
fn answer(id: EndpointId, addresses: impl Iterator<Item = SocketAddr>) -> Option<Vec<u8>> {
    let mut ports = BTreeMap::<u16, Vec<IpAddr>>::new();
    for address in addresses.take(MOST_ADDRESSES) {
        ports.entry(address.port()).or_default().push(address.ip());
    }
    if ports.is_empty() {
        return None;
    }
    let record = |name: &Name, data| Record::from_rdata(name.clone(), TTL.as_secs() as u32, data);
    let label = peer_label(id);
    let name = Name::from_str(&format!("{label}.{SERVICE}")).ok()?;
    let mut message = Message::new(0, MessageType::Response, OpCode::Query);
    message.metadata.authoritative = true;
    message.add_answer(record(&service(), RData::PTR(PTR(name.clone()))));
    for (port, addresses) in ports {
        let host = Name::from_str(&format!("{label}-{port}.local.")).ok()?;
        let target = SRV::new(0, 0, port, host.clone());
        message.add_answer(record(&name, RData::SRV(target)));
        for address in addresses {
            let data = match address {
                IpAddr::V4(address) => RData::A(A(address)),
                IpAddr::V6(address) => RData::AAAA(AAAA(address)),
            };
            message.add_additional(record(&host, data));
        }
    }
    let text = format!("{USER_DATA}={}", crate::fingerprint(id));
    message.add_answer(record(
        &name,
        RData::TXT(TXT::try_new([text.into_bytes()].into_iter()).ok()?),
    ));
    message.to_vec().ok()
}

#[derive(Debug, PartialEq)]
enum Heard {
    Question,
    Peers(Vec<(EndpointId, EndpointData)>),
}

fn read(packet: &[u8]) -> Option<Heard> {
    let message = Message::from_vec(packet).ok()?;
    let service = service();
    let asks = |query: &Query| {
        query.query_type() == RecordType::PTR
            && query.query_class() == DNSClass::IN
            && *query.name() == service
    };
    if message.metadata.message_type == MessageType::Query {
        return message.queries.iter().any(asks).then_some(Heard::Question);
    }
    // A peer has one port for each of its sockets, and each port has a name with addresses.
    let mut hosts = HashMap::<&Name, (EndpointId, u16)>::new();
    for record in &message.answers {
        let RData::SRV(target) = &record.data else {
            continue;
        };
        if record.name.base_name() == service
            && let Some(label) = record.name.iter().next()
            && let Ok(label) = std::str::from_utf8(label)
            && let Ok(id) = EndpointId::from_str(label)
        {
            hosts.insert(&target.target, (id, target.port));
        }
    }
    let mut peers = BTreeMap::<EndpointId, Vec<SocketAddr>>::new();
    for record in &message.additionals {
        let address = match &record.data {
            RData::A(address) => IpAddr::V4(address.0),
            RData::AAAA(address) => IpAddr::V6(address.0),
            _ => continue,
        };
        if let Some((id, port)) = hosts.get(&record.name) {
            let addresses = peers.entry(*id).or_default();
            if addresses.len() < MOST_ADDRESSES {
                addresses.push(SocketAddr::new(address, *port));
            }
        }
    }
    let peers = peers.into_iter().map(|(id, mut addresses)| {
        addresses.sort_unstable();
        addresses.dedup();
        let data = addresses.into_iter().map(iroh::TransportAddr::Ip);
        (id, EndpointData::from_iter(data))
    });
    let peers: Vec<_> = peers.collect();
    (!peers.is_empty()).then_some(Heard::Peers(peers))
}

#[cfg(test)]
#[path = "mdns_tests.rs"]
mod tests;

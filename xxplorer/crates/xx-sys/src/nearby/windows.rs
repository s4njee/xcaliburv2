//! The computers nearby on Windows (WIN-N06): what they announce for SMB, NFS, SFTP and xs, as
//! Windows' own DNS service hears it, feeding one [`Neighbourhood`]. Windows PCs announce themselves
//! only through WS-Discovery, which would need a hole in the firewall here, so they aren't found.
//!
//! The service goes on asking by itself and passes on every answer, also that a computer takes its
//! announcement back. One that is switched off says nothing, so each is kept only for as long as its
//! announcement holds. Shortly before that ends, and when this computer gets other addresses, the
//! search starts anew, and what doesn't answer goes.

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, ToSocketAddrs};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use xx_winapi::service_browse::{self, Browse, Data, Holds, Record};

use super::{Computer, Neighbourhood, Service};

/// `None` tells the kind of machine.
const SERVICES: [Option<Service>; 6] = [
    Some(Service::Smb),
    Some(Service::Nfs),
    Some(Service::Sftp),
    Some(Service::Xs),
    Some(Service::XsHelper),
    None,
];
/// How long the computers have to answer a new search.
const ANSWER: Duration = Duration::from_secs(10);
const SOON: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_secs(30);
/// Lookups at a time. Anyone can announce any number of names.
const LOOKUPS: usize = 32;

type Key = (String, Service);

enum Event {
    /// What a search heard, with the search's number.
    Heard(u32, Option<Service>, std::io::Result<Vec<Record>>),
    Resolved(Key, At, Option<String>),
    AddressesChanged,
}

/// Where an announcement says a service is.
#[derive(Clone, Debug, PartialEq, Eq)]
struct At {
    host: String,
    port: u16,
    ip: Option<Ipv4Addr>,
    path: Option<String>,
}

/// Call `on_change` with the computers nearby whenever they change, from a thread of its own, for as
/// long as the app runs.
pub fn watch(on_change: impl Fn(Vec<Computer>) + Send + 'static) -> std::io::Result<()> {
    let (events, heard) = channel();
    std::thread::Builder::new()
        .name("nearby".into())
        .spawn(move || {
            let told = events.clone();
            let changes = service_browse::when_addresses_change(move || {
                let _ = told.send(Event::AddressesChanged);
            });
            if let Err(error) = changes {
                tracing::info!("not told when this computer's addresses change: {error}");
            }
            Nearby::new(service_browse::computer_name(), events).run(&heard, on_change);
        })
        .map(drop)
}

struct Nearby {
    place: Neighbourhood,
    /// How long each announcement holds.
    until: HashMap<Key, Instant>,
    at: HashMap<Key, At>,
    looking_up: HashSet<Key>,
    /// The searches under way, their number, and when they began.
    searches: Vec<Browse>,
    number: u32,
    began: Instant,
    /// A search failed or an address changed: begin anew then.
    again: Option<Instant>,
    events: Sender<Event>,
}

impl Nearby {
    fn new(own: Option<String>, events: Sender<Event>) -> Self {
        Self {
            place: Neighbourhood::resolving(own),
            until: HashMap::new(),
            at: HashMap::new(),
            looking_up: HashSet::new(),
            searches: Vec::new(),
            number: 0,
            began: Instant::now(),
            again: None,
            events,
        }
    }

    fn run(mut self, heard: &Receiver<Event>, on_change: impl Fn(Vec<Computer>)) {
        let mut listed = Vec::new();
        self.search(Instant::now());
        loop {
            let now = Instant::now();
            if self.search_is_due(now) {
                self.search(now);
            }
            self.forget(now);
            let computers = self.place.computers();
            if computers != listed {
                on_change(computers.clone());
                listed = computers;
            }
            let event = match self.next(now) {
                Some(at) => heard.recv_timeout(at.saturating_duration_since(now)),
                None => heard.recv().map_err(RecvTimeoutError::from),
            };
            match event {
                Ok(event) => self.take(event, Instant::now()),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// Search anew. The old searches stop.
    fn search(&mut self, now: Instant) {
        self.number += 1;
        self.began = now;
        self.again = None;
        self.searches.clear();
        for service in SERVICES {
            let (events, number) = (self.events.clone(), self.number);
            let kind = service.map_or("_device-info._tcp", Service::kind);
            match service_browse::browse(kind, move |answer| {
                let _ = events.send(Event::Heard(number, service, answer));
            }) {
                Ok(search) => self.searches.push(search),
                Err(error) => {
                    tracing::debug!("not looking for {kind}: {error}");
                    self.again = Some(now + RETRY);
                }
            }
        }
    }

    /// The first announcement that ends, and whether the computers were just asked again.
    fn ending(&self) -> Option<(Instant, bool)> {
        let end = *self.until.values().min()?;
        Some((end, self.began + ANSWER >= end))
    }

    fn search_is_due(&self, now: Instant) -> bool {
        self.again.is_some_and(|at| at <= now)
            || (self.ending()).is_some_and(|(end, asked)| !asked && end <= now + ANSWER)
    }

    /// When there is something to do without an event.
    fn next(&self, now: Instant) -> Option<Instant> {
        let ending = self.ending().map(|(end, asked)| match asked {
            true => end,
            false => end.checked_sub(ANSWER).unwrap_or(now),
        });
        ending.into_iter().chain(self.again).min()
    }

    fn forget(&mut self, now: Instant) {
        let ended: Vec<Key> = (self.until.iter())
            .filter(|(_, until)| **until <= now)
            .map(|(key, _)| key.clone())
            .collect();
        for key in ended {
            self.lose(&key);
        }
    }

    fn lose(&mut self, key: &Key) {
        self.until.remove(key);
        self.at.remove(key);
        self.place.lost(&key.0, key.1, 0);
    }

    fn take(&mut self, event: Event, now: Instant) {
        match event {
            Event::Heard(number, ..) if number != self.number => {}
            Event::Heard(_, service, Ok(records)) => self.hear(service, &records, now),
            Event::Heard(_, _, Err(error)) => {
                tracing::debug!("a search for computers nearby ended: {error}");
                self.again.get_or_insert(now + RETRY);
            }
            Event::Resolved(key, at, address) => {
                self.looking_up.remove(&key);
                match self.at.get(&key) {
                    Some(newer) if *newer != at => self.look_up(key),
                    Some(_) => match address {
                        Some(address) => {
                            self.place.resolved(&key.0, key.1, address);
                        }
                        // Looked up again when it is next announced.
                        None => {
                            self.at.remove(&key);
                        }
                    },
                    None => {}
                }
            }
            Event::AddressesChanged => {
                // Perhaps another network: what is still here answers. Several come at a time.
                for until in self.until.values_mut() {
                    *until = (*until).min(now + ANSWER + SOON);
                }
                self.ask_again(now);
            }
        }
    }

    /// Search anew once no more of what led to it comes, for which Windows also forgets what was
    /// taken back.
    fn ask_again(&mut self, now: Instant) {
        self.again = Some(now + SOON);
    }

    fn hear(&mut self, service: Option<Service>, records: &[Record], now: Instant) {
        let kind = service.map_or("_device-info._tcp", Service::kind);
        for record in records {
            let Data::Service(full) = &record.data else {
                continue;
            };
            let Some(name) = name_of(full, kind) else {
                continue;
            };
            let of = |record: &&Record| record.name.eq_ignore_ascii_case(full);
            let lines = (records.iter().filter(of)).find_map(|record| match &record.data {
                Data::Text(lines) => Some(lines),
                _ => None,
            });
            let value = |key: &str| {
                lines?.iter().find_map(|line| {
                    let (name, value) = line.split_once('=')?;
                    (name.eq_ignore_ascii_case(key)).then(|| value.to_owned())
                })
            };
            let Some(service) = service else {
                if let Some(model) = value("model") {
                    self.place.model(name, model);
                }
                continue;
            };
            let key = (name.to_owned(), service);
            let until = match record.holds {
                Holds::For(time) => now + time,
                Holds::Gone => {
                    self.lose(&key);
                    continue;
                }
                Holds::PerhapsGone => {
                    self.ask_again(now);
                    // It goes unless it answers.
                    if let Some(until) = self.until.get_mut(&key) {
                        *until = (*until).min(now + ANSWER + SOON);
                    }
                    continue;
                }
            };
            self.place.found(name, service, 0);
            self.until.insert(key.clone(), until);
            let Some((host, port)) =
                (records.iter().filter(of)).find_map(|record| match &record.data {
                    Data::At { host, port } => Some((host.clone(), *port)),
                    _ => None,
                })
            else {
                continue;
            };
            let ip = records.iter().find_map(|record| match record.data {
                Data::Address(ip) if record.name.eq_ignore_ascii_case(&host) => Some(ip),
                _ => None,
            });
            let path = value("path");
            let at = At {
                host,
                port,
                ip,
                path,
            };
            if self.at.get(&key) != Some(&at) {
                self.at.insert(key.clone(), at);
                self.look_up(key);
            }
        }
    }

    /// Find the address of a service on a thread of its own, so that a slow one doesn't hold the
    /// others up.
    fn look_up(&mut self, key: Key) {
        let Some(at) = self.at.get(&key).cloned() else {
            return;
        };
        if self.looking_up.contains(&key) {
            return;
        }
        if self.looking_up.len() >= LOOKUPS {
            // It is announced again.
            self.at.remove(&key);
            return;
        }
        let (events, asked) = (self.events.clone(), key.clone());
        let started = std::thread::Builder::new()
            .name("nearby-address".into())
            .spawn(move || {
                let address = address(&asked, &at);
                let _ = events.send(Event::Resolved(asked, at, address));
            });
        match started {
            Ok(_) => {
                self.looking_up.insert(key);
            }
            Err(_) => {
                self.at.remove(&key);
            }
        }
    }
}

/// `FREYA` of `FREYA._smb._tcp.local`.
fn name_of<'a>(full: &'a str, kind: &str) -> Option<&'a str> {
    let end = format!(".{kind}.local");
    let full = full.trim_end_matches('.');
    let at = full.len().checked_sub(end.len())?;
    let name = full.get(..at)?;
    (at > 0 && full.get(at..)?.eq_ignore_ascii_case(&end)).then_some(name)
}

/// Where a service is, as Connect to Server opens it. By the host's name if this computer can look
/// it up, so that the address outlives a new lease, else where it is now.
fn address((name, service): &Key, at: &At) -> Option<String> {
    let ip = at.ip.map(|ip| ip.to_string());
    if *service == Service::XsHelper {
        // The port is xs-helper's own, not SSH's.
        let host = super::xs_host(name, ip.as_deref().unwrap_or(&at.host));
        return super::ssh_address(true, &host, 0);
    }
    if !super::plain_host(&at.host) {
        return None;
    }
    let known = std::env::var_os("XX_NOLOOKUP").is_none() && (at.host.as_str(), at.port)
        .to_socket_addrs()
        .is_ok_and(|mut found| found.next().is_some());
    let host = if known { &at.host } else { ip.as_ref()? };
    if Service::ALL_SSH.contains(service) {
        return super::ssh_address(*service == Service::Xs, host, at.port);
    }
    Some(super::resolved_address(
        *service,
        host,
        at.port,
        at.path.as_deref(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn announced(name: &str, kind: &str, holds: Holds, ip: [u8; 4]) -> Vec<Record> {
        let full = format!("{name}.{kind}.local");
        let record = |name: &str, data| Record {
            name: name.to_owned(),
            holds,
            data,
        };
        vec![
            record(&format!("{kind}.local"), Data::Service(full.clone())),
            record(
                &full,
                Data::At {
                    host: "xx-no-such-host.invalid".into(),
                    port: 2222,
                },
            ),
            record(&full, Data::Text(vec!["path=/srv".into()])),
            record("xx-no-such-host.invalid", Data::Address(ip.into())),
        ]
    }

    /// It is listed with its address, moves, and goes when it says so or no longer answers.
    #[test]
    fn a_computer_comes_and_goes() {
        let (events, heard) = channel();
        let mut nearby = Nearby::new(Some("ME".into()), events);
        let now = Instant::now();
        let sftp = Some(Service::Sftp);
        let listed = |nearby: &mut Nearby, records: &[Record], wait: bool| {
            nearby.hear(sftp, records, now);
            if wait {
                let event = heard.recv_timeout(Duration::from_secs(60)).unwrap();
                nearby.take(event, now);
            }
            (nearby.place.computers().into_iter())
                .map(|computer| (computer.name, computer.remote.unwrap().address.unwrap()))
                .collect::<Vec<_>>()
        };
        let kind = Service::Sftp.kind();
        let two_minutes = Holds::For(Duration::from_secs(120));
        let here = |at: &str| vec![("Sam's box v2.1".to_owned(), format!("sftp://{at}:2222"))];
        let first = announced("Sam's box v2.1", kind, two_minutes, [10, 0, 0, 1]);
        assert_eq!(listed(&mut nearby, &first, true), here("10.0.0.1"));
        // The same again isn't looked up again; this computer isn't listed.
        assert_eq!(listed(&mut nearby, &first, false), here("10.0.0.1"));
        let me = announced("me", kind, two_minutes, [10, 0, 0, 9]);
        assert_eq!(listed(&mut nearby, &me, true), here("10.0.0.1"));
        let moved = announced("Sam's box v2.1", kind, two_minutes, [10, 0, 0, 2]);
        assert_eq!(listed(&mut nearby, &moved, true), here("10.0.0.2"));
        let gone = announced("Sam's box v2.1", kind, Holds::Gone, [10, 0, 0, 2]);
        assert_eq!(listed(&mut nearby, &gone, false), []);
        assert_eq!(listed(&mut nearby, &moved, true), here("10.0.0.2"));

        // It may have left: it is asked for, and stays if it answers.
        let perhaps = announced("Sam's box v2.1", kind, Holds::PerhapsGone, [10, 0, 0, 2]);
        assert_eq!(listed(&mut nearby, &perhaps, false), here("10.0.0.2"));
        assert!(nearby.search_is_due(now + SOON));
        assert_eq!(nearby.until.values().min(), Some(&(now + ANSWER + SOON)));
        nearby.again = None;
        assert_eq!(listed(&mut nearby, &moved, false), here("10.0.0.2"));

        // Its announcement ends. Shortly before that it is asked for again.
        nearby.began = now;
        let later = |seconds| now + Duration::from_secs(seconds);
        assert_eq!(nearby.next(now), Some(later(110)));
        assert!(!nearby.search_is_due(later(109)));
        assert!(nearby.search_is_due(later(110)));
        nearby.began = later(110);
        assert!(!nearby.search_is_due(later(111)));
        assert_eq!(nearby.next(later(111)), Some(later(120)));
        nearby.forget(later(119));
        assert_eq!(nearby.place.computers().len(), 1);
        nearby.forget(later(120));
        assert_eq!(nearby.place.computers(), []);
    }

    #[test]
    fn odd_names_are_refused() {
        let kind = Service::Smb.kind();
        assert_eq!(name_of("A.b._SMB._tcp.local.", kind), Some("A.b"));
        for full in [
            "._smb._tcp.local",
            "_smb._tcp.local",
            "é",
            "x._nfs._tcp.local",
        ] {
            assert_eq!(name_of(full, kind), None, "{full}");
        }
        for host in ["", "-oProxyCommand", "a/b", "a@b", "a\\b", "a b"] {
            let at = At {
                host: host.into(),
                port: 445,
                ip: Some(Ipv4Addr::LOCALHOST),
                path: None,
            };
            assert_eq!(address(&("x".into(), Service::Smb), &at), None, "{host}");
        }
    }
}

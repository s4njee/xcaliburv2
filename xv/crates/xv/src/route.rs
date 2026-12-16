//! Finding a saved host by its identity wherever it is (BL-102), and the fastest path to it
//! (BL-103).
//!
//! A saved host is tried at every address it was last seen at and every address an xv server
//! announces for its fingerprint over mDNS, all at once. Each try is a transport handshake only
//! (client-core's `probe`), which proves the host's identity and measures the round trip without
//! starting a session. The fastest route wins; a wired one wins a near tie. Every answering route
//! is remembered in `routes.json` beside `hosts.json`.

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use xv_viewer::core::discovery;

use crate::iface::{self, Kind};

/// How long other routes may still answer after the first one does.
const SETTLE: Duration = Duration::from_millis(150);
const PROBE_TIMEOUT: Duration = Duration::from_millis(1500);
/// How long addresses found by mDNS get once a route is already in hand: a better route answers
/// quickly or not at all.
const SECOND_ROUND: Duration = Duration::from_millis(300);
/// mDNS browse time while the known addresses are tried.
const BROWSE: Duration = Duration::from_millis(800);
/// Routes remembered per host, and for how long.
const KEEP: usize = 8;
const KEEP_SECS: u64 = 30 * 86_400;

/// One address a host answered at.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Seen {
    pub addr: String,
    /// Unix seconds.
    pub last_ok: u64,
    pub rtt_us: u64,
    /// The local interface used, and its kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    #[serde(default = "unknown")]
    pub kind: Kind,
}

fn unknown() -> Kind {
    Kind::Unknown
}

/// `routes.json`: fingerprint → routes, most recent first.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Routes {
    #[serde(flatten)]
    pub hosts: BTreeMap<String, Vec<Seen>>,
    #[serde(skip)]
    dir: PathBuf,
}

impl Routes {
    pub fn load(viewer_dir: &Path) -> Self {
        let mut routes: Routes = std::fs::read(viewer_dir.join("routes.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        routes.dir = viewer_dir.to_path_buf();
        routes
    }

    pub fn of(&self, fingerprint: &str) -> &[Seen] {
        self.hosts.get(fingerprint).map_or(&[], Vec::as_slice)
    }

    /// The most recent route, for `xv hosts`.
    pub fn last(&self, fingerprint: &str) -> Option<&Seen> {
        self.of(fingerprint).first()
    }

    fn note(&mut self, fingerprint: &str, routes: &[Route]) {
        let now = now();
        let list = self.hosts.entry(fingerprint.to_string()).or_default();
        // The chosen route first, then the others that answered, then older ones.
        for r in routes.iter().rev() {
            list.retain(|s| s.addr != r.addr);
            list.insert(
                0,
                Seen {
                    addr: r.addr.clone(),
                    last_ok: now,
                    rtt_us: r.rtt.as_micros() as u64,
                    via: r.via.clone(),
                    kind: r.kind,
                },
            );
        }
        list.retain(|s| now.saturating_sub(s.last_ok) < KEEP_SECS);
        list.truncate(KEEP);
    }

    /// Records `chosen` and the other routes that answered with it, most recent first.
    pub fn remember(&mut self, fingerprint: &str, chosen: &Route, others: &[Route]) -> Result<()> {
        let mut all = vec![chosen.clone()];
        all.extend(others.iter().filter(|r| r.addr != chosen.addr).cloned());
        self.note(fingerprint, &all);
        crate::config::create_private_dir(&self.dir)?;
        let tmp = self.dir.join(".routes.json.next");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&self.hosts)?)?;
        std::fs::rename(tmp, self.dir.join("routes.json"))?;
        Ok(())
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// A route that answered with the right identity.
#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    pub addr: String,
    pub rtt: Duration,
    pub via: Option<String>,
    pub kind: Kind,
}

impl Route {
    /// "via enp20s0u1, wired, 0.4 ms"
    pub fn describe(&self) -> String {
        let ms = self.rtt.as_secs_f64() * 1000.0;
        let rtt = if ms < 10.0 {
            format!("{ms:.1} ms")
        } else {
            format!("{ms:.0} ms")
        };
        match &self.via {
            Some(_) if self.kind == Kind::Loopback => format!("on this machine, {rtt}"),
            Some(via) => format!("via {via}, {}, {rtt}", self.kind.name()),
            None => rtt,
        }
    }
}

/// What `--via` asks for.
#[derive(Debug, Clone, PartialEq)]
pub enum Via {
    /// Only this address.
    Address(String),
    /// Only routes through this local interface.
    Interface(String),
}

impl Via {
    pub fn parse(text: &str) -> Via {
        let is_interface = if_addrs::get_if_addrs()
            .map(|l| l.iter().any(|i| i.name == text))
            .unwrap_or(false);
        if is_interface {
            Via::Interface(text.to_string())
        } else {
            Via::Address(crate::addr::with_port(text, crate::cli::CONTROL_PORT))
        }
    }
}

/// The outcome of looking for a host.
#[derive(Debug)]
pub enum Found {
    /// Routes with the right identity, best first.
    Routes(Vec<Route>),
    /// Nothing with this identity answered; these addresses answered as someone else.
    Others(Vec<(String, String)>),
    /// Nothing answered at all.
    Nothing(Vec<String>),
}

/// Looks for the host with `fingerprint`, starting from `known` addresses.
pub fn find(
    fingerprint: &str,
    known: &[String],
    viewer_dir: &Path,
    via: Option<&Via>,
    browse: bool,
) -> Found {
    find_in(
        fingerprint,
        known,
        viewer_dir,
        via,
        browse,
        PROBE_TIMEOUT * 2,
    )
}

pub(crate) fn find_in(
    fingerprint: &str,
    known: &[String],
    viewer_dir: &Path,
    via: Option<&Via>,
    browse: bool,
    budget: Duration,
) -> Found {
    let started = std::time::Instant::now();
    let mut candidates: Vec<String> = Vec::new();
    let add = |list: &mut Vec<String>, a: &str| {
        let a = crate::addr::with_port(a, crate::cli::CONTROL_PORT);
        if !list.contains(&a) {
            list.push(a);
        }
    };
    match via {
        Some(Via::Address(a)) => add(&mut candidates, a),
        _ => {
            for a in known {
                add(&mut candidates, a);
            }
            for s in Routes::load(viewer_dir).of(fingerprint) {
                add(&mut candidates, &s.addr);
            }
        }
    }
    let announced = (browse && !matches!(via, Some(Via::Address(_)))).then(|| {
        let fp = fingerprint.to_string();
        std::thread::spawn(move || announced_for(&fp, BROWSE.min(budget)))
    });

    let mut answers = probe(&candidates, viewer_dir, PROBE_TIMEOUT.min(budget));
    let mut routes = matching(fingerprint, &answers, via);
    // A wired route needs no search for a better one; otherwise also try what mDNS found.
    let settled = routes
        .first()
        .is_some_and(|r| r.kind.rank() <= Kind::Wired.rank());
    if let Some(handle) = announced
        && !settled
    {
        let more: Vec<String> = handle
            .join()
            .unwrap_or_default()
            .into_iter()
            .filter(|a| !candidates.contains(a))
            .collect();
        if !more.is_empty() {
            let wait = match routes.first() {
                Some(best) => SECOND_ROUND.max(best.rtt * 3),
                None => PROBE_TIMEOUT,
            };
            let time_left = budget.saturating_sub(started.elapsed());
            if !time_left.is_zero() {
                answers.extend(probe(&more, viewer_dir, wait.min(time_left)));
            }
            candidates.extend(more);
            routes = matching(fingerprint, &answers, via);
        }
    }
    if !routes.is_empty() {
        return Found::Routes(routes);
    }
    let others: Vec<(String, String)> = answers
        .iter()
        .filter_map(|(a, r)| r.as_ref().ok().map(|p| (a.clone(), p.fingerprint.clone())))
        .collect();
    if others.is_empty() {
        Found::Nothing(candidates)
    } else {
        Found::Others(others)
    }
}

type Answer = (String, Result<xv_viewer::core::Probe, String>);

fn probe(addresses: &[String], viewer_dir: &Path, timeout: Duration) -> Vec<Answer> {
    if addresses.is_empty() {
        return Vec::new();
    }
    match xv_viewer::core::probe(addresses, viewer_dir, SETTLE, timeout) {
        Ok(list) => list,
        Err(e) => {
            tracing::debug!("route probe: {e:#}");
            Vec::new()
        }
    }
}

/// Routes answering as `fingerprint`, through the `--via` interface if one is given, best first.
fn matching(fingerprint: &str, answers: &[Answer], via: Option<&Via>) -> Vec<Route> {
    let mut routes: Vec<Route> = answers
        .iter()
        .filter_map(|(addr, r)| {
            let p = r.as_ref().ok()?;
            if !p.fingerprint.eq_ignore_ascii_case(fingerprint) {
                return None;
            }
            let local = iface::towards(p.addr);
            if let Some(Via::Interface(want)) = via
                && local.as_ref().is_none_or(|i| &i.name != want)
            {
                return None;
            }
            Some(Route {
                addr: addr.clone(),
                rtt: p.rtt,
                kind: local.as_ref().map_or(Kind::Unknown, |i| i.kind),
                via: local.map(|i| i.name),
            })
        })
        .collect();
    rank(&mut routes);
    routes
}

/// Fastest first, except that a route within 25% (plus half a millisecond) of the fastest is
/// preferred when its link kind ranks better: wired beats Wi-Fi on a near tie.
/// Virtual bridges come last whatever their speed.
pub fn rank(routes: &mut [Route]) {
    let virtual_ = |r: &Route| r.kind == Kind::Virtual;
    let Some(best) = routes.iter().filter(|r| !virtual_(r)).map(|r| r.rtt).min() else {
        routes.sort_by_key(|r| r.rtt);
        return;
    };
    let near = best + best / 4 + Duration::from_micros(500);
    routes.sort_by_key(|r| (virtual_(r), r.rtt > near, r.kind.rank(), r.rtt));
}

/// Addresses xv servers announce with this fingerprint in their `fp` TXT record: where the
/// announcement came from, and every address listed in its `addrs` record, which reaches links
/// that multicast does not cross.
fn announced_for(fingerprint: &str, wait: Duration) -> Vec<String> {
    let mut out = Vec::new();
    for d in discovery::browse_service(crate::cli::MDNS_SERVICE, wait) {
        if !d
            .txt
            .get("fp")
            .is_some_and(|fp| fp.eq_ignore_ascii_case(fingerprint))
        {
            continue;
        }
        let Ok(at) = d.addr.parse::<SocketAddr>() else {
            continue;
        };
        let listed = d
            .txt
            .get("addrs")
            .map(|s| s.split(',').filter_map(|a| a.trim().parse::<IpAddr>().ok()))
            .into_iter()
            .flatten();
        for ip in std::iter::once(at.ip()).chain(listed) {
            let addr = SocketAddr::new(ip, at.port()).to_string();
            if dialable(ip) && !out.contains(&addr) {
                out.push(addr);
            }
        }
    }
    out
}

/// Link-local IPv6 needs a scope that an announcement does not carry.
fn dialable(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V6(v6) => v6.segments()[0] & 0xffc0 != 0xfe80,
        IpAddr::V4(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(addr: &str, ms: f64, kind: Kind) -> Route {
        Route {
            addr: addr.into(),
            rtt: Duration::from_secs_f64(ms / 1000.0),
            via: None,
            kind,
        }
    }

    #[test]
    fn wired_wins_a_near_tie_and_speed_wins_otherwise() {
        let mut routes = vec![r("wifi", 3.0, Kind::Wifi), r("wire", 3.5, Kind::Wired)];
        rank(&mut routes);
        assert_eq!(routes[0].addr, "wire");
        let mut routes = vec![r("wifi", 3.0, Kind::Wifi), r("wire", 30.0, Kind::Wired)];
        rank(&mut routes);
        assert_eq!(routes[0].addr, "wifi");
        let mut routes = vec![r("wifi", 6.0, Kind::Wifi), r("wire", 0.4, Kind::Wired)];
        rank(&mut routes);
        assert_eq!(routes[0].addr, "wire");
        let mut routes = vec![r("bridge", 0.1, Kind::Virtual), r("wifi", 9.0, Kind::Wifi)];
        rank(&mut routes);
        assert_eq!(routes[0].addr, "wifi");
    }

    #[test]
    fn remembers_the_chosen_route_first_and_keeps_a_few() {
        let dir = tempfile::tempdir().unwrap();
        let mut routes = Routes::load(dir.path());
        for i in 0..12 {
            let chosen = r(&format!("10.0.0.{i}:47810"), 1.0, Kind::Wired);
            routes.remember("fp", &chosen, &[]).unwrap();
        }
        let routes = Routes::load(dir.path());
        assert_eq!(routes.of("fp").len(), KEEP);
        assert_eq!(routes.last("fp").unwrap().addr, "10.0.0.11:47810");
        let mut routes = Routes::load(dir.path());
        let a = r("a:1", 1.0, Kind::Wired);
        let b = r("b:1", 2.0, Kind::Wifi);
        routes.remember("fp", &b, std::slice::from_ref(&a)).unwrap();
        let list = Routes::load(dir.path());
        assert_eq!(list.of("fp")[0].addr, "b:1");
        assert_eq!(list.of("fp")[1].addr, "a:1");
    }

    #[test]
    fn via_tells_interfaces_from_addresses() {
        assert_eq!(
            Via::parse("192.168.1.84"),
            Via::Address("192.168.1.84:47810".into())
        );
        #[cfg(target_os = "linux")]
        assert_eq!(Via::parse("lo"), Via::Interface("lo".into()));
    }
}

//! Read-only network traffic measurements, link tests and path diagnostics. The proc root can
//! point to a recorded tree for interface sampling.

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod traffic;

#[cfg(target_os = "linux")]
mod traffic_linux;
#[cfg(target_os = "macos")]
mod traffic_macos;

#[cfg(target_os = "linux")]
pub use traffic_linux::TrafficSample;
#[cfg(target_os = "macos")]
pub use traffic_macos::TrafficSample;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use traffic::{Peer, ProcessTraffic, TrafficRates, TrafficReport};

pub mod diag;
pub mod hosts;
pub mod linktest;
pub mod path;
pub mod rate;
pub mod resolver;
pub mod schedule;
pub mod ui;

use std::collections::BTreeMap;
#[cfg(target_os = "linux")]
use std::fs;
use std::io;
use std::path::Path;
use std::time::Instant;

use serde::Serialize;

#[derive(Debug)]
struct Counters {
    received: u64,
    sent: u64,
}

/// Cumulative interface counters read from one network namespace at a point in time.
#[derive(Debug)]
pub struct InterfaceSample {
    at: Instant,
    counters: BTreeMap<String, Counters>,
}

#[derive(Debug, Serialize)]
pub struct InterfaceRate<'a> {
    pub interface: &'a str,
    pub receive_bytes_per_second: Option<f64>,
    pub send_bytes_per_second: Option<f64>,
}

impl InterfaceSample {
    /// Read Linux interface counters under `proc_root`, normally `/proc`.
    pub fn read(proc_root: &Path) -> io::Result<Self> {
        #[cfg(target_os = "linux")]
        {
            let source = fs::read_to_string(proc_root.join("net/dev"))?;
            let at = Instant::now();
            let counters = parse_counters(&source)?;
            Ok(Self { at, counters })
        }
        #[cfg(target_os = "macos")]
        {
            let _ = proc_root;
            let raw = traffic_macos::read_interface_counters()?;
            let at = Instant::now();
            let counters = raw
                .into_iter()
                .map(|(name, (received, sent))| (name, Counters { received, sent }))
                .collect();
            Ok(Self { at, counters })
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = proc_root;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "interface sampling requires Linux or macOS",
            ))
        }
    }

    /// Return rates for interfaces in this sample. A missing baseline or reset gives an unknown
    /// rate for the affected counter.
    pub fn rates_since(&self, previous: &Self) -> Vec<InterfaceRate<'_>> {
        let elapsed = self.at.saturating_duration_since(previous.at).as_secs_f64();
        self.counters
            .iter()
            .map(|(interface, current)| {
                let baseline = previous.counters.get(interface);
                InterfaceRate {
                    interface,
                    receive_bytes_per_second: baseline
                        .and_then(|old| rate(current.received, old.received, elapsed)),
                    send_bytes_per_second: baseline
                        .and_then(|old| rate(current.sent, old.sent, elapsed)),
                }
            })
            .collect()
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn totals_since(&self, previous: &Self) -> TrafficRates {
        if !self.counters.keys().eq(previous.counters.keys()) || self.counters.is_empty() {
            return TrafficRates::default();
        }
        let rates = self.rates_since(previous);
        TrafficRates {
            download_bytes_per_second: rates.iter().map(|rate| rate.receive_bytes_per_second).sum(),
            upload_bytes_per_second: rates.iter().map(|rate| rate.send_bytes_per_second).sum(),
        }
    }
}

fn rate(current: u64, previous: u64, elapsed: f64) -> Option<f64> {
    let bytes = current.checked_sub(previous)?;
    (elapsed > 0.0).then(|| bytes as f64 / elapsed)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_counters(source: &str) -> io::Result<BTreeMap<String, Counters>> {
    let mut lines = source.lines();
    if lines.nth(1).is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "missing interface headers in net/dev",
        ));
    }
    lines.map(parse_interface).collect()
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_interface(line: &str) -> io::Result<(String, Counters)> {
    let invalid_row = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid interface row in net/dev",
        )
    };
    let (name, data) = line.rsplit_once(':').ok_or_else(invalid_row)?;
    let name = name.trim();
    if name.is_empty() {
        return Err(invalid_row());
    }
    let mut fields = data.split_whitespace();
    let received = fields.next().and_then(|field| field.parse().ok());
    let sent = fields.nth(7).and_then(|field| field.parse().ok());
    let (received, sent) = received.zip(sent).ok_or_else(invalid_row)?;
    Ok((name.to_owned(), Counters { received, sent }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn rates_keep_idle_counters_distinct_from_missing_and_reset_counters() {
        let at = Instant::now();
        let previous = InterfaceSample {
            at,
            counters: parse_counters(concat!(
                "Inter-| Receive | Transmit\n",
                " face | bytes packets errs drop fifo frame compressed multicast | bytes\n",
                "  lan0: 100 8 0 0 0 0 0 9 400 3 0 0 0 0 0 0\n",
                "  old0: 800 8 0 0 0 0 0 9 200 2 0 0 0 0 0 0\n",
                "  reset0: 800 8 0 0 0 0 0 9 200 2 0 0 0 0 0 0\n",
            ))
            .unwrap(),
        };
        let current = InterfaceSample {
            at: at + Duration::from_secs(2),
            counters: parse_counters(concat!(
                "Inter-| Receive | Transmit\n",
                " face | bytes packets errs drop fifo frame compressed multicast | bytes\n",
                "  lan0: 100 8 0 0 0 0 0 9 640 5 0 0 0 0 0 0\n",
                "  new0: 100 1 0 0 0 0 0 0 20 1 0 0 0 0 0 0\n",
                "  reset0: 40 1 0 0 0 0 0 0 220 3 0 0 0 0 0 0\n",
            ))
            .unwrap(),
        };
        let rates = current.rates_since(&previous);
        assert_eq!(rates.len(), 3);
        assert_eq!(rates[0].interface, "lan0");
        assert_eq!(rates[0].receive_bytes_per_second, Some(0.0));
        assert_eq!(rates[0].send_bytes_per_second, Some(120.0));
        assert_eq!(rates[1].interface, "new0");
        assert_eq!(rates[1].receive_bytes_per_second, None);
        assert_eq!(rates[1].send_bytes_per_second, None);
        assert_eq!(rates[2].interface, "reset0");
        assert_eq!(rates[2].receive_bytes_per_second, None);
        assert_eq!(rates[2].send_bytes_per_second, Some(10.0));
        assert_eq!(
            previous.rates_since(&current)[0].send_bytes_per_second,
            None
        );
        assert_eq!(rate(2, 1, 0.0), None);
    }

    #[test]
    fn rejects_an_unreadable_counter() {
        let error = parse_interface("eth0: 20 0 0 0 0 0 0 0 unknown").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}

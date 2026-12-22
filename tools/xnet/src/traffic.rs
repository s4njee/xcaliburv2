use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::net::IpAddr;
use std::path::Path;
use std::time::Instant;

use serde::Serialize;
use x_sockets::{
    InetSocket, ProcessId, SocketId, SocketOwners, Transport, inet_sockets, socket_owners,
};

use crate::{InterfaceSample, rate};

/// Input to an interval report. Interface and socket counters are read close together.
pub struct TrafficSample {
    at: Instant,
    interfaces: InterfaceSample,
    sockets: BTreeMap<SocketId, InetSocket>,
    owners: SocketOwners,
}

#[derive(Clone, Copy, Default, Debug, Serialize)]
pub struct TrafficRates {
    pub download_bytes_per_second: Option<f64>,
    pub upload_bytes_per_second: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct Peer {
    pub address: IpAddr,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ProcessTraffic {
    pub pid: u32,
    pub start_time: u64,
    pub process: String,
    #[serde(flatten)]
    pub rates: TrafficRates,
    /// At least one direction on one connection lacks a measurement for this process.
    pub partial: bool,
    pub connections: usize,
    pub peers: Vec<Peer>,
}

#[derive(Debug, Serialize)]
pub struct TrafficReport {
    pub processes: Vec<ProcessTraffic>,
    pub interface_total: TrafficRates,
    pub unattributed: TrafficRates,
    pub unreadable_processes: usize,
}

impl TrafficSample {
    /// Read process ownership from `proc_root` and TCP counters from the current network namespace.
    pub fn read(proc_root: &Path) -> io::Result<Self> {
        let owners = socket_owners(proc_root)?;
        let sockets = inet_sockets(Transport::Tcp)?;
        let at = Instant::now();
        let interfaces = InterfaceSample::read(proc_root)?;
        let sockets = sockets
            .into_iter()
            .filter(|socket| socket.peer.is_some() && socket.id.inode != 0)
            .map(|socket| (socket.id, socket))
            .collect();
        Ok(Self {
            at,
            interfaces,
            sockets,
            owners,
        })
    }

    pub fn rates_since(&self, previous: &Self) -> TrafficReport {
        let elapsed = self.at.saturating_duration_since(previous.at).as_secs_f64();
        let mut processes: BTreeMap<ProcessId, ProcessRates> = BTreeMap::new();
        for (id, socket) in &self.sockets {
            let Some(holders) = self.owners.by_inode.get(&id.inode) else {
                continue;
            };
            let old_holders = previous
                .owners
                .by_inode
                .get(&id.inode)
                .map(Vec::as_slice)
                .unwrap_or_default();
            // A shared socket is shown for all its holders. Charge its bytes only once, to the
            // first holder that held it at both samples, with PID reuse ruled out by start time.
            let billed = holders
                .iter()
                .find(|holder| old_holders.binary_search(holder).is_ok());
            let old = previous.sockets.get(id).map(|entry| entry.counters);
            let rates = TrafficRates {
                download_bytes_per_second: delta(
                    socket.counters.received,
                    old.and_then(|c| c.received),
                    elapsed,
                ),
                upload_bytes_per_second: delta(
                    socket.counters.sent,
                    old.and_then(|c| c.sent),
                    elapsed,
                ),
            };
            for holder in holders {
                let process = processes.entry(*holder).or_default();
                process.connections += 1;
                if let Some(peer) = socket.peer {
                    process.peers.insert(peer.ip().to_canonical());
                }
                process.add(if billed == Some(holder) {
                    rates
                } else {
                    TrafficRates::default()
                });
            }
        }

        let mut processes: Vec<_> = processes
            .into_iter()
            .map(|(id, process)| ProcessTraffic {
                pid: id.pid,
                start_time: id.start_time,
                process: self.owners.processes[&id]
                    .name
                    .to_string_lossy()
                    .into_owned(),
                rates: process.rates,
                partial: process.partial,
                connections: process.connections,
                peers: process
                    .peers
                    .into_iter()
                    .map(|address| Peer {
                        address,
                        name: None,
                    })
                    .collect(),
            })
            .collect();
        processes.sort_by(|a, b| {
            b.rates
                .activity()
                .total_cmp(&a.rates.activity())
                .then(a.pid.cmp(&b.pid))
        });

        let interface_total = self.interfaces.totals_since(&previous.interfaces);
        let unattributed = TrafficRates {
            download_bytes_per_second: remainder(
                interface_total.download_bytes_per_second,
                processes
                    .iter()
                    .filter_map(|process| process.rates.download_bytes_per_second)
                    .sum(),
            ),
            upload_bytes_per_second: remainder(
                interface_total.upload_bytes_per_second,
                processes
                    .iter()
                    .filter_map(|process| process.rates.upload_bytes_per_second)
                    .sum(),
            ),
        };
        TrafficReport {
            processes,
            interface_total,
            unattributed,
            unreadable_processes: self.owners.unreadable_processes,
        }
    }
}

impl TrafficRates {
    fn activity(self) -> f64 {
        self.download_bytes_per_second.unwrap_or_default()
            + self.upload_bytes_per_second.unwrap_or_default()
    }
}

#[derive(Default)]
struct ProcessRates {
    rates: TrafficRates,
    connections: usize,
    peers: BTreeSet<IpAddr>,
    partial: bool,
}

impl ProcessRates {
    fn add(&mut self, rates: TrafficRates) {
        if let Some(download) = rates.download_bytes_per_second {
            *self.rates.download_bytes_per_second.get_or_insert(0.0) += download;
        } else {
            self.partial = true;
        }
        if let Some(upload) = rates.upload_bytes_per_second {
            *self.rates.upload_bytes_per_second.get_or_insert(0.0) += upload;
        } else {
            self.partial = true;
        }
    }
}

fn delta(current: Option<u64>, previous: Option<u64>, elapsed: f64) -> Option<f64> {
    rate(current?, previous?, elapsed)
}

fn remainder(total: Option<f64>, accounted: f64) -> Option<f64> {
    total.map(|total| (total - accounted).max(0.0))
}

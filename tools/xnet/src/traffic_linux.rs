use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::time::Instant;

use x_sockets::{
    InetSocket, ProcessId, SocketId, SocketOwners, Transport, inet_sockets, socket_owners,
};

use crate::InterfaceSample;
use crate::traffic::{
    Peer, ProcessRates, ProcessTraffic, TrafficRates, TrafficReport, delta, finish_report,
};

/// Input to an interval report. Interface and socket counters are read close together.
pub struct TrafficSample {
    at: Instant,
    interfaces: InterfaceSample,
    sockets: BTreeMap<SocketId, InetSocket>,
    owners: SocketOwners,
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

        let processes: Vec<_> = processes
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
        let interface_total = self.interfaces.totals_since(&previous.interfaces);
        finish_report(processes, interface_total, self.owners.unreadable_processes)
    }
}

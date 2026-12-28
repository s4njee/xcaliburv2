//! Shared process-traffic report model for the platform sampling modules.

use std::collections::BTreeSet;
use std::net::IpAddr;

use serde::Serialize;

use crate::rate;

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

impl TrafficRates {
    pub(crate) fn activity(self) -> f64 {
        self.download_bytes_per_second.unwrap_or_default()
            + self.upload_bytes_per_second.unwrap_or_default()
    }
}

#[derive(Default)]
pub(crate) struct ProcessRates {
    pub(crate) rates: TrafficRates,
    pub(crate) connections: usize,
    pub(crate) peers: BTreeSet<IpAddr>,
    pub(crate) partial: bool,
}

impl ProcessRates {
    pub(crate) fn add(&mut self, rates: TrafficRates) {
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

pub(crate) fn delta(current: Option<u64>, previous: Option<u64>, elapsed: f64) -> Option<f64> {
    rate(current?, previous?, elapsed)
}

pub(crate) fn remainder(total: Option<f64>, accounted: f64) -> Option<f64> {
    total.map(|total| (total - accounted).max(0.0))
}

/// Sort processes by activity and compute the unattributed remainder from the interface total.
pub(crate) fn finish_report(
    mut processes: Vec<ProcessTraffic>,
    interface_total: TrafficRates,
    unreadable_processes: usize,
) -> TrafficReport {
    processes.sort_by(|a, b| {
        b.rates
            .activity()
            .total_cmp(&a.rates.activity())
            .then(a.pid.cmp(&b.pid))
    });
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
        unreadable_processes,
    }
}

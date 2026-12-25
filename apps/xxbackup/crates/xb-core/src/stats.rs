//! How much the snapshots take and save (RET-6). It reads commits and the
//! indexes of parts, but no manifest and no content.

use crate::job::{Error, Result};
use crate::repository::Repository;
use crate::snapshots::Summary;
use rayon::prelude::*;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use xb_format::snapshot::PartRef;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Totals {
    pub snapshots: u64,
    /// The files of every snapshot, with each name of a hard-linked file counted.
    pub restore_bytes: u64,
    /// The content that the parts hold, before compression.
    pub content_bytes: u64,
    /// The parts and their indexes as they are stored.
    pub stored_bytes: u64,
    pub parts: u64,
}

fn ratio(from: u64, to: u64) -> Option<f64> {
    (to > 0).then(|| from as f64 / to as f64)
}

impl Totals {
    /// How many times smaller deduplication makes the data.
    pub fn deduplication(&self) -> Option<f64> {
        ratio(self.restore_bytes, self.content_bytes)
    }

    /// The same for compression, with encryption and tar headers against it.
    pub fn compression(&self) -> Option<f64> {
        ratio(self.content_bytes, self.stored_bytes)
    }
}

/// A snapshot and what the repository grew by with it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Growth {
    pub snapshot: String,
    pub time: String,
    pub host: String,
    pub restore_bytes: u64,
    pub added_content_bytes: u64,
    pub added_stored_bytes: u64,
    /// Of all snapshots up to this one.
    pub stored_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Stats {
    pub total: Totals,
    /// Hosts can share parts, which then count for each of them.
    pub hosts: BTreeMap<String, Totals>,
    /// Oldest first.
    pub history: Vec<Growth>,
}

struct Size {
    content: u64,
    stored: u64,
}

fn add<'a>(
    totals: &mut Totals,
    seen: &mut HashSet<&'a str>,
    bytes: u64,
    parts: &'a [PartRef],
    sizes: &HashMap<String, Size>,
) {
    totals.snapshots += 1;
    totals.restore_bytes += bytes;
    for part in parts {
        if seen.insert(&part.id) {
            let size = &sizes[&part.id];
            totals.content_bytes += size.content;
            totals.stored_bytes += size.stored;
            totals.parts += 1;
        }
    }
}

/// Measure these snapshots, which are sorted from old to new.
pub fn stats(
    repo: &Repository,
    chosen: &[Summary],
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<Stats> {
    let mut snapshots = Vec::with_capacity(chosen.len());
    let mut parts = HashMap::new();
    for summary in chosen {
        let snapshot = repo
            .snapshot(&summary.id.parse()?)?
            .ok_or_else(|| Error::no_such_member(format!("{} is gone", summary.id)))?;
        for part in &snapshot.parts {
            parts.entry(part.id.clone()).or_insert_with(|| part.clone());
        }
        snapshots.push(snapshot.parts);
    }
    let done = std::sync::atomic::AtomicUsize::new(0);
    let sizes = parts
        .par_iter()
        .map(|(id, part)| {
            let records = repo.part_records(part)?;
            let size = Size {
                content: records.iter().map(|record| record.length).sum(),
                stored: part.size + part.idx_size,
            };
            let done = 1 + done.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            progress(done, parts.len());
            Ok((id.clone(), size))
        })
        .collect::<io::Result<HashMap<_, _>>>()?;

    let mut stats = Stats::default();
    let mut seen = HashSet::new();
    let mut seen_of: HashMap<&str, HashSet<&str>> = HashMap::new();
    for (summary, parts) in chosen.iter().zip(&snapshots) {
        let before = stats.total;
        add(&mut stats.total, &mut seen, summary.bytes, parts, &sizes);
        add(
            stats.hosts.entry(summary.host.clone()).or_default(),
            seen_of.entry(&summary.host).or_default(),
            summary.bytes,
            parts,
            &sizes,
        );
        stats.history.push(Growth {
            snapshot: summary.id.clone(),
            time: summary.time.clone(),
            host: summary.host.clone(),
            restore_bytes: summary.bytes,
            added_content_bytes: stats.total.content_bytes - before.content_bytes,
            added_stored_bytes: stats.total.stored_bytes - before.stored_bytes,
            stored_bytes: stats.total.stored_bytes,
        });
    }
    Ok(stats)
}

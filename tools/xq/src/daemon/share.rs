//! Sharing this machine's cores with xdis (plan.md QH-5): what jobs here reserve is in the
//! suite's lease table, and what others hold there is not given to jobs.

use x_hosts::leases::{Lease, Leases, RENEW};

use super::Inner;
use crate::ledger::{Job, State};
use crate::spec::{Grant, Needs};

/// The lease table, as it was when jobs were last started.
#[derive(Default)]
pub(super) struct Share {
    leases: Option<Leases>,
    /// A table that cannot be used is tried again after this, and said once.
    broken_until: i64,
    others: Vec<Lease>,
    /// Whether jobs here have leases now.
    holds: bool,
}

impl Share {
    /// Reads what others hold.
    pub fn read(&mut self, now: i64) {
        self.others.clear();
        if self.leases.is_none() && now >= self.broken_until {
            let path = Leases::path();
            match path.map(|path| Leases::open(&path)) {
                Some(Ok(leases)) => self.leases = Some(leases),
                Some(Err(e)) => self.broken(&e, now),
                None => {}
            }
        }
        match self.leases.as_ref().map(Leases::others) {
            Some(Ok(others)) => self.others = others,
            Some(Err(e)) => self.broken(&e, now),
            None => {}
        }
    }

    /// Jobs go on without the table.
    fn broken(&mut self, e: &dyn std::fmt::Display, now: i64) {
        if self.broken_until == 0 {
            eprintln!("xq: core reservations are not shared with xdis: {e}");
        }
        self.leases = None;
        self.broken_until = now + 60_000;
    }

    /// What others have for themselves, as if jobs here had it.
    pub fn fixed(&self) -> impl Iterator<Item = Grant> {
        self.others.iter().filter(|l| !l.elastic).map(|l| Grant {
            needs: Needs {
                cores: l.cores,
                mem: l.mem,
                gpus: l.gpus.len() as u32,
            },
            cpus: l.cpus.clone(),
            gpus: l.gpus.clone(),
        })
    }

    /// The cores that a job of this priority leaves to xdis: a holder that can do with fewer
    /// gives way to a job of its own priority or a higher one.
    pub fn kept_from(&self, priority: i64) -> u32 {
        let above = |l: &&Lease| l.elastic && l.priority > priority;
        self.others.iter().filter(above).map(|l| l.cores).sum()
    }

    /// When to look again although nothing happens here: a lease of ours is due, or a job waits
    /// for what another has.
    pub fn next(&self, now: i64, waits: bool) -> Option<i64> {
        let mine = self.leases.is_some() && self.holds;
        let theirs = waits && !self.others.is_empty();
        match (mine, theirs) {
            (_, true) => Some(now + 3_000),
            (true, _) => Some(now + RENEW.as_millis() as i64),
            _ => None,
        }
    }

    fn hold(&mut self, leases: &[Lease], now: i64) {
        self.holds = !leases.is_empty();
        if let Some(Err(e)) = self.leases.as_mut().map(|l| l.hold(leases)) {
            self.broken(&e, now);
        }
    }
}

/// Holds what the jobs running here have, and those about to start.
pub(super) fn hold(inner: &mut Inner, live: &[Job], starting: &[(i64, i64, Grant)], now: i64) {
    let running = live
        .iter()
        .filter(|j| j.state.active() && j.host.is_none() && j.state != State::Queued)
        .filter_map(|j| Some((j.id, j.priority, j.granted.clone()?)));
    let mut leases: Vec<Lease> = running
        .chain(starting.iter().cloned())
        .filter(|(_, _, grant)| *grant != Grant::default())
        .map(|(id, priority, grant)| Lease {
            holder: format!("xq job {id}"),
            cores: grant.needs.cores.max(cores(&grant)),
            cpus: grant.cpus,
            mem: grant.needs.mem,
            gpus: grant.gpus,
            priority,
            elastic: false,
        })
        .collect();
    leases.sort_by(|a, b| a.holder.cmp(&b.holder));
    inner.share.hold(&leases, now);
}

/// Whether the job's cores are in the table for it, so that an xdis in it does not lease them too.
pub(super) fn covers(grant: &Grant) -> bool {
    grant.needs.cores > 0 || !grant.cpus.is_empty()
}

/// The cores of a job that only named its CPUs (`--cpus`).
fn cores(grant: &Grant) -> u32 {
    if grant.cpus.is_empty() {
        return 0;
    }
    x_hosts::cpus::cores(&grant.cpus).map_or(grant.cpus.len(), |cores| cores.len()) as u32
}

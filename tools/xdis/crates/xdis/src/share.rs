//! A worker's part in the suite's lease table (tools/xq/plan.md QH-5): it holds the cores it runs
//! on while it has work, and does with fewer while others, such as xq's jobs, have reserved some.

use std::time::Instant;

use x_hosts::leases::{Lease, Leases, COVERED};

use crate::cpus::{self, Core};

pub struct Share {
    leases: Option<Leases>,
    /// The cores this worker may run on. Without affinity (not Linux) their CPUs mean nothing.
    all: Vec<Core>,
    /// As many as it runs on when no other needs them, and its slots then.
    wanted: usize,
    slots: usize,
    /// Threads kept free beside the slots.
    spare: usize,
    /// How many it runs on now, and on which CPUs, if it was moved.
    now: (usize, Option<Vec<usize>>),
}

impl Share {
    pub fn new(slots: usize) -> Share {
        // The job this runs in has reserved its cores already.
        let covered = std::env::var_os(COVERED).is_some();
        let all = cores();
        let leases = Leases::path()
            .filter(|_| !covered && !all.is_empty())
            .and_then(|path| {
                Leases::open(&path)
                    .inspect_err(|e| eprintln!("xdis worker: cores are not shared with xq: {e:#}"))
                    .ok()
            });
        let threads: usize = all.iter().map(|c| c.cpus.len()).sum();
        Share {
            leases,
            wanted: all.len(),
            now: (all.len(), None),
            slots,
            // The automatic number leaves two; a smaller one was somebody's choice.
            spare: threads.saturating_sub(slots).min(2),
            all,
        }
    }

    /// The coordinator gave the worker `cores` of the machine's cores, with this many slots.
    pub fn moved(&mut self, cores: usize, cpus: Vec<usize>, slots: usize) {
        if let Ok(all) = cpus::online().and_then(|online| cpus::cores(&online)) {
            self.all = all;
        }
        (self.wanted, self.slots) = (cores, slots);
        self.now = (cores, Some(cpus));
    }

    /// Goes by what others hold now. Returns the cores, CPUs and slots if they changed.
    pub fn look(&mut self, busy: bool) -> Option<(u32, Vec<usize>, usize)> {
        let others = self.leases.as_ref()?.others();
        let changed = match others {
            Ok(others) => self.follow(&others),
            Err(_) => None,
        };
        let mine = Lease {
            holder: "xdis worker".into(),
            cores: self.now.0 as u32,
            cpus: self.now.1.clone().unwrap_or_default(),
            elastic: true,
            ..Lease::default()
        };
        let held = if busy { vec![mine] } else { Vec::new() };
        // It is tried again at the next look.
        let _ = self.leases.as_mut()?.hold(&held);
        changed
    }

    fn follow(&mut self, others: &[Lease]) -> Option<(u32, Vec<usize>, usize)> {
        let (cores, cpus) = share(&self.all, self.wanted, others)?;
        // Not moved yet, and nobody needs any.
        if cores == self.now.0 && self.now.1.as_ref().is_none_or(|now| *now == cpus) {
            return None;
        }
        let slots = cpus.len().saturating_sub(self.spare).clamp(1, self.slots.max(1));
        if cfg!(target_os = "linux") {
            if let Err(e) = cpus::pin_tree(&cpus) {
                eprintln!("xdis worker: cannot move to {cores} cores: {e:#}");
                return None;
            }
        }
        self.now = (cores, Some(cpus.clone()));
        let shown = if cfg!(target_os = "linux") {
            cpus
        } else {
            Vec::new()
        };
        Some((cores as u32, shown, slots))
    }
}

/// How many of `all` a worker that wants `wanted` gets beside what `others` reserved, at least
/// one, and which.
fn share(all: &[Core], wanted: usize, others: &[Lease]) -> Option<(usize, Vec<usize>)> {
    let fixed: Vec<&Lease> = others.iter().filter(|l| !l.elastic && l.cores > 0).collect();
    let taken: usize = fixed.iter().map(|l| l.cores as usize).sum();
    let n = wanted.min(all.len().saturating_sub(taken)).max(1);
    let theirs = |core: &Core| {
        let has = |l: &&Lease| l.cpus.iter().any(|cpu| core.cpus.contains(cpu));
        fixed.iter().any(has)
    };
    let free: Vec<Core> = all.iter().filter(|c| !theirs(c)).cloned().collect();
    // With every core pinned by others there is still one to share.
    let cpus = cpus::choose(&free, n).or_else(|| cpus::choose(all, n))?;
    Some((n, cpus))
}

#[cfg(target_os = "linux")]
fn cores() -> Vec<Core> {
    cpus::allowed()
        .and_then(|allowed| cpus::cores(&allowed))
        .unwrap_or_default()
}

/// Counted only: there is no affinity here.
#[cfg(not(target_os = "linux"))]
fn cores() -> Vec<Core> {
    let n = std::thread::available_parallelism().map_or(1, usize::from);
    (0..n)
        .map(|cpu| Core {
            cache: String::new(),
            cpus: vec![cpu],
        })
        .collect()
}

/// When the worker looks next.
pub fn next_look() -> Instant {
    Instant::now() + std::time::Duration::from_secs(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine() -> Vec<Core> {
        // Four cores of two threads each.
        (0..4)
            .map(|i| Core {
                cache: "0".into(),
                cpus: vec![i, i + 4],
            })
            .collect()
    }

    fn job(cores: u32, cpus: &[usize]) -> Lease {
        Lease {
            cores,
            cpus: cpus.to_vec(),
            ..Lease::default()
        }
    }

    #[test]
    fn a_worker_keeps_off_the_cores_that_others_reserved() {
        let all = machine();
        assert_eq!(share(&all, 4, &[]).unwrap(), (4, (0..8).collect()));
        assert_eq!(
            share(&all, 4, &[job(1, &[0, 4])]).unwrap(),
            (3, vec![1, 2, 3, 5, 6, 7])
        );
        // Counted, not pinned.
        assert_eq!(share(&all, 4, &[job(3, &[])]).unwrap().0, 1);
        // It wanted no more than what is left.
        assert_eq!(
            share(&all, 2, &[job(2, &[0, 4, 1, 5])]).unwrap(),
            (2, vec![2, 3, 6, 7])
        );
        // All taken: one is shared, so that the run goes on.
        assert_eq!(share(&all, 4, &[job(4, &[0, 1, 2, 3, 4, 5, 6, 7])]).unwrap().0, 1);
        // Another worker does not count: neither would get anywhere.
        let worker = Lease {
            elastic: true,
            ..job(4, &[])
        };
        assert_eq!(share(&all, 4, &[worker]).unwrap().0, 4);
    }
}

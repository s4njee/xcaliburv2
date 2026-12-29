//! What the system shows of running jobs (MAC-H3, MAC-H4): an activity that keeps the Mac awake
//! and out of App Nap while any job runs, the Dock tile's progress bar and job count, and
//! Finder-style progress on the items a copy or move is writing. Windows stays awake too, and
//! shows the progress on the taskbar. On Linux these calls do nothing: it has the logind inhibitor
//! for long encodes and Plasma's tray.

use std::collections::{BTreeMap, HashMap};

use xx_ops::Transfer;
use xx_sys::activity::{Activity, FileProgress, FileWork};

use super::{Card, CardOperation, State};

/// Top-level items given Finder progress per job: a copy of thousands shows on the first few.
const FILES_PER_JOB: usize = 16;
/// Finder's progress counts in these units; the job's own fraction is spread over them.
const UNITS: u64 = 1000;

#[derive(Default)]
pub(super) struct System {
    activity: Option<Activity>,
    files: HashMap<usize, Vec<FileProgress>>,
    /// What the Dock shows: the percentage and the number of jobs.
    dock: (Option<u8>, usize),
    /// The downloads running, and the part of them that is done.
    pub(super) downloads: (usize, Option<f64>),
}

/// What the jobs add up to, worked out apart from the system calls so it can be tested.
#[derive(Debug, PartialEq)]
pub(super) struct Summary {
    /// Jobs running or paused.
    pub jobs: usize,
    /// Whether any is working now: a paused job lets the Mac sleep.
    pub busy: Option<&'static str>,
    /// The mean of the jobs' known fractions.
    pub fraction: Option<f64>,
}

pub(super) fn summary(
    jobs: &BTreeMap<usize, Card>,
    (downloads, downloaded): (usize, Option<f64>),
) -> Summary {
    let mut count = 0;
    let mut busy = None;
    let mut fractions = Vec::new();
    for card in jobs.values() {
        let State::Running {
            paused, progress, ..
        } = &card.state
        else {
            continue;
        };
        count += 1;
        if !paused && busy.is_none() {
            busy = Some(card.operation.running());
        }
        fractions.extend(progress.fraction().map(f64::from));
    }
    if downloads > 0 {
        // Together they count as one job in the mean, as the toolbar's ring shows them.
        busy = busy.or(Some("Downloading"));
        fractions.extend(downloaded);
    }
    Summary {
        jobs: count + downloads,
        busy,
        fraction: (!fractions.is_empty())
            .then(|| fractions.iter().sum::<f64>() / fractions.len() as f64),
    }
}

impl System {
    pub(super) fn sync(&mut self, jobs: &BTreeMap<usize, Card>) {
        let summary = summary(jobs, self.downloads);
        xx_sys::quit::set_busy(summary.jobs > 0);
        match (summary.busy, &self.activity) {
            (Some(what), None) => {
                self.activity = Some(Activity::begin(&format!("xxplorer: {what}")))
            }
            (None, Some(_)) => self.activity = None,
            _ => {}
        }
        let dock = (
            summary.fraction.map(|f| (f * 100.).round() as u8),
            summary.jobs,
        );
        if dock != self.dock {
            self.dock = dock;
            xx_sys::activity::dock(summary.fraction, summary.jobs);
        }
        self.files.retain(|id, _| {
            jobs.get(id)
                .is_some_and(|c| matches!(c.state, State::Running { .. }))
        });
        for (&id, card) in jobs {
            let (
                CardOperation::Transfer(transfer @ (Transfer::Copy | Transfer::Move)),
                State::Running { progress, .. },
            ) = (card.operation, &card.state)
            else {
                continue;
            };
            let files = self.files.entry(id).or_insert_with(|| {
                let work = match transfer {
                    Transfer::Move => FileWork::Moving,
                    _ => FileWork::Copying,
                };
                card.sources
                    .iter()
                    .filter_map(|source| source.file_name())
                    .take(FILES_PER_JOB)
                    .map(|name| FileProgress::publish(&card.destination.join(name), work, UNITS))
                    .collect()
            });
            let done = progress
                .fraction()
                .map_or(0, |f| (f64::from(f) * UNITS as f64) as u64);
            for file in files.iter() {
                file.set(done);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(paused: bool, planned: u64, finished: u64) -> Card {
        Card {
            operation: CardOperation::Transfer(Transfer::Copy),
            destination: "/dest".into(),
            sources: vec!["/src/a".into()],
            journal: None,
            state: State::Running {
                control: xx_ops::JobControl::default(),
                paused,
                status: String::new(),
                progress: Box::new(super::super::TransferProgress {
                    planned_bytes: planned,
                    finished_bytes: finished,
                    ..Default::default()
                }),
                #[cfg(unix)]
                tracker: None,
                converted: Vec::new(),
            },
            cleanup: crate::operations::After::default(),
            merged: 0,
            dialog: false,
        }
    }

    #[test]
    fn running_jobs_keep_the_mac_awake_and_paused_ones_do_not() {
        let mut jobs = BTreeMap::new();
        assert_eq!(
            summary(&jobs, (0, None)),
            Summary {
                jobs: 0,
                busy: None,
                fraction: None
            }
        );
        jobs.insert(1, card(true, 100, 50));
        let paused = summary(&jobs, (0, None));
        assert_eq!((paused.jobs, paused.busy), (1, None));
        jobs.insert(2, card(false, 100, 100));
        let both = summary(&jobs, (0, None));
        assert_eq!(both.jobs, 2);
        assert_eq!(both.busy, Some("Copying"));
        assert!((both.fraction.unwrap() - 0.75).abs() < 1e-6);
        jobs.get_mut(&2).unwrap().state = State::Complete("Copied".into());
        assert_eq!(summary(&jobs, (0, None)).jobs, 1);
        // Downloads count, and keep the Mac awake beside a paused job.
        let with = summary(&jobs, (2, Some(0.25)));
        assert_eq!((with.jobs, with.busy), (3, Some("Downloading")));
        assert!((with.fraction.unwrap() - 0.375).abs() < 1e-6);
    }
}

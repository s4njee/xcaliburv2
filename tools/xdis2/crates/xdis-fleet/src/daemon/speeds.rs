//! How fast each machine encodes a job's chunks and gets copies, for the scheduler (backlog.md
//! G25). Read from the ledger now and then, not on every pass.

use super::*;

const EVERY: Duration = Duration::from_secs(if cfg!(debug_assertions) { 1 } else { 30 });

#[derive(Default)]
pub(super) struct Speeds {
    last: Option<Instant>,
    chunks: BTreeMap<i64, BTreeMap<String, f64>>,
    copies: BTreeMap<usize, f64>,
}

impl Speeds {
    /// Frames a second of one slot, by host.
    pub fn chunks(&self, job: i64) -> BTreeMap<String, f64> {
        self.chunks.get(&job).cloned().unwrap_or_default()
    }

    /// Bytes a second.
    pub fn copies(&self, index: usize) -> Option<f64> {
        self.copies.get(&index).copied()
    }
}

impl Coordinator {
    pub(super) fn measure_speeds(&mut self, jobs: &[JobRow]) -> Result<()> {
        if !on_tick(&mut self.speeds.last, EVERY) {
            return Ok(());
        }
        self.speeds.chunks.clear();
        self.speeds.copies.clear();
        let rows = self.store.hosts()?;
        // The others have no chunks yet that could go anywhere.
        let mut planned = Vec::new();
        for job in jobs.iter().filter(|job| job.state != JobState::Failed) {
            if !self.store.tasks(job.id)?.is_empty() {
                planned.push(job.id);
            }
        }
        for &index in &self.order {
            let name = &self.hosts[index].target.defaults.name;
            for &job in &planned {
                if let Some(fps) = self.store.chunk_speed(name, job)? {
                    let speeds = self.speeds.chunks.entry(job).or_default();
                    speeds.insert(name.clone(), fps);
                }
            }
            let limit = rows
                .iter()
                .find(|row| row.name == *name)
                .map(|row| self.bandwidth(index, row))
                .filter(|limit| *limit > 0);
            if let Some(rate) = self.store.copy_rate(name)? {
                let rate = limit.map_or(rate, |limit| rate.min(limit as f64));
                self.speeds.copies.insert(index, rate);
            }
        }
        Ok(())
    }

    /// Seconds until a running chunk is done, where its progress says so.
    pub(super) fn seconds_left(&self, task: &TaskRow) -> Option<f64> {
        if task.state == TaskState::Returned {
            return Some(0.0);
        }
        let progress = self.progress.get(&lease_of(task))?;
        let frames = task.frames?.saturating_sub(progress.frames);
        (progress.fps > 0.0).then(|| frames as f64 / progress.fps)
    }
}

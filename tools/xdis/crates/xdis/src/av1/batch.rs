//! File-affine batch scheduling for both video commands. Each lane holds a
//! whole file at a time, but calls the same checked chunk and packaging paths.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub(super) enum Schedule {
    /// Schedule files for a batch and chunks for a single input.
    #[default]
    Auto,
    /// Pin each file's video work to one worker. Run files concurrently.
    Files,
    /// Work on one file at a time and share its chunks across the fleet.
    Chunks,
}

impl Schedule {
    pub(super) fn by_file(self, inputs: usize) -> bool {
        self == Self::Files || (self == Self::Auto && inputs > 1)
    }
}

type FileTarget = (PathBuf, PathBuf);

pub(super) struct Queue<'a> {
    pub(super) command: &'static str,
    pub(super) schedule: Schedule,
    pub(super) fleet: (&'a [Worker], &'a [Budget]),
    pub(super) cost: NonZeroU16,
    pub(super) reporter: &'a Reporter,
    pub(super) cancel: &'a CancelToken,
}

impl Queue<'_> {
    pub(super) fn run<F>(self, ledger: &mut Ledger, todo: Vec<FileTarget>, execute: F) -> Result<u8>
    where
        F: Fn(&mut Ledger, &Path, PathBuf, (&[Worker], &[Budget]), &Reporter) -> Result<()> + Sync,
    {
        let by_file = self.schedule.by_file(todo.len());
        self.reporter.info(format!(
            "xdis {}: scheduling by {}",
            self.command,
            if by_file { "file" } else { "chunk" }
        ));
        let perform = |ledger: &mut Ledger, item: &FileTarget, fleet, reporter: &Reporter| {
            let (source, target) = item;
            reporter.begin(source, &[]);
            match execute(ledger, source, target.clone(), fleet, reporter) {
                Ok(()) => (1, 0),
                Err(e) => {
                    reporter.state(if self.cancel.is_cancelled() {
                        "Interrupted"
                    } else {
                        "Failed"
                    });
                    reporter.error(format!(
                        "xdis {}: {}: {e:#}",
                        self.command,
                        progress::safe_text(&source.to_string_lossy())
                    ));
                    (0, 1)
                }
            }
        };
        let (mut published, mut failed) = (0u64, 0u64);
        if !by_file {
            for item in &todo {
                if self.cancel.is_cancelled() {
                    break;
                }
                let (p, f) = perform(ledger, item, self.fleet, self.reporter);
                published += p;
                failed += f;
            }
        } else {
            let (workers, budgets) = self.fleet;
            let lanes = slots::seed_lanes(budgets, todo.len());
            let next = AtomicUsize::new(lanes.len());
            let one = [Budget::new(self.cost, self.cost).expect("one whole file reservation")];
            // Two explicit aliases for one canonical input may publish to
            // different names, but must not mutate the same cache concurrently.
            let source_locks: BTreeMap<_, _> = todo
                .iter()
                .map(|(source, _)| (source.as_path(), std::sync::Mutex::new(())))
                .collect();
            // Connections are opened before work starts, so a failed connection
            // cannot drop a file from the front of a lane.
            let connections = lanes
                .iter()
                .map(|_| Ledger::open(ledger.path()))
                .collect::<xdis_ledger::Result<Vec<_>>>()?;
            std::thread::scope(|scope| -> Result<()> {
                let mut handles = Vec::new();
                for (first, (worker, mut db)) in lanes.into_iter().zip(connections).enumerate() {
                    let fleet = (&workers[worker..worker + 1], &one[..]);
                    let (perform, next, todo, queue, locks) = (&perform, &next, &todo, &self, &source_locks);
                    handles.push(std::thread::Builder::new().spawn_scoped(scope, move || {
                        let mut index = first;
                        let (mut p, mut f) = (0, 0);
                        while let Some(item) = todo.get(index) {
                            if queue.cancel.is_cancelled() {
                                break;
                            }
                            let _source = locks[item.0.as_path()].lock().expect("file lane poisoned");
                            if queue.cancel.is_cancelled() {
                                break;
                            }
                            let scoped = queue.reporter.for_file(index + 1, worker);
                            scoped.assigned(&item.0, workers[worker].name());
                            let (done, errors) = perform(&mut db, item, fleet, &scoped);
                            p += done;
                            f += errors;
                            index = next.fetch_add(1, Ordering::Relaxed);
                        }
                        (p, f)
                    })?);
                }
                for lane in handles {
                    let (p, f) = lane
                        .join()
                        .map_err(|_| anyhow::anyhow!("file scheduling lane panicked"))?;
                    published += p;
                    failed += f;
                }
                Ok(())
            })?;
        }
        events::totals(vec![
            ("files_published", published.into()),
            ("files_failed", failed.into()),
            (
                "ended",
                if self.cancel.is_cancelled() {
                    "aborted"
                } else {
                    "finished"
                }
                .into(),
            ),
        ]);
        Ok(if self.cancel.is_cancelled() {
            exit::INTERRUPTED
        } else if failed != 0 {
            exit::FAILED
        } else {
            exit::OK
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_preserves_single_file_chunk_distribution() {
        assert!(!Schedule::Auto.by_file(1));
        assert!(Schedule::Auto.by_file(2));
        assert!(Schedule::Files.by_file(1));
        assert!(!Schedule::Chunks.by_file(5));
    }
}

//! Publishing without holding up the loop. A worker hashes the mux and makes the part, the loop
//! records the intent, a worker links the file into place, and the loop records the receipt. The
//! loop alone writes the ledger, and it reads every agent's heartbeats, so it never waits for a
//! disk here: an agent not heard for [`LEASE_GRACE`] is taken for lost.

use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Receiver;

use xdis_store::Intent;

use super::*;
use crate::publish::CommitError;

/// How long a shutdown waits for file work to end. What it leaves, the next start finishes or
/// does again.
const SHUTDOWN: Duration = Duration::from_secs(5);

pub(super) struct Publishing {
    cancelled: Arc<AtomicBool>,
    /// The intent is recorded and the file may already be at its target, so this one is finished
    /// rather than stopped.
    committing: bool,
}

pub(crate) enum Step {
    Prepared(Result<Intent, String>),
    Committed(Result<(), CommitError>),
    /// A part nobody wants any more is gone.
    Discarded,
}

impl Coordinator {
    /// Starts publishing a checked mux, unless that job's earlier file work is still running.
    pub(super) fn publish_mux(&mut self, job: &JobRow) {
        if self.publishing.contains_key(&job.id) {
            return;
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        self.publishing.insert(
            job.id,
            Publishing {
                cancelled: cancelled.clone(),
                committing: false,
            },
        );
        let (id, spec, mux) = (job.id, job.spec.clone(), self.layout.mux(job.id));
        self.publish_step(id, move || {
            let wanted = || !cancelled.load(Ordering::SeqCst);
            Step::Prepared(publish::prepare(id, &spec, &mux, &wanted))
        });
    }

    fn publish_step(&self, job: i64, step: impl FnOnce() -> Step + Send + 'static) {
        let output = self.transfer.clone();
        std::thread::spawn(move || {
            let _ = output.send(Completion::Publish { job, step: step() });
        });
    }

    pub(super) fn committing(&self, job: i64) -> bool {
        self.publishing.get(&job).is_some_and(|p| p.committing)
    }

    pub(super) fn cancel_publish(&self, job: i64) {
        if let Some(publishing) = self.publishing.get(&job) {
            publishing.cancelled.store(true, Ordering::SeqCst);
        }
    }

    pub(super) fn published_step(&mut self, id: i64, step: Step) -> Result<()> {
        match step {
            Step::Prepared(Ok(intent)) => {
                let job = self.store.job(id)?;
                // It may have been stopped meanwhile, and then renamed or opened again. The next
                // pass starts over if it is to be published after all.
                if !self.publish_wanted(&job) || intent.target != job.spec.output {
                    self.discard(intent);
                } else if let Err(error) = self.store.begin_publish(&intent) {
                    self.discard(intent);
                    self.publish_failed(id, &error.to_string())?;
                } else {
                    if let Some(publishing) = self.publishing.get_mut(&id) {
                        publishing.committing = true;
                    }
                    self.publish_step(id, move || {
                        Step::Committed(publish::commit(&job.spec, &intent))
                    });
                }
            }
            Step::Prepared(Err(error)) => {
                let wanted = self.publish_wanted(&self.store.job(id)?);
                self.publishing.remove(&id);
                if wanted {
                    self.publish_failed(id, &error)?;
                }
            }
            Step::Committed(result) => {
                self.publishing.remove(&id);
                let result = match result {
                    Ok(()) => self.store.finish_publish(id).map_err(|e| e.to_string()),
                    Err(error) => {
                        if error.rolled_back {
                            self.store.abandon_publish(id)?;
                        }
                        Err(error.message)
                    }
                };
                if let Err(error) = result {
                    self.publish_failed(id, &error)?;
                }
            }
            Step::Discarded => {
                self.publishing.remove(&id);
            }
        }
        Ok(())
    }

    fn publish_wanted(&self, job: &JobRow) -> bool {
        job.state == JobState::Muxing
            && self
                .publishing
                .get(&job.id)
                .is_some_and(|p| !p.cancelled.load(Ordering::SeqCst))
    }

    fn discard(&self, intent: Intent) {
        self.publish_step(intent.job, move || {
            let _ = files::remove_durably(&intent.part);
            Step::Discarded
        });
    }

    fn publish_failed(&mut self, job: i64, error: &str) -> Result<()> {
        if self.store.job(job)?.state == JobState::Muxing {
            self.store
                .set_job_state(job, JobState::Failed, Some(error))?;
        }
        Ok(())
    }

    /// At shutdown, stops the copies that can be made again and finishes the commits under way.
    pub(super) fn settle_publishes(&mut self, completions: &Receiver<Completion>) {
        for &job in self.publishing.keys() {
            self.cancel_publish(job);
        }
        let deadline = Instant::now() + SHUTDOWN;
        while !self.publishing.is_empty() {
            let left = deadline.saturating_duration_since(Instant::now());
            match completions.recv_timeout(left) {
                Ok(Completion::Publish { job, step }) => {
                    if self.published_step(job, step).is_err() {
                        return;
                    }
                }
                Ok(_) => {}
                Err(_) => return,
            }
        }
    }
}

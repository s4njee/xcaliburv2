//! The daily copy of the ledger (backlog.md G23.1).

use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};
use std::time::{Duration, Instant};

use anyhow::Result;
use xdis_core::Config;
use xdis_store::{Backups, now_ms};

use super::{Coordinator, notifications, on_tick};

/// How often the age of the newest copy is looked at.
const LOOK: Duration = Duration::from_secs(10 * 60);

/// What a copy left to say, if anything.
type Outcome = std::result::Result<Option<String>, String>;

#[derive(Default)]
pub(super) struct Daily {
    next: Option<Instant>,
    running: Option<Receiver<Outcome>>,
    /// The problem that was told last, which is not told again until it is another.
    problem: Option<String>,
}

pub fn backups(config: &Config, database: &std::path::Path) -> Backups {
    let named = config.fleet.backup.as_ref();
    Backups::new(
        database,
        named.map(|dir| xdis_pipeline::tools::expand(&dir.to_string_lossy())),
    )
}

impl Coordinator {
    pub(super) fn tick_backup(&mut self) -> Result<()> {
        if let Some(running) = &self.daily.running {
            let problem = match running.try_recv() {
                Err(TryRecvError::Empty) => return Ok(()),
                Ok(Ok(problem)) => problem,
                Ok(Err(error)) => Some(format!("the ledger was not copied: {error}")),
                Err(TryRecvError::Disconnected) => Some("the ledger was not copied".into()),
            };
            self.daily.running = None;
            if problem != self.daily.problem {
                if let Some(message) = &problem {
                    self.say(None, message)?;
                    notifications::send(
                        &self.notifications,
                        serde_json::json!({
                            "kind": "backup", "at_ms": now_ms(), "message": message,
                        }),
                    );
                }
                self.daily.problem = problem;
            }
        }
        if !on_tick(&mut self.daily.next, LOOK) {
            return Ok(());
        }
        let backups = backups(&self.config, &self.options.database);
        self.store.set_backups(backups.clone());
        let (send, receive) = sync_channel(1);
        // Copying a large ledger, or waiting for a disk, must not hold up the fleet.
        std::thread::Builder::new()
            .name("xdis2-backup".into())
            .spawn(move || {
                let outcome = backups.due().and_then(|due| {
                    if due {
                        backups.take().map(|(_, problem)| problem)
                    } else {
                        Ok(None)
                    }
                });
                let _ = send.send(outcome.map_err(|error| error.to_string()));
            })?;
        self.daily.running = Some(receive);
        Ok(())
    }
}

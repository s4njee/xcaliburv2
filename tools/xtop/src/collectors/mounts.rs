//! The file systems and how full they are, read in a thread of its own: a network share whose
//! server is gone can keep whoever asks about it waiting for minutes.

use std::{
    sync::{Arc, Condvar, Mutex, PoisonError},
    thread,
    time::{Duration, Instant},
};

use crate::model::{Mount, safe_text};

const EVERY: Duration = Duration::from_secs(10);
/// How long an answer may take before the list on screen is called old.
const PATIENCE: Duration = Duration::from_secs(3);
/// How long the first sample waits, so that it has a list when all is well.
const FIRST: Duration = Duration::from_millis(100);

#[derive(Default)]
struct State {
    mounts: Vec<Mount>,
    answered: bool,
    /// Since when it is being asked.
    asked: Option<Instant>,
}

pub struct Mounts(Arc<(Mutex<State>, Condvar)>);

impl Mounts {
    pub fn start() -> Self {
        let mut disks = sysinfo::Disks::new();
        Self::watch(EVERY, move || {
            disks.refresh_specifics(true, sysinfo::DiskRefreshKind::nothing().with_storage());
            disks
                .list()
                .iter()
                .filter(|disk| disk.total_space() > 0)
                .map(|disk| Mount {
                    name: safe_text(&disk.mount_point().to_string_lossy()),
                    device: safe_text(&disk.name().to_string_lossy()),
                    total: disk.total_space(),
                    free: disk.available_space(),
                    read_only: disk.is_read_only(),
                })
                .collect()
        })
    }

    fn watch(every: Duration, mut read: impl FnMut() -> Vec<Mount> + Send + 'static) -> Self {
        let shared = Arc::new((Mutex::new(State::default()), Condvar::new()));
        let latest = Arc::downgrade(&shared);
        // Not waited for when xtop ends: it may be the one that hangs.
        let _ = thread::Builder::new().name("mounts".into()).spawn(move || {
            loop {
                let Some(shared) = latest.upgrade() else {
                    return;
                };
                lock(&shared.0).asked = Some(Instant::now());
                drop(shared);
                let mounts = read();
                let Some(shared) = latest.upgrade() else {
                    return;
                };
                *lock(&shared.0) = State {
                    mounts,
                    answered: true,
                    asked: None,
                };
                shared.1.notify_all();
                drop(shared);
                thread::sleep(every);
            }
        });
        Self(shared)
    }

    /// The last list, and why it is old if it is. Never waits for a file system but at the start.
    pub fn latest(&self) -> (Vec<Mount>, Option<String>) {
        let mut state = lock(&self.0.0);
        if !state.answered && state.asked.is_none_or(|at| at.elapsed() < FIRST) {
            state = self
                .0
                .1
                .wait_timeout(state, FIRST)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        let late = state.asked.map(|at| at.elapsed());
        let status = late
            .filter(|late| *late >= PATIENCE)
            .map(|late| format!("a file system has not answered for {}s", late.as_secs()));
        (state.mounts.clone(), status)
    }
}

fn lock(state: &Mutex<State>) -> std::sync::MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn a_share_that_hangs_holds_up_nothing_and_recovers() {
        let (answer, answers) = mpsc::channel::<u64>();
        let mounts = Mounts::watch(Duration::from_millis(1), move || {
            let free = answers.recv().unwrap_or_default();
            vec![Mount {
                name: "/share".into(),
                free,
                ..Mount::default()
            }]
        });
        answer.send(1).unwrap();
        let began = Instant::now();
        while mounts.latest().0.is_empty() {
            assert!(began.elapsed() < Duration::from_secs(5));
        }
        // Now nothing answers. The old list stays and nobody waits.
        thread::sleep(Duration::from_millis(50));
        let began = Instant::now();
        assert_eq!(mounts.latest().0[0].free, 1);
        assert!(began.elapsed() < Duration::from_millis(50));
        lock(&mounts.0.0).asked = Some(Instant::now() - Duration::from_secs(12));
        let status = mounts.latest().1.unwrap();
        assert_eq!(status, "a file system has not answered for 12s");
        answer.send(2).unwrap();
        let began = Instant::now();
        while mounts.latest().0[0].free != 2 {
            assert!(began.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(mounts.latest().1, None);
    }
}

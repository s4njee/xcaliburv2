//! Looking after a folder on another computer (WIN-L03, WIN-N03), whose server may go away, come
//! back, or be unable to tell of changes.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub(crate) trait Folder: Send + 'static {
    /// Dropping it ends it.
    type Watch: Send + 'static;

    /// Hear of changes from now on. `ended` is told if the watch ends by itself.
    fn watch(&self, ended: Sender<Tell>, stopped: &Arc<AtomicBool>) -> io::Result<Self::Watch>;
    /// A number that differs once the folder does, from what its listing says. `None` if it
    /// can't be read.
    fn look(&self) -> Option<u64>;
    /// Whoever shows the folder has to read it again.
    fn lost(&self);
}

pub(crate) enum Tell {
    Ended,
    Stop,
}

#[derive(Clone, Copy)]
pub(crate) struct Waits {
    /// Between looks at a folder that can't be watched.
    look: Duration,
    /// Before a server that went away is tried again. It grows up to `retry_at_most`.
    retry: Duration,
    retry_at_most: Duration,
    /// A watch that ends sooner says that the server has none, not that it went away.
    soon: Duration,
}

impl Default for Waits {
    fn default() -> Self {
        Self {
            look: Duration::from_secs(10),
            retry: Duration::from_secs(5),
            retry_at_most: Duration::from_secs(30),
            soon: Duration::from_secs(2),
        }
    }
}

/// Dropping it ends the watch. Its thread isn't waited for: the server may not be answering.
pub(crate) struct Kept {
    tell: Sender<Tell>,
    stopped: Arc<AtomicBool>,
    initial: Option<Arc<InitialWatch>>,
    #[cfg(windows)]
    worker: std::thread::JoinHandle<()>,
}

/// Waiting for this remote folder's initial registration does not hold up other watches.
#[derive(Default)]
pub(crate) struct InitialWatch {
    finished: Mutex<bool>,
    changed: Condvar,
}

impl InitialWatch {
    fn finish(&self) {
        *self.finished.lock().unwrap() = true;
        self.changed.notify_all();
    }

    pub(crate) fn wait(&self, timeout: Duration) -> bool {
        let finished = self.finished.lock().unwrap();
        *self
            .changed
            .wait_timeout_while(finished, timeout, |finished| !*finished)
            .unwrap()
            .0
    }
}

impl Kept {
    /// A directory watch can defer setup, keeping an unresponsive share off the watch queue.
    pub(crate) fn start(folder: impl Folder, waits: Waits, deferred: bool) -> io::Result<Self> {
        let (tell, told) = mpsc::channel();
        let stopped = Arc::new(AtomicBool::new(false));
        let initial = deferred.then(|| Arc::new(InitialWatch::default()));
        let keeper = Keeper {
            watch: if deferred {
                None
            } else {
                folder.watch(tell.clone(), &stopped).ok()
            },
            folder,
            tell: tell.clone(),
            told,
            stopped: stopped.clone(),
            waits,
            initial: initial.clone(),
        };
        let worker = std::thread::Builder::new()
            .name("xx-share-watch".into())
            .spawn(move || keeper.run())?;
        #[cfg(not(windows))]
        drop(worker);
        Ok(Self {
            tell,
            stopped,
            initial,
            #[cfg(windows)]
            worker,
        })
    }

    pub(crate) fn initial(&self) -> Option<Arc<InitialWatch>> {
        self.initial.clone()
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        if let Some(initial) = &self.initial {
            initial.finish();
        }
        let _ = self.tell.send(Tell::Stop);
        #[cfg(windows)]
        xx_winapi::cancel::blocked_io(&self.worker);
    }
}

struct Keeper<F: Folder> {
    folder: F,
    watch: Option<F::Watch>,
    tell: Sender<Tell>,
    told: Receiver<Tell>,
    stopped: Arc<AtomicBool>,
    waits: Waits,
    initial: Option<Arc<InitialWatch>>,
}

impl<F: Folder> Keeper<F> {
    fn run(mut self) {
        let deferred = self.initial.is_some();
        if let Some(initial) = self.initial.take() {
            if self.stopped.load(Ordering::Acquire) {
                return;
            }
            self.watch = self.folder.watch(self.tell.clone(), &self.stopped).ok();
            initial.finish();
        }
        if self.stopped.load(Ordering::Acquire) {
            return;
        }
        let mut since = Instant::now();
        let mut seen = match self.watch {
            Some(_) => None,
            None => self.folder.look(),
        };
        if deferred && (self.watch.is_some() || seen.is_some()) {
            // Refresh anything that changed between the first listing and watch setup.
            self.lost();
        }
        // Watches in a row that ended as soon as they were made.
        let mut brief = 0;
        let mut wait = self.waits.retry;
        while !self.stopped.load(Ordering::Acquire) {
            if self.watch.is_some() {
                if !matches!(self.told.recv(), Ok(Tell::Ended)) {
                    return;
                }
                self.watch = None;
                brief = if since.elapsed() < self.waits.soon {
                    brief + 1
                } else {
                    0
                };
                wait = self.waits.retry;
                if brief == 0 {
                    // It says so on screen, or shows that the folder is gone.
                    self.lost();
                    seen = None;
                } else {
                    self.compare(&mut seen);
                }
                continue;
            }
            match self.told.recv_timeout(wait) {
                Ok(Tell::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(Tell::Ended) | Err(RecvTimeoutError::Timeout) => {}
            }
            if brief < 2
                && let Ok(watch) = self.folder.watch(self.tell.clone(), &self.stopped)
            {
                self.watch = Some(watch);
                since = Instant::now();
                self.compare(&mut seen);
            } else if self.compare(&mut seen) {
                wait = self.waits.look;
            } else {
                wait = (wait * 2).min(self.waits.retry_at_most);
            }
        }
    }

    /// Have it read again if it isn't what was seen last. False if it can't be read.
    fn compare(&self, seen: &mut Option<u64>) -> bool {
        let now = self.folder.look();
        if now.is_some() && now != *seen {
            self.lost();
            *seen = now;
        }
        now.is_some()
    }

    fn lost(&self) {
        // The thread may have hung on the server for longer than anybody wanted this.
        if !self.stopped.load(Ordering::Acquire) {
            self.folder.lost();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Server {
        up: bool,
        /// It can tell of changes. `None`: it says so and then ends the watch.
        tells: Option<bool>,
        content: u64,
        watch: Option<Sender<Tell>>,
        watches: usize,
        reads: usize,
    }

    #[derive(Clone, Default)]
    struct Fake(Arc<Mutex<Server>>);

    impl Folder for Fake {
        type Watch = ();

        fn watch(&self, ended: Sender<Tell>, _: &Arc<AtomicBool>) -> io::Result<()> {
            let mut server = self.0.lock().unwrap();
            if !server.up || server.tells == Some(false) {
                return Err(io::ErrorKind::Unsupported.into());
            }
            server.watches += 1;
            if server.tells.is_none() {
                ended.send(Tell::Ended).unwrap();
            }
            server.watch = Some(ended);
            Ok(())
        }

        fn look(&self) -> Option<u64> {
            let server = self.0.lock().unwrap();
            server.up.then_some(server.content)
        }

        fn lost(&self) {
            self.0.lock().unwrap().reads += 1;
        }
    }

    impl Fake {
        fn new(tells: Option<bool>) -> Self {
            let fake = Self::default();
            fake.set(|server| (server.up, server.tells) = (true, tells));
            fake
        }

        fn set(&self, change: impl FnOnce(&mut Server)) {
            change(&mut self.0.lock().unwrap());
        }

        fn reads(&self) -> usize {
            self.0.lock().unwrap().reads
        }

        fn until_read(&self, times: usize) {
            let start = Instant::now();
            while self.reads() < times {
                assert!(start.elapsed() < Duration::from_secs(10), "read {times}");
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }

    const SOON: Duration = Duration::from_millis(50);

    fn start(fake: &Fake) -> Kept {
        let wait = Duration::from_millis(10);
        let waits = Waits {
            look: wait,
            retry: wait,
            retry_at_most: wait * 3,
            soon: SOON,
        };
        Kept::start(fake.clone(), waits, false).unwrap()
    }

    struct SlowStart {
        waiting: Sender<()>,
        release: Receiver<()>,
        rescanned: Sender<()>,
    }

    impl Folder for SlowStart {
        type Watch = ();

        fn watch(&self, _: Sender<Tell>, _: &Arc<AtomicBool>) -> io::Result<()> {
            let _ = self.waiting.send(());
            self.release
                .recv_timeout(Duration::from_secs(10))
                .map_err(io::Error::other)
        }

        fn look(&self) -> Option<u64> {
            None
        }

        fn lost(&self) {
            let _ = self.rescanned.send(());
        }
    }

    #[test]
    fn a_stalled_first_watch_is_deferred_and_rescanned_when_ready() {
        let (waiting, waiting_rx) = mpsc::channel();
        let (release, release_rx) = mpsc::channel();
        let (rescanned, rescanned_rx) = mpsc::channel();
        let kept = Kept::start(
            SlowStart {
                waiting,
                release: release_rx,
                rescanned,
            },
            Waits::default(),
            true,
        )
        .unwrap();
        waiting_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let initial = kept.initial().unwrap();
        assert!(!initial.wait(Duration::ZERO));
        assert!(rescanned_rx.try_recv().is_err());
        release.send(()).unwrap();
        assert!(initial.wait(Duration::from_secs(3)));
        rescanned_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    }

    #[test]
    fn unwatching_a_stalled_share_releases_its_waiter_and_suppresses_the_late_rescan() {
        let (waiting, waiting_rx) = mpsc::channel();
        let (release, release_rx) = mpsc::channel();
        let (rescanned, rescanned_rx) = mpsc::channel();
        let kept = Kept::start(
            SlowStart {
                waiting,
                release: release_rx,
                rescanned,
            },
            Waits::default(),
            true,
        )
        .unwrap();
        waiting_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let initial = kept.initial().unwrap();
        drop(kept);
        assert!(initial.wait(Duration::ZERO));
        release.send(()).unwrap();
        assert!(matches!(
            rescanned_rx.recv_timeout(Duration::from_secs(3)),
            Err(RecvTimeoutError::Disconnected)
        ));
    }

    #[test]
    fn a_server_that_comes_back_is_watched_and_read_again() {
        let fake = Fake::new(Some(true));
        let kept = start(&fake);
        std::thread::sleep(SOON * 2);
        assert_eq!(fake.reads(), 0, "nothing happened");
        fake.set(|server| {
            server.up = false;
            server.watch.take().unwrap().send(Tell::Ended).unwrap();
        });
        // Once to say that it is gone, and not again while it is.
        fake.until_read(1);
        std::thread::sleep(SOON * 2);
        assert_eq!(fake.reads(), 1);
        // Once when it is back, changed or not.
        fake.set(|server| server.up = true);
        fake.until_read(2);
        std::thread::sleep(SOON * 2);
        fake.set(|server| {
            assert_eq!((server.reads, server.watches), (2, 2));
            assert!(server.watch.is_some());
        });
        drop(kept);
    }

    #[test]
    fn a_folder_that_cannot_be_watched_is_looked_at() {
        // Refused at once, or accepted and then ended.
        for tells in [Some(false), None] {
            let fake = Fake::new(tells);
            let kept = start(&fake);
            std::thread::sleep(SOON * 3);
            let before = fake.reads();
            assert!(before <= 1, "{tells:?}: read {before} times for nothing");
            for change in 1..4 {
                fake.set(|server| server.content = change);
                fake.until_read(before + change as usize);
            }
            std::thread::sleep(SOON * 2);
            assert_eq!(fake.reads(), before + 3, "{tells:?}: once for each change");
            assert!(fake.0.lock().unwrap().watches <= 2, "{tells:?}");
            drop(kept);
            fake.set(|server| server.content = 9);
            std::thread::sleep(SOON * 2);
            assert_eq!(fake.reads(), before + 3, "{tells:?}: nobody wants it now");
        }
    }
}

//! Keep the system awake only once the publishing video encoder has been running
//! for a minute. Probes, previews and waiting queue records never run this timer.

use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use xx_ops::JobControl;

const LONG_ENCODE: Duration = Duration::from_secs(60);
const CONTROL_POLL: Duration = Duration::from_millis(100);

#[derive(Default)]
struct Lock {
    fd: Option<OwnedFd>,
}

/// The operation drops this on all exit paths, including after a panic. A
/// background logind call must not delay publication or worker cancellation.
pub(super) struct VideoSleep {
    live: Arc<Mutex<Option<Lock>>>,
    _wake_on_drop: mpsc::Sender<()>,
}

impl VideoSleep {
    pub(super) fn watch(control: JobControl) -> Self {
        Self::start(control, LONG_ENCODE, || Ok(xx_sys::inhibit::video_sleep()?))
    }

    fn start(
        control: JobControl,
        after: Duration,
        acquire: impl FnMut() -> anyhow::Result<OwnedFd> + Send + 'static,
    ) -> Self {
        let live = Arc::new(Mutex::new(Some(Lock::default())));
        let shared = live.clone();
        let (stop, wait) = mpsc::channel();
        if let Err(err) = std::thread::Builder::new()
            .name("xxplorer-video-sleep".into())
            .spawn(move || monitor(&control, after, &shared, &wait, acquire))
        {
            tracing::debug!("could not start video sleep timer: {err}");
        }
        Self {
            live,
            _wake_on_drop: stop,
        }
    }
}

impl Drop for VideoSleep {
    fn drop(&mut self) {
        // Release synchronously, even if the monitor hasn't noticed that the
        // encode ended. An FD arriving from a late reply cannot enter a closed guard.
        self.live.lock().unwrap().take();
    }
}

fn monitor(
    control: &JobControl,
    mut remaining: Duration,
    live: &Mutex<Option<Lock>>,
    wait: &mpsc::Receiver<()>,
    mut acquire: impl FnMut() -> anyhow::Result<OwnedFd>,
) {
    let mut sampled = Instant::now();
    let mut was_running = !control.is_paused();
    loop {
        let now = Instant::now();
        let running = !control.is_paused();
        if was_running && running {
            remaining = remaining.saturating_sub(now.duration_since(sampled));
        }
        sampled = now;
        was_running = running;
        let needs_lock = {
            let mut live = live.lock().unwrap();
            let Some(lock) = live.as_mut() else { return };
            if control.is_cancelled() {
                lock.fd = None;
                return;
            }
            if !running {
                lock.fd = None;
            }
            running && remaining.is_zero() && lock.fd.is_none()
        };
        if needs_lock {
            let fd = match acquire() {
                Ok(fd) => fd,
                Err(err) => {
                    tracing::debug!("could not inhibit sleep during video conversion: {err:#}");
                    return;
                }
            };
            if let Some(lock) = live.lock().unwrap().as_mut()
                && !control.is_cancelled()
                && !control.is_paused()
            {
                lock.fd = Some(fd);
            }
        }
        let timeout = if running && !remaining.is_zero() {
            remaining.min(CONTROL_POLL)
        } else {
            CONTROL_POLL
        };
        if !matches!(
            wait.recv_timeout(timeout),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::unix::net::UnixStream;

    const TEST_WAIT: Duration = Duration::from_secs(3);

    fn fake_acquire(
        attempts: mpsc::Sender<UnixStream>,
    ) -> impl FnMut() -> anyhow::Result<OwnedFd> + Send {
        move || {
            let (held, observed) = UnixStream::pair()?;
            observed.set_read_timeout(Some(TEST_WAIT))?;
            attempts.send(observed)?;
            Ok(held.into())
        }
    }

    fn expect_closed(mut observed: UnixStream) {
        assert_eq!(observed.read(&mut [0u8; 1]).unwrap(), 0, "FD still live");
    }

    #[test]
    fn ending_a_short_encode_never_requests_sleep_inhibition() {
        let (attempts, observed) = mpsc::channel();
        let short = VideoSleep::start(
            JobControl::default(),
            Duration::from_secs(30),
            fake_acquire(attempts),
        );
        drop(short);
        assert!(matches!(
            observed.recv_timeout(TEST_WAIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }

    #[test]
    fn pause_excludes_idle_time_releases_a_lock_and_resume_reacquires_it() {
        let (attempts, observed) = mpsc::channel();
        let control = JobControl::default();
        control.pause();
        let active = VideoSleep::start(
            control.clone(),
            Duration::from_millis(35),
            fake_acquire(attempts),
        );
        assert!(matches!(
            observed.recv_timeout(Duration::from_millis(200)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        control.resume();
        let first = observed.recv_timeout(TEST_WAIT).unwrap();
        // Wait until the grant is installed before we exercise release on Pause.
        let deadline = Instant::now() + TEST_WAIT;
        while active.live.lock().unwrap().as_ref().unwrap().fd.is_none() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        control.pause();
        expect_closed(first);
        assert!(matches!(
            observed.recv_timeout(Duration::from_millis(150)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        control.resume();
        let second = observed.recv_timeout(TEST_WAIT).unwrap();
        control.cancel();
        // Cancellation must release even before the job finally drops its guard.
        expect_closed(second);
    }

    #[test]
    fn a_completed_job_does_not_keep_a_late_logind_reply() {
        let (started, request) = mpsc::channel();
        let (release, pending) = mpsc::channel();
        let (attempts, observed) = mpsc::channel();
        let mut fd = fake_acquire(attempts);
        let active = VideoSleep::start(JobControl::default(), Duration::ZERO, move || {
            started.send(())?;
            pending.recv_timeout(TEST_WAIT)?;
            fd()
        });
        request.recv_timeout(TEST_WAIT).unwrap();
        drop(active);
        release.send(()).unwrap();
        expect_closed(observed.recv_timeout(TEST_WAIT).unwrap());
    }

    #[test]
    fn a_finished_job_closes_a_held_descriptor_synchronously() {
        let (attempts, observed) = mpsc::channel();
        let active = VideoSleep::start(
            JobControl::default(),
            Duration::ZERO,
            fake_acquire(attempts),
        );
        let mut peer = observed.recv_timeout(TEST_WAIT).unwrap();
        let deadline = Instant::now() + TEST_WAIT;
        while active.live.lock().unwrap().as_ref().unwrap().fd.is_none() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(active);
        peer.set_nonblocking(true).unwrap();
        assert_eq!(peer.read(&mut [0u8; 1]).unwrap(), 0);
    }
}

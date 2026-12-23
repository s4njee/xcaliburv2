use std::io;
use std::time::Duration;

use x_time::jiff::Timestamp;

pub const TICK: Duration = Duration::from_millis(25);
pub const FRAME: Duration = Duration::from_millis(100);

#[derive(Clone, Copy)]
pub enum Clock {
    Elapsed,
    Awake,
}

impl Clock {
    pub fn now(self) -> io::Result<Duration> {
        #[cfg(target_os = "linux")]
        let id = match self {
            Self::Elapsed => libc::CLOCK_BOOTTIME,
            Self::Awake => libc::CLOCK_MONOTONIC,
        };
        #[cfg(target_os = "macos")]
        let id = match self {
            Self::Elapsed => libc::CLOCK_MONOTONIC,
            Self::Awake => libc::CLOCK_UPTIME_RAW,
        };
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: time points to writable storage for the clock reading.
        if unsafe { libc::clock_gettime(id, &mut time) } == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(Duration::new(time.tv_sec as u64, time.tv_nsec as u32))
    }

    pub fn for_awake(awake: bool) -> Self {
        if awake { Self::Awake } else { Self::Elapsed }
    }
}

pub fn remaining(target: Timestamp) -> Duration {
    Timestamp::now()
        .duration_until(target)
        .try_into()
        .unwrap_or(Duration::ZERO)
}

pub fn suspend_offset() -> io::Result<Duration> {
    Ok(Clock::Elapsed.now()?.saturating_sub(Clock::Awake.now()?))
}

#[cfg(target_os = "linux")]
pub struct WallTimer(std::os::fd::OwnedFd);

#[cfg(target_os = "linux")]
impl WallTimer {
    pub fn new(target: Timestamp) -> io::Result<Self> {
        use std::os::fd::FromRawFd;
        // SAFETY: timerfd_create returns a new descriptor on success.
        let fd = unsafe {
            libc::timerfd_create(libc::CLOCK_REALTIME, libc::TFD_CLOEXEC | libc::TFD_NONBLOCK)
        };
        if fd == -1 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fd is owned and has not been transferred elsewhere.
        let timer = Self(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) });
        timer.arm(target)?;
        Ok(timer)
    }

    fn arm(&self, target: Timestamp) -> io::Result<()> {
        use std::os::fd::AsRawFd;

        let seconds = target.as_second();
        let tv_sec = seconds as libc::time_t;
        if i128::from(tv_sec) != i128::from(seconds) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "time is outside the system clock range",
            ));
        }
        let spec = libc::itimerspec {
            it_interval: libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            },
            it_value: libc::timespec {
                tv_sec,
                tv_nsec: target.subsec_nanosecond().into(),
            },
        };
        // SAFETY: the fd is live and spec is initialized.
        if unsafe {
            libc::timerfd_settime(
                self.0.as_raw_fd(),
                libc::TFD_TIMER_ABSTIME | libc::TFD_TIMER_CANCEL_ON_SET,
                &spec,
                std::ptr::null_mut(),
            )
        } == -1
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Waits for a tick or a realtime clock step. A step invalidates the kernel timer.
    pub fn tick(&self, target: Timestamp, wait: Duration) -> io::Result<bool> {
        use std::os::fd::AsRawFd;

        let mut poll = libc::pollfd {
            fd: self.0.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll references one initialized, writable entry.
        let ready = unsafe {
            libc::poll(
                &mut poll,
                1,
                (wait.as_nanos().div_ceil(1_000_000)).max(1) as i32,
            )
        };
        if ready == -1 {
            let error = io::Error::last_os_error();
            return if error.kind() == io::ErrorKind::Interrupted {
                Ok(false)
            } else {
                Err(error)
            };
        }
        if ready == 0 {
            return Ok(false);
        }
        let mut expired = 0_u64;
        // SAFETY: expired is a writable timerfd-sized buffer.
        let count = unsafe {
            libc::read(
                self.0.as_raw_fd(),
                (&mut expired as *mut u64).cast(),
                size_of::<u64>(),
            )
        };
        if count <= 0 {
            let error = io::Error::last_os_error();
            if count == 0 || error.raw_os_error() == Some(libc::ECANCELED) {
                self.arm(target)?;
                return Ok(true);
            }
            if !matches!(
                error.kind(),
                io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
            ) {
                return Err(error);
            }
        }
        Ok(false)
    }
}

#[cfg(target_os = "macos")]
pub struct WallTimer;

#[cfg(target_os = "macos")]
impl WallTimer {
    pub fn new(_: Timestamp) -> io::Result<Self> {
        Ok(Self)
    }

    pub fn tick(&self, target: Timestamp, wait: Duration) -> io::Result<bool> {
        let before = remaining(target);
        let elapsed = Clock::Elapsed.now()?;
        std::thread::sleep(wait);
        let expected = before.saturating_sub(Clock::Elapsed.now()?.saturating_sub(elapsed));
        let after = remaining(target);
        Ok(expected.abs_diff(after) > FRAME)
    }
}

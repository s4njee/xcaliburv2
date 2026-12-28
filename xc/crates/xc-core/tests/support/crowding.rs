//! Whether other programs slow a test that measures time.

use std::time::{Duration, Instant};

/// How many times longer than its processor time a short computation takes now: 1 on a quiet
/// machine, and more when other programs want the processors.
pub fn crowding() -> f64 {
    let cpu = || {
        let now = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
        Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
    };
    let (started, used) = (Instant::now(), cpu());
    while cpu() - used < Duration::from_millis(40) {
        std::hint::spin_loop();
    }
    (started.elapsed().as_secs_f64() / (cpu() - used).as_secs_f64()).max(1.0)
}

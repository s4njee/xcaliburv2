use std::time::{Duration, Instant};

use streetlight_host_core::desktop::SessionEnd;

const GRACE: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(crate) struct LeaveLock {
    active: Option<(u64, bool)>,
    deadline: Option<Instant>,
}

impl LeaveLock {
    pub fn started(&mut self, epoch: u64, lock: bool) {
        self.active = Some((epoch, lock));
        self.deadline = None;
    }

    pub fn ended(&mut self, epoch: u64, reason: SessionEnd, now: Instant) {
        let Some((_, lock)) = self.active.filter(|(active, _)| *active == epoch) else {
            return;
        };
        self.active = None;
        self.deadline = lock.then(|| match reason {
            SessionEnd::Stopped | SessionEnd::Shutdown => now,
            SessionEnd::Disconnected | SessionEnd::Lost | SessionEnd::Replaced => now + GRACE,
        });
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub fn take_due(&mut self, now: Instant) -> bool {
        if self.deadline.is_some_and(|when| when <= now) {
            self.deadline = None;
            true
        } else {
            false
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn lock_desktop() -> Result<(), String> {
    let result = std::process::Command::new("busctl")
        .args([
            "--user",
            "--timeout=4s",
            "call",
            "org.freedesktop.ScreenSaver",
            "/ScreenSaver",
            "org.freedesktop.ScreenSaver",
            "Lock",
        ])
        .output()
        .map_err(|error| format!("running busctl: {error}"))?;
    if result.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&result.stderr).trim().into())
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn lock_desktop() -> Result<(), String> {
    use objc2_core_graphics::{CGEvent, CGEventFlags, CGEventTapLocation};
    if !crate::platform::input_allowed() {
        return Err("xv needs Accessibility permission to send the macOS lock shortcut".into());
    }
    // Control-Command-Q is the system Lock Screen shortcut. The hardware code for Q is 0x0c.
    for pressed in [true, false] {
        let event = CGEvent::new_keyboard_event(None, 0x0c, pressed)
            .ok_or("could not create the macOS lock shortcut event")?;
        CGEvent::set_flags(
            Some(&event),
            CGEventFlags::MaskControl | CGEventFlags::MaskCommand,
        );
        CGEvent::post(CGEventTapLocation::SessionEventTap, Some(&event));
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn lock_desktop() -> Result<(), String> {
    // This server runs in the user's interactive desktop session.
    unsafe { windows::Win32::System::Shutdown::LockWorkStation() }
        .map_err(|error| format!("LockWorkStation: {error}"))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(crate) fn lock_desktop() -> Result<(), String> {
    Err("locking this desktop is unavailable".into())
}

#[cfg(test)]
mod tests {
    use super::{GRACE, LeaveLock, SessionEnd};
    use std::time::{Duration, Instant};

    #[test]
    fn stop_is_immediate_and_the_grace_period_resets_on_successful_reconnect() {
        let now = Instant::now();
        let mut lock = LeaveLock::default();
        lock.started(1, true);
        lock.ended(1, SessionEnd::Disconnected, now);
        assert!(!lock.take_due(now + GRACE - Duration::from_millis(1)));
        lock.started(2, true);
        lock.ended(1, SessionEnd::Disconnected, now);
        assert!(!lock.take_due(now + GRACE));
        lock.ended(2, SessionEnd::Stopped, now + GRACE);
        assert!(lock.take_due(now + GRACE));
        assert!(!lock.take_due(now + GRACE));
    }

    #[test]
    fn a_lost_session_locks_once_and_an_disabled_session_never_does() {
        let now = Instant::now();
        let mut lock = LeaveLock::default();
        lock.ended(3, SessionEnd::Disconnected, now);
        assert_eq!(lock.deadline(), None);
        lock.started(3, false);
        lock.ended(3, SessionEnd::Stopped, now);
        assert_eq!(lock.deadline(), None);
        lock.started(4, true);
        lock.ended(4, SessionEnd::Disconnected, now);
        assert!(lock.take_due(now + GRACE));
        assert_eq!(lock.deadline(), None);
        lock.started(5, true);
        lock.ended(5, SessionEnd::Lost, now);
        assert_eq!(lock.deadline(), Some(now + GRACE));
    }
}

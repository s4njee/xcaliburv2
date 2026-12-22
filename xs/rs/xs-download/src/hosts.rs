//! How many connections are open to each server, over every download of a client.
use std::collections::HashMap;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use crate::{Control, Failure};

/// How often a stream waiting for its turn looks whether its download was paused or cancelled.
const LOOK: Duration = Duration::from_millis(100);

#[derive(Default)]
pub(crate) struct Hosts {
    open: Mutex<HashMap<String, usize>>,
    freed: Condvar,
}

/// The right to one connection to a server, given back on drop. Drop it after the response it was
/// taken for, so the connection is closed or back in the pool before another stream needs one.
pub(crate) struct Permit<'a>(Option<(&'a Hosts, String)>);

impl Hosts {
    /// Waits until fewer than `most` connections are open to `host`. A paused or cancelled
    /// download gives up its place.
    pub fn enter(&self, host: &str, most: Option<usize>, control: &Control) -> Result<Permit<'_>, Failure> {
        let Some(most) = most else { return Ok(Permit(None)) };
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            control.check()?;
            let count = open.entry(host.into()).or_default();
            if *count < most.max(1) {
                *count += 1;
                return Ok(Permit(Some((self, host.into()))));
            }
            open = self.freed.wait_timeout(open, LOOK).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let Some((hosts, host)) = self.0.take() else { return };
        let mut open = hosts.open.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = open.get_mut(&host) {
            *count -= 1;
            if *count == 0 {
                open.remove(&host);
            }
        }
        drop(open);
        hosts.freed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_server_waits_and_another_does_not() {
        let (hosts, control) = (Hosts::default(), Control::new());
        let first = hosts.enter("a", Some(1), &control).unwrap();
        let _other = hosts.enter("b", Some(1), &control).unwrap();
        std::thread::scope(|s| {
            let waiter = s.spawn(|| hosts.enter("a", Some(1), &control).is_ok());
            std::thread::sleep(Duration::from_millis(30));
            assert!(!waiter.is_finished());
            drop(first);
            assert!(waiter.join().unwrap());
        });
        let _held = hosts.enter("a", Some(1), &control).unwrap();
        control.cancel();
        assert!(matches!(hosts.enter("a", Some(1), &control), Err(Failure::Interrupted)));
        assert_eq!(hosts.open.lock().unwrap().len(), 2);
    }
}

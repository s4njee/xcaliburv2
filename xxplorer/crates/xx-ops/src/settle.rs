//! Taking a list that only one running xxplorer may use.

use std::io::{self, ErrorKind};
use std::time::{Duration, Instant};

/// Longer than a quitting xxplorer takes to go.
const PATIENCE: Duration = Duration::from_secs(2);

/// Calls `take` until it gets the list's lock, for up to two seconds while something holds it.
///
/// Two holders are gone in a moment: the xxplorer that is just quitting when the next one starts,
/// and a program being started by any thread, which has a copy of the lock until it runs. Refusing
/// at once would leave the new window without its list until the next start.
///
/// It can wait, so don't call it on the UI thread.
pub fn when_free<T>(take: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    within(PATIENCE, take)
}

fn within<T>(patience: Duration, mut take: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let until = Instant::now() + patience;
    loop {
        match take() {
            Err(error) if is_held(&error) && Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(5));
            }
            taken => return taken,
        }
    }
}

fn is_held(error: &io::Error) -> bool {
    // ERROR_SHARING_VIOLATION: the file is open elsewhere, which is the lock on Windows.
    error.kind() == ErrorKind::WouldBlock || cfg!(windows) && error.raw_os_error() == Some(32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_held_lock_is_waited_for() {
        let mut left = 3;
        let taken = within(Duration::from_secs(60), || {
            left -= 1;
            if left > 0 {
                return Err(ErrorKind::WouldBlock.into());
            }
            Ok("mine")
        });
        assert_eq!((taken.unwrap(), left), ("mine", 0));

        let mut tries = 0;
        let refused = within(Duration::from_secs(60), || {
            tries += 1;
            Err::<(), _>(ErrorKind::PermissionDenied.into())
        });
        assert_eq!(refused.unwrap_err().kind(), ErrorKind::PermissionDenied);
        assert_eq!(tries, 1);

        let held = || Err::<(), _>(ErrorKind::WouldBlock.into());
        let refused = within(Duration::from_millis(20), held).unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::WouldBlock);
    }
}

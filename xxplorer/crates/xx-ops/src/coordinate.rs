//! Asking other apps to make way before an item in a cloud folder is moved, replaced or deleted
//! (MAC-F7). macOS's file coordination tells the apps that have it open, and the cloud provider:
//! an open document then follows a rename instead of turning into a conflict copy.
//!
//! **Measured on macOS 26:** a claim takes about 3 ms, so only cloud items are claimed. Neither a
//! plain rename nor `trashItemAtURL` tells anyone. A claim on both names of a rename that only
//! changes case tells the app that its document was deleted, so a move claims the old name only.
//!
//! A claim is granted inside a call that holds it until it returns. That call has a thread of its
//! own here, so the work can go on where it was and waiting for an app can be given up.

use std::io;
use std::path::Path;

#[cfg(not(target_os = "macos"))]
pub(crate) use elsewhere::*;
#[cfg(target_os = "macos")]
pub(crate) use mac::*;

/// What is about to happen to the item.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Access {
    /// It is copied. Apps save their changes first. The claim can be let go at once.
    Read,
    Move,
    Replace,
    Delete,
}

/// For callers nobody can cancel: wait this long for other apps.
pub(crate) fn patience() -> impl FnMut() -> io::Result<()> {
    let start = std::time::Instant::now();
    move || {
        if start.elapsed() < std::time::Duration::from_secs(30) {
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Another app that has this item open didn't answer. Close it there and try again",
        ))
    }
}

#[cfg(not(target_os = "macos"))]
mod elsewhere {
    use super::*;

    pub(crate) struct Claim;

    impl Claim {
        pub fn moved(self, _: &Path) {}
    }

    pub(crate) fn claim(
        _: &Path,
        _: Access,
        _: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<Option<Claim>> {
        Ok(None)
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::path::PathBuf;
    use std::ptr::NonNull;
    use std::sync::LazyLock;
    use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
    use std::thread::JoinHandle;
    use std::time::Duration;

    use block2::RcBlock;
    use objc2::rc::{Retained, autoreleasepool};
    use objc2_foundation::{
        NSFileCoordinator, NSFileCoordinatorReadingOptions, NSFileCoordinatorWritingOptions,
        NSFileManager, NSURL,
    };

    use super::*;

    /// How often the caller hears that it is still waiting.
    const TICK: Duration = Duration::from_millis(100);
    /// The longest a claim is held. If a system call that we make while holding one asked for the
    /// same item itself, this is what ends the wait.
    const HELD: Duration = Duration::from_secs(20);

    struct Coordinator(Retained<NSFileCoordinator>);
    // SAFETY: one thread makes the request, and `cancel` is documented to be callable from any.
    unsafe impl Send for Coordinator {}
    // SAFETY: as above.
    unsafe impl Sync for Coordinator {}

    /// The item is ours until this is dropped.
    pub(crate) struct Claim {
        done: Option<Sender<PathBuf>>,
        thread: Option<JoinHandle<()>>,
    }

    impl Claim {
        /// Tell the apps that have the item open where it is now.
        pub fn moved(self, to: &Path) {
            if let Some(done) = &self.done {
                let _ = done.send(to.to_owned());
            }
        }
    }

    impl Drop for Claim {
        fn drop(&mut self) {
            self.done = None;
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    /// A cloud provider looks after what is in `folder`.
    fn is_cloud(folder: &Path) -> bool {
        static ROOTS: LazyLock<Option<[PathBuf; 2]>> = LazyLock::new(|| {
            let library = std::env::home_dir()?.join("Library");
            Some(["Mobile Documents", "CloudStorage"].map(|name| library.join(name)))
        });
        crate::quirks::has(crate::quirks::CLOUD)
            || ROOTS.iter().flatten().any(|root| folder.starts_with(root))
            // Desktop and Documents, if they sync. Asks nobody for an ordinary folder.
            || NSURL::from_directory_path(folder)
                .is_some_and(|url| NSFileManager::defaultManager().isUbiquitousItemAtURL(&url))
    }

    /// Claim the item at `path` (with its folder's links resolved), or `None` if it isn't in a
    /// cloud folder. `wait` is called while another app has it, and gives up with an error.
    pub(crate) fn claim(
        path: &Path,
        access: Access,
        wait: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<Option<Claim>> {
        if !path.parent().is_some_and(is_cloud) {
            return Ok(None);
        }
        let coordinator = std::sync::Arc::new(Coordinator(NSFileCoordinator::new()));
        let (answer, answers) = channel();
        let (done, finished) = channel();
        let thread = {
            let (coordinator, path) = (coordinator.clone(), path.to_owned());
            std::thread::Builder::new()
                .name("xxplorer-coordinate".into())
                .spawn(move || request(&coordinator, &path, access, answer, finished))?
        };
        // Dropped on every way out, which ends the request.
        let claim = Claim {
            done: Some(done),
            thread: Some(thread),
        };
        loop {
            match answers.recv_timeout(TICK) {
                Ok(Ok(())) => return Ok(Some(claim)),
                Ok(Err(error)) => return Err(error),
                Err(RecvTimeoutError::Timeout) => {
                    if let Err(error) = wait() {
                        coordinator.0.cancel();
                        return Err(error);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::other("macOS didn't answer about this item"));
                }
            }
        }
    }

    /// Runs until the claim is dropped.
    fn request(
        coordinator: &Coordinator,
        path: &Path,
        access: Access,
        answer: Sender<io::Result<()>>,
        finished: Receiver<PathBuf>,
    ) {
        autoreleasepool(|_| {
            let Some(url) = NSURL::from_file_path(path) else {
                let _ = answer.send(Err(io::Error::other("macOS can't name this item")));
                return;
            };
            let from = url.clone();
            let mover = coordinator.0.clone();
            let granted = answer.clone();
            let accessor = RcBlock::new(move |_: NonNull<NSURL>| {
                // Nobody listens any more if the wait was given up just now.
                if granted.send(Ok(())).is_err() {
                    return;
                }
                if let Ok(to) = finished.recv_timeout(HELD)
                    && let Some(to) = NSURL::from_file_path(&to)
                {
                    mover.itemAtURL_didMoveToURL(&from, &to);
                }
            });
            let mut error = None;
            let mut write = |options| {
                coordinator
                    .0
                    .coordinateWritingItemAtURL_options_error_byAccessor(
                        &url,
                        options,
                        Some(&mut error),
                        &accessor,
                    );
            };
            match access {
                Access::Read => coordinator
                    .0
                    .coordinateReadingItemAtURL_options_error_byAccessor(
                        &url,
                        NSFileCoordinatorReadingOptions::empty(),
                        Some(&mut error),
                        &accessor,
                    ),
                Access::Move => write(NSFileCoordinatorWritingOptions::ForMoving),
                Access::Replace => write(NSFileCoordinatorWritingOptions::ForReplacing),
                Access::Delete => write(NSFileCoordinatorWritingOptions::ForDeleting),
            }
            if let Some(error) = error {
                let name = path.file_name().unwrap_or(OsStr::from_bytes(b"/"));
                let _ = answer.send(Err(io::Error::other(format!(
                    "Waiting for other apps to let go of “{}”: {}",
                    name.to_string_lossy(),
                    error.localizedDescription()
                ))));
            }
        });
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests;

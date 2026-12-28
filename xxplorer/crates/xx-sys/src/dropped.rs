//! Files dropped by a program that doesn't have them on disk, such as attachments from Outlook
//! and pictures from a browser (WIN-D02). Only Windows has such drops.
//!
//! GPUI's `ExternalPaths` then hold one path, which stands for them and leads nowhere. A place
//! that takes files calls [`take`], and gets them once they are in a private folder. A link from a
//! browser comes as its text, for [`crate::link_dnd`].

use std::path::PathBuf;
use std::sync::mpsc;

use anyhow::Context;

/// The files of a drop, which their program may still be giving.
pub struct Files(mpsc::Receiver<anyhow::Result<Vec<PathBuf>>>);

impl Files {
    /// Wait for them, on a thread that may.
    pub fn wait(self) -> anyhow::Result<Vec<PathBuf>> {
        let files = self.0.recv();
        files.context("The program they are dragged from gave no files")?
    }
}

/// Whether a drop's paths stand for such files.
pub fn is_offer(paths: &[PathBuf]) -> bool {
    #[cfg(windows)]
    return windows::is_offer(paths);
    #[cfg(not(windows))]
    {
        let _ = paths;
        false
    }
}

/// Ask for the files that a drop's paths stand for. Call it while the drop is handled.
pub fn take(paths: &[PathBuf]) -> Option<Files> {
    #[cfg(windows)]
    return windows::take(paths);
    #[cfg(not(windows))]
    {
        let _ = paths;
        None
    }
}

#[cfg(windows)]
pub use windows::accept;
#[cfg(windows)]
pub use xx_winapi::drops::{Held, held};

#[cfg(windows)]
mod windows {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Mutex, PoisonError, mpsc};

    use anyhow::Context;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use xx_winapi::drops::{self, Receiver, Take};

    use super::Files;
    use crate::clipboard::{keep, received};

    type Asked = (PathBuf, mpsc::Sender<anyhow::Result<Vec<PathBuf>>>);

    /// Who asked for the files of the drop that is being handled.
    static ASKED: Mutex<Option<Asked>> = Mutex::new(None);

    const STAND_IN: &str = "offered-";

    fn stand_in() -> PathBuf {
        static DRAGS: AtomicU64 = AtomicU64::new(1);
        let drag = DRAGS.fetch_add(1, Ordering::Relaxed);
        // Nothing can be there, even where the folder is unknown.
        let folder = received().unwrap_or_else(|_| PathBuf::from(r"C:\?"));
        folder.join(format!("{STAND_IN}{drag}?"))
    }

    pub(super) fn is_offer(paths: &[PathBuf]) -> bool {
        // No file on disk can have a question mark in its name.
        let [path] = paths else { return false };
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(STAND_IN) && name.ends_with('?'))
    }

    pub(super) fn take(paths: &[PathBuf]) -> Option<Files> {
        if !is_offer(paths) {
            return None;
        }
        let (sender, files) = mpsc::channel();
        let mut asked = ASKED.lock().unwrap_or_else(PoisonError::into_inner);
        *asked = Some((paths.first()?.clone(), sender));
        Some(Files(files))
    }

    fn wanted(path: &Path) -> Option<Take> {
        let mut asked = ASKED.lock().unwrap_or_else(PoisonError::into_inner);
        let (wanted, sender) = asked.take()?;
        if wanted != path {
            return None;
        }
        Some(Box::new(move |source| {
            let files = source
                .map_err(anyhow::Error::from)
                .and_then(|source| Ok(keep(source, &received()?)?))
                .context("Could not get the dropped files from their program");
            // Its window may be gone by now.
            let _ = sender.send(files);
        }))
    }

    /// Let `window` take such drops, and links. Call it on the window's thread.
    pub fn accept(window: &impl HasWindowHandle) -> anyhow::Result<()> {
        let handle = window.window_handle().map_err(|e| anyhow::anyhow!("{e}"))?;
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            anyhow::bail!("It is no window of Windows");
        };
        let receiver = Receiver { stand_in, wanted };
        Ok(drops::accept(handle.hwnd.get(), receiver)?)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn only_the_drop_that_was_asked_for_is_received() {
            let (first, second) = (stand_in(), stand_in());
            assert_ne!(first, second);
            assert!(!first.exists());
            assert!(first.is_absolute());
            assert!(!is_offer(&[first.clone(), second.clone()]));
            assert!(!is_offer(&[PathBuf::from(r"C:\offered-1")]));
            assert!(take(&[PathBuf::from(r"C:\a.txt")]).is_none());

            assert!(wanted(&first).is_none());
            let files = take(std::slice::from_ref(&first)).unwrap();
            // Another drag, so what was asked for never comes.
            assert!(wanted(&second).is_none());
            assert!(files.wait().is_err());

            let files = take(std::slice::from_ref(&second)).unwrap();
            let give = wanted(&second).unwrap();
            give(Err(std::io::ErrorKind::NotFound.into()));
            let error = files.wait().unwrap_err();
            assert!(error.to_string().contains("dropped files"), "{error:#}");
        }
    }
}

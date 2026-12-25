//! What the system shows while xxplorer works (MAC-H3, MAC-H4): an activity that keeps a Mac
//! from idle sleep and App Nap while a job runs, the Dock tile's progress bar and badge, and
//! Finder-style progress on the files being written, published through `NSProgress` so Finder
//! and other apps see it. The same channel works the other way: other apps' downloads and copies
//! into a folder can be watched, so xxplorer can show them.
//!
//! Linux has logind's inhibitor and Plasma's job tray instead. Windows has the progress on the
//! taskbar buttons (WIN-S10), and stays awake too.

use std::path::{Path, PathBuf};

/// Keeps the system from idle sleep and the app out of App Nap until dropped. On a Mac,
/// `pmset -g assertions` lists it under xxplorer with its reason, on Windows
/// `powercfg /requests`.
pub struct Activity {
    #[cfg(target_os = "macos")]
    _token: mac::Token,
    /// Without it the PC may sleep during the work.
    #[cfg(windows)]
    _request: Option<std::os::windows::io::OwnedHandle>,
}

impl Activity {
    pub fn begin(reason: &str) -> Self {
        #[cfg(target_os = "linux")]
        let _ = reason;
        Self {
            #[cfg(windows)]
            _request: xx_winapi::awake::stay_awake(reason).ok(),
            #[cfg(target_os = "macos")]
            _token: mac::Token::begin(reason),
        }
    }
}

/// Show running jobs on the Dock tile: a progress bar when `fraction` is known, and the number
/// of jobs as a badge when there is more than one. `None` and zero clear both. Call it on the
/// main thread; elsewhere it does nothing. On Windows the taskbar buttons show the progress.
pub fn dock(fraction: Option<f64>, jobs: usize) {
    #[cfg(target_os = "macos")]
    mac::dock(fraction, jobs);
    #[cfg(windows)]
    {
        use xx_winapi::taskbar::{Progress, show};
        show(match fraction {
            _ if jobs == 0 => Progress::None,
            None => Progress::Unknown,
            Some(part) => Progress::Part(part),
        });
    }
    #[cfg(target_os = "linux")]
    let _ = (fraction, jobs);
}

/// What a file progress says the work is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileWork {
    Copying,
    Moving,
    Downloading,
    Decompressing,
}

/// Progress on one file being written, shown by Finder on the file until dropped.
pub struct FileProgress {
    #[cfg(target_os = "macos")]
    progress: mac::Published,
}

impl FileProgress {
    pub fn publish(path: &Path, work: FileWork, total: u64) -> Self {
        #[cfg(not(target_os = "macos"))]
        let _ = (path, work, total);
        Self {
            #[cfg(target_os = "macos")]
            progress: mac::Published::new(path, work, total),
        }
    }

    pub fn set(&self, done: u64) {
        #[cfg(target_os = "macos")]
        self.progress.set(done);
        #[cfg(not(target_os = "macos"))]
        let _ = done;
    }
}

/// Another app's progress on a file in a watched folder.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    pub path: PathBuf,
    pub fraction: f64,
}

/// Watches a folder for progress other apps publish on its items (Safari's downloads, Finder's
/// copies), until dropped.
pub struct Watch {
    #[cfg(target_os = "macos")]
    inner: mac::Watch,
}

impl Watch {
    pub fn folder(folder: &Path) -> Self {
        #[cfg(not(target_os = "macos"))]
        let _ = folder;
        Self {
            #[cfg(target_os = "macos")]
            inner: mac::Watch::new(folder),
        }
    }

    /// The items with unfinished progress now.
    pub fn now(&self) -> Vec<Seen> {
        #[cfg(target_os = "macos")]
        return self.inner.now();
        #[cfg(not(target_os = "macos"))]
        Vec::new()
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};
    use std::ptr::NonNull;
    use std::sync::{Arc, Mutex};

    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, ProtocolObject};
    use objc2_app_kit::{
        NSApplication, NSImageView, NSProgressIndicator, NSProgressIndicatorStyle, NSView,
    };
    use objc2_foundation::{
        NSActivityOptions, NSObjectProtocol, NSPoint, NSProcessInfo, NSProgress,
        NSProgressFileOperationKindCopying,
        NSProgressFileOperationKindDecompressingAfterDownloading,
        NSProgressFileOperationKindDownloading, NSProgressFileURLKey, NSProgressKindFile, NSRect,
        NSSize, NSString, NSURL,
    };

    use super::FileWork;

    fn file_url(path: &Path, folder: bool) -> Option<Retained<NSURL>> {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
        let start = NonNull::new(path.as_ptr().cast_mut())?;
        // SAFETY: the path is NUL-terminated and copied by the call.
        Some(unsafe {
            NSURL::fileURLWithFileSystemRepresentation_isDirectory_relativeToURL(
                start, folder, None,
            )
        })
    }

    /// The path as the URL spells it: the file-system form would decompose accents, and rows
    /// are matched by name.
    fn url_path(url: &NSURL) -> Option<PathBuf> {
        Some(PathBuf::from(url.path()?.to_string()))
    }

    pub(super) struct Token(Retained<ProtocolObject<dyn NSObjectProtocol>>);

    // SAFETY: NSProcessInfo's activity tokens may be ended from any thread.
    unsafe impl Send for Token {}
    unsafe impl Sync for Token {}

    impl Token {
        pub(super) fn begin(reason: &str) -> Self {
            // User-initiated: no idle sleep (the display may still sleep) and no App Nap.
            let options = NSActivityOptions::UserInitiatedAllowingIdleSystemSleep
                | NSActivityOptions::IdleSystemSleepDisabled;
            Self(
                NSProcessInfo::processInfo()
                    .beginActivityWithOptions_reason(options, &NSString::from_str(reason)),
            )
        }
    }

    impl Drop for Token {
        fn drop(&mut self) {
            // SAFETY: the token came from beginActivityWithOptions:reason:.
            unsafe { NSProcessInfo::processInfo().endActivity(&self.0) }
        }
    }

    struct Tile {
        view: Retained<NSView>,
        bar: Retained<NSProgressIndicator>,
    }

    thread_local! {
        static TILE: RefCell<Option<Tile>> = const { RefCell::new(None) };
    }

    pub(super) fn dock(fraction: Option<f64>, jobs: usize) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let app = NSApplication::sharedApplication(mtm);
        let tile = app.dockTile();
        let badge = (jobs > 1).then(|| NSString::from_str(&jobs.to_string()));
        tile.setBadgeLabel(badge.as_deref());
        let fraction = fraction.filter(|_| jobs > 0).map(|f| f.clamp(0., 1.));
        TILE.with_borrow_mut(|cached| match fraction {
            Some(fraction) => {
                let parts = cached.get_or_insert_with(|| {
                    let size = tile.size();
                    let frame = NSRect::new(NSPoint::new(0., 0.), size);
                    let view = match app.applicationIconImage() {
                        Some(icon) => Retained::into_super(Retained::into_super(
                            NSImageView::imageViewWithImage(&icon, mtm),
                        )),
                        None => NSView::initWithFrame(mtm.alloc(), frame),
                    };
                    view.setFrame(frame);
                    let bar_frame = NSRect::new(
                        NSPoint::new(size.width * 0.1, size.height * 0.06),
                        NSSize::new(size.width * 0.8, size.height * 0.12),
                    );
                    let bar = NSProgressIndicator::initWithFrame(mtm.alloc(), bar_frame);
                    bar.setStyle(NSProgressIndicatorStyle::Bar);
                    bar.setIndeterminate(false);
                    bar.setMinValue(0.);
                    bar.setMaxValue(1.);
                    view.addSubview(&bar);
                    Tile { view, bar }
                });
                parts.bar.setDoubleValue(fraction);
                tile.setContentView(Some(&parts.view));
            }
            None => tile.setContentView(None),
        });
        tile.display();
    }

    pub(super) struct Published(Retained<NSProgress>);

    // SAFETY: NSProgress is documented as thread-safe.
    unsafe impl Send for Published {}
    unsafe impl Sync for Published {}

    impl Published {
        pub(super) fn new(path: &Path, work: FileWork, total: u64) -> Self {
            let progress =
                NSProgress::progressWithTotalUnitCount(total.min(i64::MAX as u64) as i64);
            // SAFETY (the statics): Foundation's constants, live for the process.
            unsafe {
                progress.setKind(Some(NSProgressKindFile));
                let kind = match work {
                    // Foundation has no kind for a move: Finder shows its own moves as copies.
                    FileWork::Copying | FileWork::Moving => NSProgressFileOperationKindCopying,
                    FileWork::Downloading => NSProgressFileOperationKindDownloading,
                    FileWork::Decompressing => {
                        NSProgressFileOperationKindDecompressingAfterDownloading
                    }
                };
                progress.setFileOperationKind(Some(kind));
            }
            if let Some(url) = file_url(path, false) {
                progress.setFileURL(Some(&url));
            }
            progress.setCancellable(false);
            progress.setPausable(false);
            progress.publish();
            Self(progress)
        }

        pub(super) fn set(&self, done: u64) {
            self.0
                .setCompletedUnitCount(done.min(i64::MAX as u64) as i64);
        }
    }

    impl Drop for Published {
        fn drop(&mut self) {
            self.0.unpublish();
        }
    }

    pub(super) struct Watch {
        subscriber: Option<Retained<AnyObject>>,
        seen: Arc<Mutex<SeenList>>,
    }

    struct SeenList(Vec<(Retained<NSProgress>, PathBuf)>);
    // SAFETY: NSProgress is thread-safe; the list is only reached through the mutex.
    unsafe impl Send for SeenList {}

    // SAFETY: as SeenList; the subscriber token is only passed back to removeSubscriber.
    unsafe impl Send for Watch {}
    unsafe impl Sync for Watch {}

    impl Watch {
        pub(super) fn new(folder: &Path) -> Self {
            let seen = Arc::new(Mutex::new(SeenList(Vec::new())));
            // A folder's URL has to say so, or only the folder itself matches.
            let Some(url) = file_url(folder, true) else {
                return Self {
                    subscriber: None,
                    seen,
                };
            };
            let shared = seen.clone();
            let handler = RcBlock::new(move |progress: NonNull<NSProgress>| {
                // SAFETY: Foundation hands the handler a live NSProgress.
                let progress = unsafe { Retained::retain(progress.as_ptr()) };
                // What arrives is a stand-in whose fileURL is empty: the URL is in userInfo.
                // SAFETY (the key): a Foundation constant.
                let key = unsafe { NSProgressFileURLKey };
                if let Some(progress) = progress
                    && let Some(url) = (progress.userInfo().objectForKey(key))
                        .and_then(|url| url.downcast::<NSURL>().ok())
                    && let Some(path) = url_path(&url)
                {
                    let mut seen = shared.lock().unwrap();
                    seen.0.retain(|(_, known)| known != &path);
                    seen.0.push((progress, path));
                }
                // No unpublishing handler: finished or cancelled progress is dropped when read.
                std::ptr::null_mut()
            });
            // SAFETY: url is live; the handler is copied by Foundation and returns no block.
            let subscriber = unsafe {
                NSProgress::addSubscriberForFileURL_withPublishingHandler(
                    &url,
                    RcBlock::as_ptr(&handler),
                )
            };
            Self {
                subscriber: Some(subscriber),
                seen,
            }
        }

        pub(super) fn now(&self) -> Vec<super::Seen> {
            let mut seen = self.seen.lock().unwrap();
            seen.0
                .retain(|(progress, _)| !progress.isFinished() && !progress.isCancelled());
            seen.0
                .iter()
                .map(|(progress, path)| super::Seen {
                    path: path.clone(),
                    fraction: progress.fractionCompleted().clamp(0., 1.),
                })
                .collect()
        }
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            if let Some(subscriber) = &self.subscriber {
                // SAFETY: the token came from addSubscriberForFileURL:withPublishingHandler:.
                unsafe { NSProgress::removeSubscriber(subscriber) };
            }
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::process::Command;

    use super::*;

    fn assertions() -> String {
        let out = Command::new("/usr/bin/pmset")
            .args(["-g", "assertions"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[test]
    fn pmset_lists_a_job_only_while_it_runs() {
        let reason = format!("xxplorer test job {}", std::process::id());
        let activity = Activity::begin(&reason);
        let listed = assertions();
        assert!(listed.contains(&reason), "{listed}");
        let line = listed.lines().find(|l| l.contains(&reason)).unwrap();
        assert!(line.contains("PreventUserIdleSystemSleep"), "{line}");
        drop(activity);
        assert!(!assertions().contains(&reason));
    }
    // Watching another app's progress needs the main run loop: `examples/file_progress.rs`.
}

//! Asking before quitting while jobs run (MAC-H5). ⌘Q is xxplorer's own action and asks first,
//! but logging out, restarting and `quit` from another app go straight to AppKit's terminate,
//! which asks the app delegate's `applicationShouldTerminate:`. GPUI's delegate has no such
//! method, so [`install`] adds one: while a job runs, the first request is refused and
//! xxplorer is told to ask; once the person agrees, [`allow`] lets the next one through.
//! macOS then says that xxplorer stopped the log out, and the person logs out again.

use std::sync::atomic::{AtomicBool, Ordering};

static BUSY: AtomicBool = AtomicBool::new(false);
static ALLOWED: AtomicBool = AtomicBool::new(false);

/// Whether any job is running or paused.
pub fn set_busy(busy: bool) {
    BUSY.store(busy, Ordering::Relaxed);
}

/// The person agreed to quit: the next terminate goes ahead.
pub fn allow() {
    ALLOWED.store(true, Ordering::Relaxed);
}

/// Whether a terminate request should wait for the person, given the state above.
pub fn should_ask() -> bool {
    BUSY.load(Ordering::Relaxed) && !ALLOWED.load(Ordering::Relaxed)
}

/// Adds the terminate check to the app delegate; each refused request arrives on the channel.
/// Call it on the main thread once the app is running. Off macOS the channel stays quiet.
pub fn install() -> async_channel::Receiver<()> {
    let (tx, rx) = async_channel::unbounded();
    #[cfg(target_os = "macos")]
    mac::install(tx);
    #[cfg(not(target_os = "macos"))]
    drop(tx);
    rx
}

#[cfg(target_os = "macos")]
mod mac {
    use std::sync::OnceLock;

    use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
    use objc2::{MainThreadMarker, sel};
    use objc2_app_kit::NSApplication;

    static ASK: OnceLock<async_channel::Sender<()>> = OnceLock::new();

    /// NSApplicationTerminateReply.
    const CANCEL: usize = 0;
    const NOW: usize = 1;

    extern "C-unwind" fn should_terminate(_: *mut AnyObject, _: Sel, _: *mut AnyObject) -> usize {
        if super::should_ask() {
            if let Some(ask) = ASK.get() {
                let _ = ask.try_send(());
            }
            CANCEL
        } else {
            NOW
        }
    }

    pub(super) fn install(tx: async_channel::Sender<()>) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        if ASK.set(tx).is_err() {
            return;
        }
        let app = NSApplication::sharedApplication(mtm);
        let Some(delegate) = app.delegate() else {
            tracing::debug!("no app delegate to ask before terminating");
            return;
        };
        let object: &AnyObject = (*delegate).as_ref();
        let class: &AnyClass = object.class();
        let selector = sel!(applicationShouldTerminate:);
        // SAFETY: the function has the method's signature (NSUInteger, self, _cmd, id) and the
        // type string says so. class_addMethod leaves an existing method alone.
        let added = unsafe {
            let imp: Imp = std::mem::transmute(
                should_terminate
                    as extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> usize,
            );
            objc2::ffi::class_addMethod(
                (class as *const AnyClass).cast_mut(),
                selector,
                imp,
                c"Q@:@".as_ptr(),
            )
        };
        if !added.as_bool() {
            tracing::debug!("the app delegate already answers applicationShouldTerminate:");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_busy_app_asks_and_only_until_allowed() {
        set_busy(false);
        assert!(!should_ask());
        set_busy(true);
        assert!(should_ask());
        allow();
        assert!(!should_ask());
        ALLOWED.store(false, Ordering::Relaxed);
        set_busy(false);
    }
}

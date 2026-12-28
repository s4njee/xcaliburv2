//! What xxtract asks of macOS: "Extract Here" and "Extract To…" in Finder's right-click menu,
//! whether the app was started to do one of those, and the Trash.
//!
//! The menu entries are system Services. The bundle's Info.plist names them (`NSServices`,
//! scripts/bundle-macos.sh); the system runs them in the installed app, starting it if need be.
//! Modeled on xxplorer crates/xx-sys/src/open_service.rs @ 4bdf6b4829796f22404890338a1e948de7c48d53.

use std::{
    cell::{Cell, RefCell},
    io,
    path::{Path, PathBuf},
};

use async_channel::Sender;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::{Retained, autoreleasepool},
    runtime::{AnyObject, NSObject, NSObjectProtocol},
    sel,
};
use objc2_app_kit::{
    NSApplication, NSApplicationDidFinishLaunchingNotification,
    NSApplicationLaunchIsDefaultLaunchKey, NSPasteboard, NSPasteboardTypeFileURL,
};
use objc2_foundation::{
    NSDictionary, NSFileManager, NSNotification, NSNotificationCenter, NSNumber, NSString, NSURL,
    NSUserDefaults, ns_string,
};

use crate::DesktopAction;

/// What Finder, the Dock or another app asked for.
pub enum Request {
    Open(Vec<PathBuf>),
    Desktop(DesktopAction, Vec<PathBuf>),
}

struct State {
    requests: Sender<Request>,
    plain_launch: Cell<bool>,
}

thread_local! {
    /// AppKit does not keep the provider alive.
    static PROVIDER: RefCell<Option<Retained<Provider>>> = const { RefCell::new(None) };
}

define_class!(
    // SAFETY: NSObject has no subclassing rules, and Provider does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "XxtractServiceProvider"]
    #[ivars = State]
    struct Provider;

    unsafe impl NSObjectProtocol for Provider {}

    impl Provider {
        #[unsafe(method(extractHere:userData:error:))]
        fn extract_here(
            &self,
            pasteboard: &NSPasteboard,
            _user_data: Option<&NSString>,
            _error: *mut *mut NSString,
        ) {
            self.request(DesktopAction::ExtractHere, pasteboard);
        }

        #[unsafe(method(extractTo:userData:error:))]
        fn extract_to(
            &self,
            pasteboard: &NSPasteboard,
            _user_data: Option<&NSString>,
            _error: *mut *mut NSString,
        ) {
            self.request(DesktopAction::ExtractTo, pasteboard);
        }

        #[unsafe(method(launched:))]
        fn launched(&self, notification: &NSNotification) {
            // SAFETY: an AppKit constant.
            let key = unsafe { NSApplicationLaunchIsDefaultLaunchKey };
            let plain = notification
                .userInfo()
                .and_then(|info| info.objectForKey(key))
                .and_then(|value| value.downcast::<NSNumber>().ok())
                .is_none_or(|value| value.as_bool());
            self.ivars().plain_launch.set(plain);
        }
    }
);

impl Provider {
    fn request(&self, action: DesktopAction, pasteboard: &NSPasteboard) {
        let _ = self
            .ivars()
            .requests
            .try_send(Request::Desktop(action, paths_on(pasteboard)));
    }
}

/// The files a pasteboard holds, one per item.
fn paths_on(pasteboard: &NSPasteboard) -> Vec<PathBuf> {
    let Some(items) = pasteboard.pasteboardItems() else {
        return Vec::new();
    };
    // SAFETY: an AppKit constant.
    let file_url = unsafe { NSPasteboardTypeFileURL };
    items
        .iter()
        .filter_map(|item| item.stringForType(file_url))
        .filter_map(|text| NSURL::URLWithString(&text))
        .filter_map(|url| url.path().map(|path| PathBuf::from(path.to_string())))
        .collect()
}

/// Before the app runs: note how it was launched, and where to send what Finder asks for.
pub fn prepare(requests: Sender<Request>) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    // We reopen our own tabs. With windows of its own to restore, macOS would report a plain
    // launch as if something were to follow.
    let ours = NSDictionary::<NSString, AnyObject>::from_slices(
        &[ns_string!("ApplePersistenceIgnoreState")],
        &[AsRef::<AnyObject>::as_ref(&*NSNumber::new_bool(true))],
    );
    // SAFETY: a boolean for a boolean setting.
    unsafe { NSUserDefaults::standardUserDefaults().registerDefaults(&ours) };
    let provider: Retained<Provider> = {
        let this = Provider::alloc(mtm).set_ivars(State {
            requests,
            plain_launch: Cell::new(true),
        });
        // SAFETY: NSObject's init.
        unsafe { msg_send![super(this), init] }
    };
    // SAFETY: `launched:` takes the notification, and the provider lives as long as the app.
    unsafe {
        NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
            &provider,
            sel!(launched:),
            Some(NSApplicationDidFinishLaunchingNotification),
            None,
        );
    }
    PROVIDER.with_borrow_mut(|slot| *slot = Some(provider));
}

/// Offer the services. Once GPUI's application exists, after [`prepare`].
pub fn offer_services() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    PROVIDER.with_borrow(|provider| {
        if let Some(provider) = provider {
            // SAFETY: the provider answers the messages Info.plist names, and stays alive.
            unsafe { NSApplication::sharedApplication(mtm).setServicesProvider(Some(provider)) };
        }
    });
}

/// False when macOS says the app was started to open files or for a service. A request then
/// usually follows, but not always: saved window state counts too. Only known once the launch
/// notification has gone round.
pub fn plain_launch() -> bool {
    PROVIDER.with_borrow(|provider| {
        provider
            .as_ref()
            .is_none_or(|provider| provider.ivars().plain_launch.get())
    })
}

/// Move `path` to the Trash. Never falls back to deleting it.
pub(crate) fn trash(path: &Path) -> io::Result<()> {
    autoreleasepool(|_| {
        let url = NSURL::from_file_path(path)
            .ok_or_else(|| io::Error::other("macOS cannot address this path."))?;
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|error| io::Error::other(error.localizedDescription().to_string()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::NSPasteboardItem;
    use objc2_foundation::NSArray;

    #[test]
    fn the_service_reads_every_file_on_the_pasteboard() {
        let pasteboard = NSPasteboard::pasteboardWithUniqueName();
        // SAFETY: an AppKit constant.
        let file_url = unsafe { NSPasteboardTypeFileURL };
        let paths = ["/Users/me/One.zip", "/tmp/a b é.7z"];
        let items: Vec<_> = paths
            .iter()
            .map(|path| {
                let item = NSPasteboardItem::new();
                let url = NSURL::from_file_path(path).unwrap();
                item.setString_forType(&url.absoluteString().unwrap(), file_url);
                ProtocolObject::from_retained(item)
            })
            .collect();
        pasteboard.clearContents();
        assert!(pasteboard.writeObjects(&NSArray::from_retained_slice(&items)));
        assert_eq!(paths_on(&pasteboard), paths.map(PathBuf::from));
    }
}

//! "Open in xxplorer" in Finder's right-click menu (MAC-H7), as a system Service. The bundle's
//! Info.plist names it (`NSServices`, message `openInXxplorer`); the system runs it in the
//! installed app, starting it if need be, and System Settings ▸ Keyboard ▸ Keyboard Shortcuts ▸
//! Services can turn it off. A folder opens; another item is shown selected in its folder.
//! macOS only.

use std::cell::RefCell;
use std::path::PathBuf;

use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSApplication, NSPasteboard, NSPasteboardTypeFileURL};
use objc2_foundation::{NSString, NSURL};

/// Where to send what is opened, and the provider, kept alive while AppKit points at it.
type Open = (async_channel::Sender<Vec<PathBuf>>, Retained<Provider>);

thread_local! {
    static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) };
}

define_class!(
    // SAFETY: NSObject has no subclassing rules; the provider holds no state.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "XxplorerServiceProvider"]
    struct Provider;

    unsafe impl NSObjectProtocol for Provider {}

    impl Provider {
        #[unsafe(method(openInXxplorer:userData:error:))]
        fn open(
            &self,
            pasteboard: &NSPasteboard,
            _user_data: Option<&NSString>,
            _error: *mut *mut NSString,
        ) {
            let paths = paths_on(pasteboard);
            if !paths.is_empty() {
                OPEN.with_borrow(|open| open.as_ref().map(|(tx, _)| tx.try_send(paths)));
            }
        }
    }
);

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
        // `path`, not the file-system form, which decomposes accents: the name stays as the
        // folder lists it, so it can be selected.
        .filter_map(|url| url.path().map(|path| PathBuf::from(path.to_string())))
        .collect()
}

/// Offer the service; the result has what to open. Once, on the main thread.
pub fn install() -> Option<async_channel::Receiver<Vec<PathBuf>>> {
    let mtm = MainThreadMarker::new()?;
    let provider: Retained<Provider> = {
        let this = Provider::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's init.
        unsafe { msg_send![super(this), init] }
    };
    // SAFETY: the provider answers the one message Info.plist names, and is kept alive below.
    unsafe { NSApplication::sharedApplication(mtm).setServicesProvider(Some(&provider)) };
    let (tx, rx) = async_channel::unbounded();
    OPEN.with_borrow_mut(|open| *open = Some((tx, provider)));
    Some(rx)
}

#[cfg(test)]
mod tests {
    use objc2_app_kit::NSPasteboardItem;
    use objc2_foundation::NSArray;

    use super::*;

    #[test]
    fn the_service_reads_every_file_on_the_pasteboard() {
        let pasteboard = NSPasteboard::pasteboardWithUniqueName();
        // SAFETY: an AppKit constant.
        let file_url = unsafe { NSPasteboardTypeFileURL };
        let items: Vec<_> = ["/Users/me/Docs", "/tmp/a b é.txt"]
            .iter()
            .map(|path| {
                let item = NSPasteboardItem::new();
                let url = NSURL::from_file_path(path).unwrap();
                item.setString_forType(&url.absoluteString().unwrap(), file_url);
                item
            })
            .collect();
        pasteboard.clearContents();
        assert!(
            pasteboard.writeObjects(&NSArray::from_retained_slice(
                &items
                    .into_iter()
                    .map(objc2::runtime::ProtocolObject::from_retained)
                    .collect::<Vec<_>>()
            ))
        );
        assert_eq!(
            paths_on(&pasteboard),
            [
                PathBuf::from("/Users/me/Docs"),
                PathBuf::from("/tmp/a b é.txt")
            ]
        );
    }
}

//! The system's share sheet (MAC-C6). For files in iCloud Drive it also invites people to work
//! on them together, and shows who can open what is already shared.

use std::path::PathBuf;

/// Show the sheet for `paths` at a point of the active window, counted from its top left. Call
/// this from the main thread, outside other work of the window: the sheet may run its own event
/// loop. False: there was nowhere to show it.
#[cfg(target_os = "macos")]
pub fn show(paths: &[PathBuf], x: f64, y: f64) -> bool {
    use objc2::rc::Retained;
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSSharingServicePicker};
    use objc2_foundation::{NSArray, NSPoint, NSRect, NSRectEdge, NSSize, NSURL};
    use std::cell::RefCell;

    thread_local! {
        /// The sheet stays up after the call, so something has to keep it.
        static SHOWN: RefCell<Option<Retained<NSSharingServicePicker>>> = const { RefCell::new(None) };
    }
    let Some(main) = MainThreadMarker::new() else {
        return false;
    };
    let window = NSApplication::sharedApplication(main).keyWindow();
    let Some(view) = window.and_then(|window| window.contentView()) else {
        return false;
    };
    let urls: Vec<Retained<NSURL>> = paths.iter().filter_map(NSURL::from_file_path).collect();
    if urls.is_empty() {
        return false;
    }
    let items = NSArray::from_retained_slice(&urls);
    // SAFETY: file URLs are among the things that can be shared.
    let picker = unsafe {
        NSSharingServicePicker::initWithItems(
            NSSharingServicePicker::alloc(),
            items.cast_unchecked(),
        )
    };
    let y = if view.isFlipped() {
        y
    } else {
        view.bounds().size.height - y
    };
    let at = NSRect::new(NSPoint::new(x, y), NSSize::new(1., 1.));
    SHOWN.with(|shown| shown.replace(Some(picker.clone())));
    picker.showRelativeToRect_ofView_preferredEdge(at, &view, NSRectEdge::MinY);
    true
}

/// Finder's AirDrop window: who is near, and who may see this Mac.
#[cfg(target_os = "macos")]
pub fn open_airdrop() -> bool {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSString, NSURL};
    let path = "/System/Library/CoreServices/Finder.app/Contents/Applications/AirDrop.app";
    let url = NSURL::fileURLWithPath(&NSString::from_str(path));
    NSWorkspace::sharedWorkspace().openURL(&url)
}

/// Ask who gets `paths` by AirDrop. Call this like [`show`]. False: AirDrop can't take them, or
/// is off.
#[cfg(target_os = "macos")]
pub fn airdrop(paths: &[PathBuf]) -> bool {
    use objc2::rc::Retained;
    use objc2_app_kit::{NSSharingService, NSSharingServiceNameSendViaAirDrop};
    use objc2_foundation::{NSArray, NSURL};
    use std::cell::RefCell;

    thread_local! {
        static SENDING: RefCell<Option<Retained<NSSharingService>>> = const { RefCell::new(None) };
    }
    let urls: Vec<Retained<NSURL>> = paths.iter().filter_map(NSURL::from_file_path).collect();
    if urls.is_empty() {
        return false;
    }
    let items = NSArray::from_retained_slice(&urls);
    // SAFETY: the name is the system's, and file URLs are among the things that can be shared.
    unsafe {
        let name = NSSharingServiceNameSendViaAirDrop;
        let Some(service) = NSSharingService::sharingServiceNamed(name) else {
            return false;
        };
        let items = items.cast_unchecked();
        if !service.canPerformWithItems(Some(items)) {
            return false;
        }
        service.performWithItems(items);
        SENDING.with(|sending| sending.replace(Some(service)));
    }
    true
}

#[cfg(not(target_os = "macos"))]
pub fn show(_: &[PathBuf], _: f64, _: f64) -> bool {
    false
}

//! The system's preview in a window. Views need the main thread, so there is no test harness.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    use std::ptr::NonNull;
    use std::time::Duration;

    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSBackingStoreType, NSView, NSWindow, NSWindowStyleMask};
    use objc2_core_foundation::{CFRunLoop, kCFRunLoopDefaultMode};
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    use raw_window_handle::{
        AppKitWindowHandle, HandleError, HasWindowHandle, RawWindowHandle, WindowHandle,
    };
    use xx_sys::quick_look_view::{Host, Look, app, panel_is_open};

    struct Window(NonNull<std::ffi::c_void>);
    impl HasWindowHandle for Window {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            let raw = RawWindowHandle::AppKit(AppKitWindowHandle::new(self.0));
            // SAFETY: the view lives until the end of `main`.
            Ok(unsafe { WindowHandle::borrow_raw(raw) })
        }
    }

    let main = MainThreadMarker::new().expect("the main thread");
    app();
    let size = NSRect::new(NSPoint::new(0., 0.), NSSize::new(600., 400.));
    // SAFETY: never shown, and kept by us.
    let window = unsafe {
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(main),
            size,
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            true,
        );
        window.setReleasedWhenClosed(false);
        window
    };
    let content = window.contentView().unwrap();
    let host = NSView::initWithFrame(NSView::alloc(main), size);
    content.addSubview(&host);
    let handle = Window(NonNull::from(&*host).cast());

    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("ü.rtf");
    std::fs::write(&file, r"{\rtf1 hello}").unwrap();
    let settle = || {
        // SAFETY: a constant, on the main thread.
        unsafe { CFRunLoop::run_in_mode(kCFRunLoopDefaultMode, 1.5, false) };
        std::thread::sleep(Duration::from_millis(10));
    };
    let mut look = Look::new(&Host::of(&handle).unwrap()).expect("a view");
    look.place(&file, (10., 20., 300., 200.), true);
    settle();
    assert_eq!(look.shown(), Some(&*file));
    let views = content.subviews();
    assert_eq!(views.len(), 2);
    let frame = views.objectAtIndex(1).frame();
    assert_eq!(
        (frame.origin.x, frame.origin.y),
        (10., 180.),
        "from the top"
    );
    assert!(
        !views.objectAtIndex(1).subviews().is_empty(),
        "it drew something"
    );
    let sound = std::path::Path::new("/System/Library/Sounds/Ping.aiff");
    look.place(sound, (0., 0., 600., 400.), false);
    settle();
    assert_eq!(look.shown(), Some(sound));
    // As after a click in it.
    let inside = content.subviews().objectAtIndex(1);
    window.makeFirstResponder(Some(&inside));
    let has_keys = |view: &NSView| {
        let first = window.firstResponder();
        first.is_some_and(|first| first.downcast_ref::<NSView>() == Some(view))
    };
    assert!(has_keys(&inside));
    drop(look);
    assert!(has_keys(&host), "the keys come back");
    assert_eq!(content.subviews().len(), 1, "it leaves with us");
    assert!(!panel_is_open());
    println!("ok");
}

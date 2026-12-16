//! Quick Look itself, for what xxplorer can't draw (MAC-Q2): a view of the system's placed over
//! a part of our window, and Apple's own panel for those who prefer it. Main thread, macOS only.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::time::SystemTime;

use block2::RcBlock;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, class, define_class, msg_send};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSApplication, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSResponder, NSView,
    NSWindowOrderingMode,
};
use objc2_foundation::{NSInteger, NSPoint, NSRect, NSSize, NSURL};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

#[link(name = "Quartz", kind = "framework")]
unsafe extern "C" {}

/// Space, Escape and the arrows: they are for the file list, whoever was clicked last.
const LIST_KEYS: [u16; 6] = [49, 53, 123, 124, 125, 126];

/// The system's view of one file at a time. Dropping it takes it out of the window.
pub struct Look {
    view: Retained<NSView>,
    host: Retained<NSView>,
    monitor: Option<Retained<AnyObject>>,
    shown: Option<(PathBuf, Option<SystemTime>)>,
    frame: NSRect,
    dark: Option<bool>,
}

/// The view that fills one of our windows.
#[derive(Clone)]
pub struct Host(Retained<NSView>);

impl Host {
    pub fn of(window: &impl HasWindowHandle) -> Option<Self> {
        let RawWindowHandle::AppKit(handle) = window.window_handle().ok()?.as_raw() else {
            return None;
        };
        // SAFETY: the handle is of a window that is open, and its view is an NSView.
        unsafe { Retained::retain(handle.ns_view.as_ptr().cast::<NSView>()) }.map(Self)
    }
}

/// The keys go back to `host` if something in `view` has them.
fn hand_back(view: &NSView, host: &NSView) {
    if let Some(window) = view.window()
        && let Some(first) = window.firstResponder()
        && let Some(first) = first.downcast_ref::<NSView>()
        && first.isDescendantOf(view)
    {
        window.makeFirstResponder(Some(host as &NSResponder));
    }
}

impl Look {
    pub fn new(Host(host): &Host) -> Option<Self> {
        let main = MainThreadMarker::new()?;
        let host = host.clone();
        // SAFETY: views keep their parents alive here, as ours is in an open window.
        let parent = unsafe { host.superview() }?;
        // SAFETY: the message and its types are QLPreviewView's, which is an NSView.
        let view: Retained<NSView> = unsafe {
            let view: Allocated<AnyObject> = msg_send![class!(QLPreviewView), alloc];
            let view: Option<Retained<AnyObject>> =
                msg_send![view, initWithFrame: NSRect::ZERO, style: 0_usize];
            let view = Retained::cast_unchecked::<NSView>(view?);
            let () = msg_send![&*view, setAutostarts: true];
            // We say when it ends, also in a window that stays open.
            let () = msg_send![&*view, setShouldCloseWithWindow: false];
            view
        };
        parent.addSubview_positioned_relativeTo(&view, NSWindowOrderingMode::Above, Some(&host));
        let keys = {
            let (view, host) = (view.clone(), host.clone());
            RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
                // SAFETY: AppKit passes the event it is about to deliver.
                let pressed = unsafe { event.as_ref() };
                let plain = !pressed.modifierFlags().intersects(
                    NSEventModifierFlags::Command
                        | NSEventModifierFlags::Control
                        | NSEventModifierFlags::Option,
                );
                if plain
                    && LIST_KEYS.contains(&pressed.keyCode())
                    && pressed.window(main) == view.window()
                {
                    hand_back(&view, &host);
                }
                event.as_ptr()
            })
        };
        // SAFETY: the block takes and gives what AppKit asks for.
        let monitor = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &keys)
        };
        Some(Self {
            view,
            host,
            monitor,
            shown: None,
            frame: NSRect::ZERO,
            dark: None,
        })
    }

    /// Show `file` in this part of the window, in points from its top left corner. Cheap when
    /// nothing changed, so call it for every frame.
    pub fn place(&mut self, file: &Path, (x, y, w, h): (f64, f64, f64, f64), dark: bool) {
        // SAFETY: as above.
        if let Some(parent) = unsafe { self.view.superview() } {
            let y = match parent.isFlipped() {
                true => y,
                false => parent.bounds().size.height - y - h,
            };
            let frame = NSRect::new(NSPoint::new(x, y), NSSize::new(w.max(1.), h.max(1.)));
            if frame != self.frame {
                self.frame = frame;
                self.view.setFrame(frame);
            }
        }
        if self.dark != Some(dark) {
            self.dark = Some(dark);
            // SAFETY: constants of AppKit.
            let name = unsafe {
                match dark {
                    true => NSAppearanceNameDarkAqua,
                    false => NSAppearanceNameAqua,
                }
            };
            self.view
                .setAppearance(NSAppearance::appearanceNamed(name).as_deref());
        }
        let version = std::fs::metadata(file)
            .and_then(|meta| meta.modified())
            .ok();
        let same = |shown: &(PathBuf, _)| shown.0 == file;
        if !self
            .shown
            .as_ref()
            .is_some_and(|shown| same(shown) && shown.1 == version)
        {
            let url = NSURL::from_file_path(file);
            // SAFETY: a file URL can be a preview item.
            unsafe {
                if self.shown.as_ref().is_some_and(same) {
                    let () = msg_send![&*self.view, refreshPreviewItem];
                } else {
                    let () = msg_send![&*self.view, setPreviewItem: url.as_deref()];
                }
            }
            self.shown = Some((file.to_owned(), version));
        }
    }

    pub fn shown(&self) -> Option<&Path> {
        self.shown.as_ref().map(|(path, _)| path.as_path())
    }
}

impl Drop for Look {
    fn drop(&mut self) {
        hand_back(&self.view, &self.host);
        // SAFETY: the monitor is the one that was added; a closed view isn't used again.
        unsafe {
            if let Some(monitor) = self.monitor.take() {
                NSEvent::removeMonitor(&monitor);
            }
            let () = msg_send![&*self.view, close];
        }
        self.view.removeFromSuperview();
    }
}

struct Items {
    files: RefCell<Vec<Retained<NSURL>>>,
    /// Our view, which gets the keys the panel has no use for.
    host: RefCell<Option<Retained<NSView>>>,
}

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and there is no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "XxplorerQuickLookItems"]
    #[ivars = Items]
    struct Source;

    unsafe impl NSObjectProtocol for Source {}

    impl Source {
        #[unsafe(method(numberOfPreviewItemsInPreviewPanel:))]
        fn count(&self, _: &AnyObject) -> NSInteger {
            self.ivars().files.borrow().len() as NSInteger
        }

        #[unsafe(method_id(previewPanel:previewItemAtIndex:))]
        fn item(&self, _: &AnyObject, index: NSInteger) -> Option<Retained<NSURL>> {
            let files = self.ivars().files.borrow();
            (usize::try_from(index).ok()).and_then(|index| files.get(index).cloned())
        }

        #[unsafe(method(previewPanel:handleEvent:))]
        fn handle(&self, _: &AnyObject, event: &NSEvent) -> Bool {
            let arrow = (123..=126).contains(&event.keyCode());
            // With several files the arrows go through them, as in Finder.
            if event.r#type() != NSEventType::KeyDown
                || !arrow
                || self.ivars().files.borrow().len() > 1
            {
                return Bool::NO;
            }
            let host = self.ivars().host.borrow().clone();
            if let Some(host) = host {
                host.keyDown(event);
            }
            Bool::YES
        }
    }
);

thread_local! {
    static SOURCE: RefCell<Option<Retained<Source>>> = const { RefCell::new(None) };
}

fn panel(only_if_there: bool) -> Option<Retained<AnyObject>> {
    MainThreadMarker::new()?;
    // SAFETY: QLPreviewPanel's own messages.
    unsafe {
        let class = class!(QLPreviewPanel);
        if only_if_there {
            let there: bool = msg_send![class, sharedPreviewPanelExists];
            if !there {
                return None;
            }
        }
        msg_send![class, sharedPreviewPanel]
    }
}

pub fn panel_is_open() -> bool {
    // SAFETY: the panel is a window.
    panel(true).is_some_and(|panel| unsafe { msg_send![&*panel, isVisible] })
}

fn source(main: MainThreadMarker) -> Retained<Source> {
    SOURCE.with_borrow_mut(|source| {
        source
            .get_or_insert_with(|| {
                let source = Source::alloc(main).set_ivars(Items {
                    files: RefCell::default(),
                    host: RefCell::default(),
                });
                // SAFETY: NSObject's plain initialiser.
                unsafe { msg_send![super(source), init] }
            })
            .clone()
    })
}

/// Open Apple's panel on `files`. Not from inside other work of the window: it takes the keys
/// away from it at once.
pub fn open_panel(host: &Host, files: &[PathBuf]) {
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let source = source(main);
    source.ivars().host.replace(Some(host.0.clone()));
    let Some(panel) = panel(false) else {
        return;
    };
    // SAFETY: the source answers the messages of both protocols that matter here, and lives on
    // in the thread local.
    unsafe {
        let () = msg_send![&*panel, setDataSource: &*source];
        let () = msg_send![&*panel, setDelegate: &*source];
    }
    update_panel(files);
    // SAFETY: the panel is a window.
    let () = unsafe { msg_send![&*panel, makeKeyAndOrderFront: None::<&AnyObject>] };
}

/// Show `files` in the panel that is open. Nothing to show leaves it as it is.
pub fn update_panel(files: &[PathBuf]) {
    let (Some(main), Some(panel)) = (MainThreadMarker::new(), panel(true)) else {
        return;
    };
    let source = source(main);
    let files: Vec<_> = files.iter().filter_map(NSURL::from_file_path).collect();
    if files.is_empty() || *source.ivars().files.borrow() == files {
        return;
    }
    source.ivars().files.replace(files);
    // SAFETY: QLPreviewPanel's own message.
    let () = unsafe { msg_send![&*panel, reloadData] };
}

pub fn close_panel() {
    if let Some(panel) = panel(true) {
        // SAFETY: the panel is a window.
        let () = unsafe { msg_send![&*panel, orderOut: None::<&AnyObject>] };
    }
}

/// For the test of this file, which has the main thread to itself.
#[doc(hidden)]
pub fn app() -> Option<Retained<NSApplication>> {
    Some(NSApplication::sharedApplication(MainThreadMarker::new()?))
}

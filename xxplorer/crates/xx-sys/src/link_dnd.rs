//! Links dragged in from a browser (DL-04.1).
//!
//! GPUI hands an app only dropped files, as `ExternalPaths`. So a dragged web link comes as an
//! entry there too: the link's text, which is no file's path because it isn't absolute.
//! [`from_paths`] reads it back. On Linux xxplorer's patched GPUI does that
//! (`scripts/patch-gpui.sh`), and on a Mac [`install`].
//! On Windows [`crate::dropped`] does.

use std::path::{Path, PathBuf};

/// The links in a drop's paths, if that's what they are. A drop holds either files or links.
pub fn from_paths(paths: &[PathBuf]) -> Option<Vec<String>> {
    if paths.is_empty() {
        return None;
    }
    paths.iter().map(|path| link(path)).collect()
}

fn link(path: &Path) -> Option<String> {
    let text = path.to_str()?;
    is_link(text).then(|| text.to_owned())
}

fn is_link(text: &str) -> bool {
    ["http://", "https://"].iter().any(|scheme| {
        text.get(..scheme.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    })
}

#[cfg(target_os = "macos")]
pub use macos::install;

#[cfg(target_os = "macos")]
// GPUI reads file names by the old type, so that is the one to look for.
#[allow(deprecated)]
mod macos {
    use std::ffi::{CStr, c_void};
    use std::sync::OnceLock;

    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::{AnyClass, AnyObject, Imp, NSObject, Sel};
    use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send, sel};
    use objc2_app_kit::{NSFilenamesPboardType, NSPasteboard, NSPasteboardTypeURL};
    use objc2_foundation::{NSArray, NSPoint, NSString};

    /// GPUI's window classes, which take the drops.
    const WINDOWS: [&CStr; 2] = [c"GPUIWindow", c"GPUIPanel"];

    type Entered = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> usize;
    type Register = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject);

    /// GPUI's own `draggingEntered:`, the same for both classes.
    static ENTERED: OnceLock<Entered> = OnceLock::new();

    /// Let GPUI's windows take links as well as files. Call it before opening one. `false` if
    /// GPUI isn't built as expected, and then links are refused as they were.
    pub fn install() -> bool {
        WINDOWS.iter().all(|name| {
            AnyClass::get(name).is_some_and(|class| take_links(class) && register_links(class))
        })
    }

    /// Make `class` see the links of a drag with no files as its file names.
    pub(super) fn take_links(class: &AnyClass) -> bool {
        let Some(method) = class.instance_method(sel!(draggingEntered:)) else {
            return false;
        };
        let ours: Entered = entered;
        if std::ptr::fn_addr_eq(method.implementation(), as_imp(ours as *const c_void)) {
            return true;
        }
        // SAFETY: the method has this signature by the NSDraggingDestination protocol, and
        // `entered` has it too.
        unsafe {
            let original = std::mem::transmute::<Imp, Entered>(method.implementation());
            ENTERED.get_or_init(|| original);
            method.set_implementation(as_imp(ours as *const c_void));
        }
        true
    }

    /// GPUI registers each new window for files. Add links to that.
    fn register_links(class: &AnyClass) -> bool {
        let ours: Register = register;
        // SAFETY: `register` has the signature the type string gives. The method is inherited
        // from NSWindow, so it is added over it here, and only the first time.
        unsafe {
            objc2::ffi::class_addMethod(
                std::ptr::from_ref(class).cast_mut(),
                sel!(registerForDraggedTypes:),
                as_imp(ours as *const c_void),
                c"v@:@".as_ptr(),
            );
        }
        true
    }

    fn as_imp(function: *const c_void) -> Imp {
        // SAFETY: only called with methods' functions; both are plain function pointers.
        unsafe { std::mem::transmute::<*const c_void, Imp>(function) }
    }

    unsafe extern "C-unwind" fn register(this: *mut AnyObject, sel: Sel, types: *mut AnyObject) {
        let Some(inherited) =
            AnyClass::get(c"NSWindow").and_then(|class| class.instance_method(sel))
        else {
            return;
        };
        // SAFETY: AppKit's method, with the arguments GPUI gave: an array of type names.
        unsafe {
            let inherited = std::mem::transmute::<Imp, Register>(inherited.implementation());
            let types: &NSArray<NSString> = &*types.cast();
            let with_links = types.arrayByAddingObject(NSPasteboardTypeURL);
            inherited(this, sel, Retained::as_ptr(&with_links).cast_mut().cast());
        }
    }

    unsafe extern "C-unwind" fn entered(
        this: *mut AnyObject,
        sel: Sel,
        info: *mut AnyObject,
    ) -> usize {
        let Some(original) = ENTERED.get() else {
            return 0;
        };
        autoreleasepool(|_| {
            // SAFETY: AppKit passes an NSDraggingInfo, which has a pasteboard. The stand-in
            // answers all that GPUI asks of one here.
            unsafe {
                let pasteboard: Option<Retained<NSPasteboard>> =
                    msg_send![info, draggingPasteboard];
                let links = pasteboard.map(|p| links_on(&p)).unwrap_or_default();
                if links.is_empty() {
                    return original(this, sel, info);
                }
                let Some(info) = Retained::retain(info) else {
                    return 0;
                };
                let stand_in = LinkDrag::new(info, &links);
                original(this, sel, Retained::as_ptr(&stand_in).cast_mut().cast())
            }
        })
    }

    /// The web links on it, unless it has files.
    pub(super) fn links_on(pasteboard: &NSPasteboard) -> Vec<String> {
        // SAFETY: both are constants of AppKit.
        let (files, url) = unsafe { (NSFilenamesPboardType, NSPasteboardTypeURL) };
        let has_files = pasteboard
            .types()
            .is_some_and(|types| types.containsObject(files));
        if has_files {
            return Vec::new();
        }
        let items = pasteboard.pasteboardItems();
        let mut links: Vec<String> = Vec::new();
        for item in items.iter().flat_map(|items| items.iter()) {
            if let Some(link) = item.stringForType(url).map(|text| text.to_string())
                && super::is_link(&link)
                && !links.contains(&link)
            {
                links.push(link);
            }
        }
        links
    }

    pub(super) struct Drag {
        info: Retained<AnyObject>,
        links: Retained<NSArray<NSString>>,
    }

    define_class!(
        /// What GPUI sees instead of the drag: the same place and source, and as its own
        /// pasteboard, links where file names would be.
        // SAFETY: NSObject has no rules for subclasses, and this has no Drop.
        #[unsafe(super(NSObject))]
        #[ivars = Drag]
        pub(super) struct LinkDrag;

        impl LinkDrag {
            #[unsafe(method_id(draggingPasteboard))]
            fn pasteboard(&self) -> Retained<Self> {
                use objc2::Message;
                self.retain()
            }

            #[unsafe(method_id(propertyListForType:))]
            fn property_list(&self, _type: &NSString) -> Retained<NSArray<NSString>> {
                self.ivars().links.clone()
            }

            #[unsafe(method(draggingLocation))]
            fn location(&self) -> NSPoint {
                // SAFETY: the real drag has this method.
                unsafe { msg_send![&*self.ivars().info, draggingLocation] }
            }

            #[unsafe(method_id(draggingSource))]
            fn source(&self) -> Option<Retained<AnyObject>> {
                // SAFETY: the real drag has this method.
                unsafe { msg_send![&*self.ivars().info, draggingSource] }
            }
        }
    );

    impl LinkDrag {
        fn new(info: Retained<AnyObject>, links: &[String]) -> Retained<Self> {
            let links: Vec<_> = links.iter().map(|link| NSString::from_str(link)).collect();
            let this = Self::alloc().set_ivars(Drag {
                info,
                links: NSArray::from_retained_slice(&links),
            });
            // SAFETY: NSObject's init.
            unsafe { msg_send![super(this), init] }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use objc2::ClassType;
        use objc2_app_kit::NSPasteboardTypeFileURL;
        use std::cell::RefCell;

        define_class!(
            // SAFETY: NSObject has no rules for subclasses, and this has no Drop.
            #[unsafe(super(NSObject))]
            #[ivars = Retained<NSPasteboard>]
            struct FakeDrag;

            impl FakeDrag {
                #[unsafe(method_id(draggingPasteboard))]
                fn pasteboard(&self) -> Retained<NSPasteboard> {
                    self.ivars().clone()
                }

                #[unsafe(method(draggingLocation))]
                fn location(&self) -> NSPoint {
                    NSPoint::new(3., 4.)
                }

                #[unsafe(method_id(draggingSource))]
                fn source(&self) -> Option<Retained<AnyObject>> {
                    None
                }
            }
        );

        define_class!(
            /// Reads a drag as GPUI's window does.
            // SAFETY: NSObject has no rules for subclasses, and this has no Drop.
            #[unsafe(super(NSObject))]
            #[ivars = RefCell<Option<(Vec<String>, NSPoint)>>]
            struct FakeWindow;

            impl FakeWindow {
                #[unsafe(method(draggingEntered:))]
                fn entered(&self, info: &AnyObject) -> usize {
                    // SAFETY: as GPUI's `external_paths_from_event`.
                    unsafe {
                        let pasteboard: Retained<AnyObject> = msg_send![info, draggingPasteboard];
                        let names: Option<Retained<NSArray<NSString>>> =
                            msg_send![&*pasteboard, propertyListForType: NSFilenamesPboardType];
                        let Some(names) = names else { return 0 };
                        let names = names.iter().map(|name| name.to_string()).collect();
                        let place: NSPoint = msg_send![info, draggingLocation];
                        let source: Option<Retained<AnyObject>> = msg_send![info, draggingSource];
                        assert!(source.is_none());
                        *self.ivars().borrow_mut() = Some((names, place));
                    }
                    1
                }
            }
        );

        #[test]
        fn a_window_sees_links_as_files() {
            assert!(take_links(FakeWindow::class()));
            assert!(take_links(FakeWindow::class()), "twice is once");
            let window = FakeWindow::alloc().set_ivars(RefCell::default());
            // SAFETY: NSObject's init.
            let window: Retained<FakeWindow> = unsafe { msg_send![super(window), init] };
            // SAFETY: constants of AppKit.
            let (url, file) = unsafe { (NSPasteboardTypeURL, NSPasteboardTypeFileURL) };
            for (kind, text, seen) in [
                (
                    url,
                    "https://a.org/x.iso?y=1",
                    Some("https://a.org/x.iso?y=1"),
                ),
                (url, "mailto:me@a.org", None),
                (file, "file:///private/tmp/", Some("/private/tmp")),
            ] {
                let pasteboard = NSPasteboard::pasteboardWithUniqueName();
                pasteboard.clearContents();
                assert!(pasteboard.setString_forType(&NSString::from_str(text), kind));
                let drag = FakeDrag::alloc().set_ivars(pasteboard);
                // SAFETY: NSObject's init, then the method the class above has.
                let taken: usize = unsafe {
                    let drag: Retained<FakeDrag> = msg_send![super(drag), init];
                    msg_send![&*window, draggingEntered: &*drag]
                };
                assert_eq!(taken, usize::from(seen.is_some()), "{text}");
                let got = window.ivars().borrow_mut().take();
                assert_eq!(
                    got.map(|(names, place)| {
                        assert_eq!(place, NSPoint::new(3., 4.));
                        names
                            .iter()
                            .map(|n| n.trim_end_matches('/').to_owned())
                            .collect()
                    }),
                    seen.map(|name| vec![name.to_owned()]),
                    "{text}"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_told_from_files() {
        let paths = |all: &[&str]| all.iter().map(PathBuf::from).collect::<Vec<_>>();
        assert_eq!(
            from_paths(&paths(&["https://a.org/x", "HTTP://b.org/a%20b"])).unwrap(),
            ["https://a.org/x", "HTTP://b.org/a%20b"]
        );
        for files in [
            &[][..],
            &["/https://a.org/x"],
            &["/tmp/a", "https://a.org/x"],
            &["ftp://a.org/x"],
            &["http:/"],
        ] {
            assert_eq!(from_paths(&paths(files)), None, "{files:?}");
        }
    }
}

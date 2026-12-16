//! What scripts can ask of xxplorer (MAC-S10): its selection, its folder, and to show an item.
//! `assets/macos/xxplorer.sdef` describes the commands; AppKit makes the objects here when one
//! comes in. The Shortcuts app gets at them with its Run AppleScript action. macOS only.

use std::cell::RefCell;
use std::path::PathBuf;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{ClassType, define_class};
use objc2_foundation::{NSArray, NSScriptCommand, NSString, NSURL};

thread_local! {
    static FOLDER: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    static REVEAL: RefCell<Option<async_channel::Sender<PathBuf>>> = const { RefCell::new(None) };
}

/// The folder in the window in front. Main thread.
pub fn set_folder(folder: Option<&PathBuf>) {
    FOLDER.with_borrow_mut(|now| {
        if now.as_ref() != folder {
            *now = folder.cloned();
        }
    });
}

define_class!(
    // SAFETY: NSScriptCommand has no rules for subclasses beyond the method below, and this one
    // has no state or Drop.
    #[unsafe(super(NSScriptCommand))]
    #[name = "XxplorerSelectedFilesCommand"]
    struct SelectedFiles;

    impl SelectedFiles {
        #[unsafe(method_id(performDefaultImplementation))]
        fn perform(&self) -> Option<Retained<AnyObject>> {
            let urls: Vec<_> = (crate::services::offered().iter())
                .filter_map(NSURL::from_file_path)
                .collect();
            Some(Retained::into_super(Retained::into_super(
                NSArray::from_retained_slice(&urls),
            )))
        }
    }
);

define_class!(
    // SAFETY: as above.
    #[unsafe(super(NSScriptCommand))]
    #[name = "XxplorerCurrentFolderCommand"]
    struct CurrentFolder;

    impl CurrentFolder {
        #[unsafe(method_id(performDefaultImplementation))]
        fn perform(&self) -> Option<Retained<AnyObject>> {
            let url = FOLDER.with_borrow(|folder| NSURL::from_file_path(folder.as_ref()?));
            url.map(|url| Retained::into_super(Retained::into_super(url)))
        }
    }
);

define_class!(
    // SAFETY: as above.
    #[unsafe(super(NSScriptCommand))]
    #[name = "XxplorerRevealCommand"]
    struct Reveal;

    impl Reveal {
        #[unsafe(method_id(performDefaultImplementation))]
        fn perform(&self) -> Option<Retained<AnyObject>> {
            let path = self.directParameter().and_then(|item| {
                if let Some(url) = item.downcast_ref::<NSURL>() {
                    return url.to_file_path();
                }
                Some(item.downcast_ref::<NSString>()?.to_string().into())
            });
            REVEAL.with_borrow(|reveal| reveal.as_ref()?.try_send(path?).ok());
            None
        }
    }
);

/// Make the commands known; the result says what to show. Once, on the main thread.
pub fn install() -> async_channel::Receiver<PathBuf> {
    // AppKit looks for them by name, so they have to be there first.
    SelectedFiles::class();
    CurrentFolder::class();
    Reveal::class();
    let (tx, rx) = async_channel::unbounded();
    REVEAL.with_borrow_mut(|reveal| *reveal = Some(tx));
    rx
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::msg_send;

    fn run<T: ClassType>(parameter: Option<&AnyObject>) -> Option<Retained<AnyObject>> {
        // SAFETY: a plain command, made as any object is, and asked what AppKit would ask.
        unsafe {
            let command: Retained<NSScriptCommand> = msg_send![T::class(), new];
            command.setDirectParameter(parameter);
            command.performDefaultImplementation()
        }
    }

    #[test]
    fn scripts_get_the_selection_and_the_folder() {
        let reveal = install();
        assert!(run::<CurrentFolder>(None).is_none());
        let folder = PathBuf::from("/private/tmp");
        set_folder(Some(&folder));
        let answer = run::<CurrentFolder>(None).unwrap();
        let url = answer.downcast_ref::<NSURL>().unwrap();
        assert_eq!(url.to_file_path().unwrap(), folder);

        crate::services::offer(&["/tmp/é".as_ref(), "/tmp/b".as_ref()]);
        let answer = run::<SelectedFiles>(None).unwrap();
        assert_eq!(answer.downcast_ref::<NSArray>().unwrap().count(), 2);

        let url = NSURL::from_file_path("/private/tmp").unwrap();
        run::<Reveal>(Some(&url));
        assert_eq!(reveal.try_recv().unwrap(), folder);
    }
}

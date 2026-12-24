//! xxplorer's item at the right of the Mac's menu bar (MAC-H10): a folder with a menu of the
//! running jobs, free space and recent folders. The rows come from the UI, which also hears what
//! was chosen. Main thread only; elsewhere these do nothing. macOS only.

use std::cell::RefCell;
use std::path::PathBuf;

use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSImage, NSMenu, NSMenuDelegate, NSMenuItem, NSStatusBar, NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_foundation::{NSString, ns_string};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    /// The menu is opening: a good time to bring its rows up to date.
    Opening,
    /// Bring xxplorer to the front.
    Show,
    NewWindow,
    Folder(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Separator,
    /// A heading, which can't be chosen.
    Heading(String),
    Item(String, Choice),
}

impl Row {
    fn title(&self) -> &str {
        match self {
            Row::Separator => "",
            Row::Heading(title) | Row::Item(title, _) => title,
        }
    }
}

struct Shown {
    item: Retained<NSStatusItem>,
    menu: Retained<NSMenu>,
    rows: Vec<Row>,
    title: String,
}

struct State {
    choices: async_channel::Sender<Choice>,
    /// AppKit doesn't keep a menu item's target.
    target: Retained<Target>,
    shown: Option<Shown>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

define_class!(
    // SAFETY: NSObject has no subclassing rules; the target holds no state.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "XxplorerMenuBarItemTarget"]
    struct Target;

    unsafe impl NSObjectProtocol for Target {}

    unsafe impl NSMenuDelegate for Target {
        #[unsafe(method(menuWillOpen:))]
        fn will_open(&self, _menu: &NSMenu) {
            send(Choice::Opening);
        }
    }

    impl Target {
        #[unsafe(method(chooseRow:))]
        fn choose(&self, item: &NSMenuItem) {
            let chosen = STATE.with_borrow(|state| {
                let rows = &state.as_ref()?.shown.as_ref()?.rows;
                match rows.get(usize::try_from(item.tag()).ok()?)? {
                    Row::Item(_, choice) => Some(choice.clone()),
                    _ => None,
                }
            });
            if let Some(choice) = chosen {
                send(choice);
            }
        }
    }
);

fn send(choice: Choice) {
    STATE.with_borrow(|state| {
        if let Some(state) = state {
            let _ = state.choices.try_send(choice);
        }
    });
}

/// Get ready; the result has what is chosen. Nothing shows until [`set`]. Once.
pub fn install() -> Option<async_channel::Receiver<Choice>> {
    let mtm = MainThreadMarker::new()?;
    let target: Retained<Target> = {
        let this = Target::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's init.
        unsafe { msg_send![super(this), init] }
    };
    let (choices, rx) = async_channel::unbounded();
    STATE.with_borrow_mut(|state| {
        *state = Some(State {
            choices,
            target,
            shown: None,
        });
    });
    Some(rx)
}

/// Show the item with `rows` in its menu and `title` beside its icon.
pub fn set(title: &str, rows: Vec<Row>) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    STATE.with_borrow_mut(|state| {
        let Some(state) = state else {
            return;
        };
        let target = &state.target;
        let shown = state.shown.get_or_insert_with(|| {
            let item =
                NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
            let menu = NSMenu::initWithTitle(mtm.alloc(), ns_string!("xxplorer"));
            menu.setAutoenablesItems(false);
            menu.setDelegate(Some(ProtocolObject::from_ref(&**target)));
            if let Some(button) = item.button(mtm) {
                let icon = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                    ns_string!("folder"),
                    Some(ns_string!("xxplorer")),
                );
                // Drawn in the menu bar's own colour.
                if let Some(icon) = &icon {
                    icon.setTemplate(true);
                }
                button.setImage(icon.as_deref());
                button.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageLeading);
            }
            item.setMenu(Some(&menu));
            Shown {
                item,
                menu,
                rows: Vec::new(),
                title: String::new(),
            }
        });
        if shown.title != title {
            if let Some(button) = shown.item.button(mtm) {
                button.setTitle(&NSString::from_str(title));
            }
            shown.title = title.to_owned();
        }
        if shown.rows == rows {
            return;
        }
        if same_shape(&shown.rows, &rows) {
            // In place, so an open menu keeps the row under the pointer as a job moves on.
            for (at, (old, new)) in shown.rows.iter().zip(&rows).enumerate() {
                if old.title() != new.title()
                    && let Some(item) = shown.menu.itemAtIndex(at as isize)
                {
                    item.setTitle(&NSString::from_str(new.title()));
                }
            }
        } else {
            shown.menu.removeAllItems();
            for (at, row) in rows.iter().enumerate() {
                shown.menu.addItem(&menu_item(row, at, target, mtm));
            }
        }
        shown.rows = rows;
    });
}

fn same_shape(old: &[Row], new: &[Row]) -> bool {
    let kind = std::mem::discriminant::<Row>;
    old.len() == new.len() && old.iter().zip(new).all(|(a, b)| kind(a) == kind(b))
}

fn menu_item(row: &Row, at: usize, target: &Target, mtm: MainThreadMarker) -> Retained<NSMenuItem> {
    if *row == Row::Separator {
        return NSMenuItem::separatorItem(mtm);
    }
    let chosen = matches!(row, Row::Item(..));
    // SAFETY: the target below answers `chooseRow:`, which takes the menu item.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            &NSString::from_str(row.title()),
            chosen.then_some(sel!(chooseRow:)),
            ns_string!(""),
        )
    };
    item.setTag(at as isize);
    item.setEnabled(chosen);
    if chosen {
        // SAFETY: the target outlives the menu: both are in `STATE`, which is never cleared.
        unsafe { item.setTarget(Some(target)) };
    }
    item
}

/// Take the item out of the menu bar.
pub fn hide() {
    let shown = STATE.with_borrow_mut(|state| state.as_mut()?.shown.take());
    if let Some(shown) = shown {
        NSStatusBar::systemStatusBar().removeStatusItem(&shown.item);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_is_changed_in_place_only_while_its_rows_are_of_the_same_kinds() {
        let row = |title: &str| Row::Item(title.into(), Choice::Show);
        let old = [row("Copying — 10%"), Row::Separator];
        assert!(same_shape(&old, &[row("Copying — 11%"), Row::Separator]));
        assert!(!same_shape(&old, &[Row::Separator, row("Copying — 11%")]));
        assert!(!same_shape(&old, &old[..1]));
    }
}

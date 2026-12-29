//! What a screen reader learns of a window, through UI Automation as Narrator does (WIN-X06).

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern,
    IUIAutomationSelectionItemPattern, IUIAutomationTreeWalker, UIA_InvokePatternId,
    UIA_SelectionItemIsSelectedPropertyId, UIA_SelectionItemPatternId,
    UIA_ToggleToggleStatePropertyId, UIA_ValueValuePropertyId,
};

/// One thing in the window.
#[derive(Clone, Debug)]
pub struct Node {
    pub depth: usize,
    /// As Narrator says it: "button", "list item".
    pub kind: String,
    pub name: String,
    pub help: String,
    pub value: String,
    pub focused: bool,
    pub focusable: bool,
    pub selected: bool,
    pub on: bool,
    /// Its middle, on the screen.
    pub at: (i32, i32),
}

pub struct ScreenReader {
    automation: IUIAutomation,
    walker: IUIAutomationTreeWalker,
}

impl ScreenReader {
    pub fn new() -> Self {
        // SAFETY: COM is set up on this thread first, and stays so until the test ends.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
            let automation: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).unwrap();
            let walker = automation.ControlViewWalker().unwrap();
            Self { automation, walker }
        }
    }

    /// Everything in `window`, from the top. What goes away meanwhile is left out.
    pub fn read(&self, window: *mut std::ffi::c_void) -> Vec<Node> {
        let mut nodes = Vec::new();
        // SAFETY: a window that is gone is an error.
        if let Ok(root) = unsafe { self.automation.ElementFromHandle(HWND(window)) } {
            self.add(&root, 0, &mut nodes);
        }
        nodes
    }

    /// The middle of the `kind` of thing called `name`, on the screen.
    pub fn middle(
        &self,
        window: *mut std::ffi::c_void,
        kind: &str,
        name: &str,
    ) -> Option<(i32, i32)> {
        // SAFETY: a window that is gone is an error.
        let root = unsafe { self.automation.ElementFromHandle(HWND(window)) }.ok()?;
        let element = self.find(&root, &|node| node.kind == kind && node.name == name)?;
        // SAFETY: a getter, on an element that lives through it.
        let at = unsafe { element.CurrentBoundingRectangle() }.ok()?;
        Some(((at.left + at.right) / 2, (at.top + at.bottom) / 2))
    }

    /// Use the selection pattern a screen reader would use for a native tab.
    pub fn select_tab(&self, window: *mut std::ffi::c_void, name: &str) -> Option<()> {
        // SAFETY: a window that is gone is an error.
        let root = unsafe { self.automation.ElementFromHandle(HWND(window)) }.ok()?;
        let tab = self.find(&root, &|node| node.kind == "tab item" && node.name == name)?;
        // SAFETY: the pattern is used on the element that supplied it.
        unsafe {
            let selection: IUIAutomationSelectionItemPattern =
                tab.GetCurrentPatternAs(UIA_SelectionItemPatternId).ok()?;
            selection.Select().ok()
        }
    }

    pub fn invoke(&self, window: *mut std::ffi::c_void, kind: &str, name: &str) -> Option<()> {
        // SAFETY: a window that is gone is an error. Invoke the pattern on its own element.
        unsafe {
            let root = self.automation.ElementFromHandle(HWND(window)).ok()?;
            let element = self.find(&root, &|node| node.kind == kind && node.name == name)?;
            let action: IUIAutomationInvokePattern =
                element.GetCurrentPatternAs(UIA_InvokePatternId).ok()?;
            action.Invoke().ok()
        }
    }

    fn find(
        &self,
        element: &IUIAutomationElement,
        wanted: &dyn Fn(&Node) -> bool,
    ) -> Option<IUIAutomationElement> {
        if node(element, 0).is_some_and(|node| wanted(&node)) {
            return Some(element.clone());
        }
        // SAFETY: the walker and the elements live through the calls.
        let mut next = unsafe { self.walker.GetFirstChildElement(element) };
        while let Ok(child) = next {
            if let Some(found) = self.find(&child, wanted) {
                return Some(found);
            }
            // SAFETY: as above.
            next = unsafe { self.walker.GetNextSiblingElement(&child) };
        }
        None
    }

    /// Where the keyboard is, as Windows has it.
    pub fn focused(&self) -> Option<Node> {
        // SAFETY: no arguments; nothing focused is an error.
        node(&unsafe { self.automation.GetFocusedElement() }.ok()?, 0)
    }

    fn add(&self, element: &IUIAutomationElement, depth: usize, nodes: &mut Vec<Node>) {
        nodes.extend(node(element, depth));
        // SAFETY: the walker and the elements live through the calls.
        let mut next = unsafe { self.walker.GetFirstChildElement(element) };
        while let Ok(child) = next {
            self.add(&child, depth + 1, nodes);
            // SAFETY: as above.
            next = unsafe { self.walker.GetNextSiblingElement(&child) };
        }
    }
}

fn node(element: &IUIAutomationElement, depth: usize) -> Option<Node> {
    // SAFETY: only getters, on an element that lives through them.
    unsafe {
        let place = element.CurrentBoundingRectangle().unwrap_or_default();
        let property = |id| element.GetCurrentPropertyValue(id).unwrap_or_default();
        Some(Node {
            depth,
            kind: element.CurrentLocalizedControlType().ok()?.to_string(),
            name: element.CurrentName().unwrap_or_default().to_string(),
            help: element.CurrentHelpText().unwrap_or_default().to_string(),
            value: property(UIA_ValueValuePropertyId).to_string(),
            focused: element
                .CurrentHasKeyboardFocus()
                .is_ok_and(|yes| yes.as_bool()),
            focusable: element
                .CurrentIsKeyboardFocusable()
                .is_ok_and(|yes| yes.as_bool()),
            selected: bool::try_from(&property(UIA_SelectionItemIsSelectedPropertyId))
                .unwrap_or(false),
            on: i32::try_from(&property(UIA_ToggleToggleStatePropertyId)) == Ok(1),
            at: (
                (place.left + place.right) / 2,
                (place.top + place.bottom) / 2,
            ),
        })
    }
}

/// `nodes` for people to read.
pub fn print(what: &str, nodes: &[Node]) {
    println!("--- {what}: {} things", nodes.len());
    for node in nodes {
        let marks: String = [
            (node.focused, " FOCUSED"),
            (node.focusable, " focusable"),
            (node.selected, " selected"),
            (node.on, " on"),
        ]
        .iter()
        .filter_map(|(is, mark)| is.then_some(*mark))
        .collect();
        println!(
            "{}{} {:?} value={:?} help={:?}{marks}",
            "  ".repeat(node.depth),
            node.kind,
            node.name,
            node.value,
            node.help
        );
    }
}

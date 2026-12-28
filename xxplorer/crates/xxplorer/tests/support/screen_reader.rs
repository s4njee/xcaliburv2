//! What a screen reader learns of a window, through UI Automation as Narrator does (WIN-X06).

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern,
    IUIAutomationTreeWalker, UIA_InvokePatternId, UIA_SelectionItemIsSelectedPropertyId,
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

    /// Press the `kind` of thing called `name` as a screen reader does, without the pointer or the
    /// keyboard. False: there is none, or it can't be pressed.
    pub fn press(&self, window: *mut std::ffi::c_void, kind: &str, name: &str) -> bool {
        // SAFETY: a window that is gone is an error.
        let Ok(root) = (unsafe { self.automation.ElementFromHandle(HWND(window)) }) else {
            return false;
        };
        let wanted = |node: &Node| node.kind == kind && node.name == name;
        let Some(element) = self.find(&root, &wanted) else {
            return false;
        };
        // SAFETY: a live element, whose pattern may be missing.
        unsafe {
            element
                .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                .and_then(|pattern| pattern.Invoke())
                .is_ok()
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

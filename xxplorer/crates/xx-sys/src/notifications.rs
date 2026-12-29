//! Desktop notifications (`org.freedesktop.Notifications`, polish backlog B5): job results while
//! no xxplorer window is focused, "safe to remove" after ejecting a drive, and "nas isn't
//! responding" with Disconnect and Keep trying (share backlog N9).

/// The app's desktop entry: Plasma groups notifications and shows the app icon by it.
pub const DESKTOP_ENTRY: &str = "dev.xxplorer.Xxplorer";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub summary: String,
    pub body: String,
    /// Icon theme name; the app icon when empty.
    pub icon: String,
    /// Buttons: (key, label). The selected key identifies the action.
    pub actions: Vec<(String, String)>,
}

impl Notice {
    pub fn new(summary: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            summary: summary.into(),
            body: body.into(),
            icon: String::new(),
            actions: Vec::new(),
        }
    }

    pub fn action(mut self, key: impl Into<String>, label: impl Into<String>) -> Self {
        self.actions.push((key.into(), label.into()));
        self
    }

    pub fn icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = icon.into();
        self
    }
}

#[cfg(unix)]
mod bus;
#[cfg(unix)]
pub use bus::*;

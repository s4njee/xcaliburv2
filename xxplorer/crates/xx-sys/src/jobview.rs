//! Plasma's job tracker (`org.kde.JobViewServerV2`, polish backlog B5): file operations that run
//! longer than `DELAY` appear in the system tray's progress list, as KIO jobs do in Dolphin,
//! and the tray's pause, resume and cancel buttons reach the job.
//!
//! Each job gets a `Tracker` that takes the UI's progress reports on a thread, opens a view
//! once the delay has passed (only when a job view server is already running, never by
//! activation), forwards updates at most every `INTERVAL`, and finishes the view. A job that
//! Plasma didn't show (too short, no server, or plasmashell restarted under it) can instead end
//! in a desktop notification, which the UI asks for when no xxplorer window is focused.
//!
//! The view sends requests on the channel passed to `Tracker::spawn`.

use std::path::PathBuf;

/// What the tray shows for a running job. Every field is sent with each update.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct JobState {
    /// "Copying", "Moving", "Creating archive", …
    pub title: String,
    /// The panel's status line.
    pub info: String,
    pub destination: Option<PathBuf>,
    pub percent: Option<u32>,
    /// (processed, total) bytes.
    pub bytes: Option<(u64, u64)>,
    /// (processed, total) top-level items.
    pub items: Option<(u64, u64)>,
    /// Bytes per second.
    pub speed: Option<u64>,
    pub suspended: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Cancelled,
    /// Errors to look at in the operations panel.
    Failed(String),
}

#[cfg(unix)]
mod bus;
#[cfg(unix)]
pub use bus::*;

//! Paste from another computer needs that computer mounted over SFTP, which Windows can't do
//! yet, so its menu doesn't have it.

use std::path::PathBuf;

use gpui::{App, Context, Window};

use super::Shell;

pub(super) struct PendingPaste;

pub(super) fn suggestion(_: &App) -> (String, Vec<String>) {
    (String::new(), Vec::new())
}

impl Shell {
    pub(super) fn paste_from(
        &mut self,
        _: String,
        _: PathBuf,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.status_notice(
            "Pasting from another computer isn't on Windows yet".into(),
            cx,
        );
    }

    pub(super) fn finish_paste_from(&mut self, _: PathBuf, _: &mut Context<Self>) {
        self.pending_paste = None;
    }
}

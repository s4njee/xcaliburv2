//! Another app's progress on items in the folder (MAC-H3): a download in Safari, a copy in
//! Finder. A thin bar under the name, as Finder draws it, while the app reports progress.

use std::collections::HashMap;
use std::ffi::OsString;
use std::time::Duration;

use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, Task, div};
use xx_core::Entry;
use xx_sys::activity::Watch;

use super::Shell;
use crate::scale::px;
use crate::theme::Palette;

const TICK: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) struct FileProgress {
    task: Option<Task<()>>,
    /// By file name, as the reporting app may name the folder through a link (/var, /tmp).
    now: HashMap<OsString, f64>,
}

impl Shell {
    /// Watch the folder shown, for as long as it is shown.
    pub(super) fn follow_file_progress(&mut self, cx: &mut Context<Self>) {
        self.file_progress = FileProgress::default();
        if !cfg!(target_os = "macos") || !self.visible || self.is_searching() {
            return;
        }
        let watch = Watch::folder(&self.location);
        self.file_progress.task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let now: HashMap<_, _> = (watch.now().into_iter())
                    .filter_map(|seen| Some((seen.path.file_name()?.to_owned(), seen.fraction)))
                    .collect();
                let still = this.update(cx, |this, cx| {
                    if this.file_progress.now != now {
                        this.file_progress.now = now;
                        cx.notify();
                    }
                });
                if still.is_err() {
                    return;
                }
            }
        }));
    }

    /// The bar for `e`, while an app reports progress on it.
    pub(super) fn progress_bar(&self, e: &Entry, width: f32, p: Palette) -> Option<AnyElement> {
        if e.path.parent() != Some(self.location.as_path()) {
            return None;
        }
        let fraction = *self.file_progress.now.get(e.path.file_name()?)?;
        Some(
            div()
                .flex_none()
                .w(px(width))
                .h(px(4.))
                .rounded(px(2.))
                .bg(p.muted)
                .child(
                    div()
                        .h_full()
                        .rounded(px(2.))
                        .w(px((width * fraction as f32).max(2.)))
                        .bg(p.accent),
                )
                .into_any_element(),
        )
    }
}

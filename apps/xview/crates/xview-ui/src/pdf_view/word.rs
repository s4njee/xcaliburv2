use std::time::Duration;

use super::*;
use crate::desktop::{self, source_revision};

gpui::actions!(xview_word, [OpenInEditor]);

impl PdfReader {
    pub(super) fn is_word(&self) -> bool {
        self.kind.word_suffix().is_some()
    }

    pub(super) fn watch_source(&self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.source.clone();
        cx.spawn_in(window, async move |this, cx| {
            let mut before = source_revision(path.clone(), cx).await;
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let now = source_revision(path.clone(), cx).await;
                let Ok(()) = this.update_in(cx, |reader, window, cx| {
                    if before != now
                        && !reader.loading
                        && (!reader.pages.is_empty() || now.is_some())
                    {
                        reader.release(window);
                        reader.pages.clear();
                        reader.pending = None;
                        reader.wanted.clear();
                        reader.failed.clear();
                        reader.text = text::TextState::new(cx);
                        reader.resize(reader.outer_area);
                        reader.open(cx);
                        cx.notify();
                    }
                }) else {
                    return;
                };
                before = now;
            }
        })
        .detach();
    }

    pub(super) fn open_editor(&self, window: &mut Window, cx: &mut Context<Self>) {
        desktop::open_with(self.source.clone(), window, cx);
    }
}

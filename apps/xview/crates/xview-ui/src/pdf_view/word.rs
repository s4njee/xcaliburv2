use std::{fs::Metadata, os::unix::fs::MetadataExt, path::PathBuf, time::Duration};

use super::*;

gpui::actions!(xview_word, [OpenInEditor]);

type Revision = (u64, u64, u64, i64, i64, i64, i64);

fn revision(meta: Metadata) -> Revision {
    (
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime(),
        meta.mtime_nsec(),
        meta.ctime(),
        meta.ctime_nsec(),
    )
}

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
        let path = self.source.clone();
        let open = cx.background_spawn(async move { std::fs::File::open(path) });
        cx.spawn_in(window, async move |this, cx| {
            let result = async {
                let file = open.await.map_err(|error| error.to_string())?;
                let request = ashpd::desktop::open_uri::OpenFileRequest::default()
                    .ask(true)
                    .send_file(&file)
                    .await
                    .map_err(|error| error.to_string())?;
                match request.response() {
                    Ok(()) | Err(ashpd::Error::Response(_)) => Ok(()),
                    Err(error) => Err(error.to_string()),
                }
            }
            .await;
            if let Err(error) = result {
                let _ = this.update_in(cx, |_, window, cx| {
                    drop(window.prompt(
                        gpui::PromptLevel::Warning,
                        "Could not open the editor chooser",
                        Some(&error),
                        &["OK"],
                        cx,
                    ));
                });
            }
        })
        .detach();
    }
}

async fn source_revision(path: PathBuf, cx: &gpui::AsyncWindowContext) -> Option<Revision> {
    cx.background_executor()
        .spawn(async move { std::fs::metadata(path).ok().map(revision) })
        .await
}

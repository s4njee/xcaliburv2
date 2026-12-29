//! "Folders from other apps" in Settings ▸ Advanced on Windows (WIN-S09): which program opens a
//! folder for other apps, and a button that makes it xxplorer or gives it back. It asks first,
//! because it changes what other apps do.

use gpui::{Context, IntoElement, Render, Window, div, prelude::*};
use mkit::button::{Button, Size as ButtonSize, Variant};
use xx_sys::folder_opener::{Folders, Opener};

use crate::scale::px;
use crate::theme::palette;

const DETAIL: &str = "Folders and drives that other apps and the desktop open, and smb:, nfs: and sftp: \
     links, will open in xxplorer. Win+E and “Show in folder” stay with Explorer. You can change it back here, and \
     removing xxplorer does too.";

pub(crate) struct FolderOpener {
    folders: Option<Folders>,
    opener: Opener,
    note: Option<String>,
}

impl FolderOpener {
    pub(crate) fn new(_: &mut Context<Self>) -> Self {
        let folders = std::env::current_exe().ok().map(|at| Folders::new(&at));
        Self {
            opener: (folders.as_ref()).map_or(Opener::Explorer, Folders::opener),
            folders,
            note: None,
        }
    }

    fn ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.opener == Opener::Us {
            return self.change(false, cx);
        }
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            "Open folders from other apps in xxplorer?",
            Some(DETAIL),
            &["Open in xxplorer", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| this.change(true, cx));
            }
        })
        .detach();
    }

    fn change(&mut self, claim: bool, cx: &mut Context<Self>) {
        // Tests never change the owner's own settings.
        if cfg!(test) {
            return;
        }
        let Some(folders) = &self.folders else {
            return;
        };
        let result = if claim {
            folders.claim()
        } else {
            folders.release()
        };
        self.note = (result.err()).map(|e| format!("Couldn\u{2019}t change it: {e}"));
        self.opener = folders.opener();
        cx.notify();
    }
}

impl Render for FolderOpener {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let this = cx.entity().downgrade();
        let now = match &self.opener {
            Opener::Explorer => "Explorer opens them.".to_owned(),
            Opener::Us => "xxplorer opens them.".to_owned(),
            Opener::Other(name) => format!("Another program opens them: {name}."),
        };
        let label = if self.opener == Opener::Us {
            "Change It Back"
        } else {
            "Open Them in xxplorer\u{2026}"
        };
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(8.))
            .children(std::iter::once(now).chain(self.note.clone()).map(|line| {
                div()
                    .whitespace_normal()
                    .text_size(px(12.))
                    .text_color(p.text_muted)
                    .child(line)
            }))
            .child(
                div()
                    .debug_selector(|| "settings-folder-opener".into())
                    .child(
                        Button::new(label)
                            .id(87)
                            .size(ButtonSize::Small)
                            .variant(Variant::Outline)
                            .disabled(self.folders.is_none())
                            .on_activate(move |window, cx| {
                                let _ = this.update(cx, |this, cx| this.ask(window, cx));
                            }),
                    ),
            )
    }
}

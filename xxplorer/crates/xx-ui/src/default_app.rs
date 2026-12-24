//! "Default file manager" in Settings ▸ Advanced on Linux (S38): which app opens folders, which
//! answers other apps' "Show in folder", and a button that makes it xxplorer. It asks first,
//! because it changes what other apps do, and it changes nothing until then.

use std::sync::Arc;

use gpui::{App, AppContext, Context, IntoElement, Render, Window, div, prelude::*};
use mkit::button::{Button, Size as ButtonSize, Variant};
use xx_desktop::apps::{AppIndex, XXPLORER_DESKTOP_ID};

use crate::scale::px;
use crate::theme::palette;

const QUESTION: &str = "Make xxplorer the default file manager?";
const DETAIL: &str = "Other apps will open folders, and smb: and nfs: links, in xxplorer instead \
     of the file manager you use now. To change it back, use your desktop\u{2019}s settings for \
     default applications.";

#[derive(Clone, Debug, Default, PartialEq)]
struct Now {
    /// The id and name of what opens folders.
    app: Option<(String, String)>,
    /// xxplorer's desktop entry is installed, so it can be made the default.
    installed: bool,
}

impl Now {
    fn read(cx: &App) -> Self {
        let Some(desktop) = cx.try_global::<crate::Desktop>() else {
            return Self::default();
        };
        let app = (desktop.apps).default_for(&desktop.mime, xx_desktop::mime::DIRECTORY);
        Self {
            app: app.map(|app| (app.id.clone(), app.name.clone())),
            installed: desktop.apps.usable(XXPLORER_DESKTOP_ID).is_some(),
        }
    }

    fn ours(&self) -> bool {
        matches!(&self.app, Some((id, _)) if id == XXPLORER_DESKTOP_ID)
    }
}

pub(crate) struct DefaultApp {
    now: Now,
    /// The program that answers `org.freedesktop.FileManager1`.
    shows_files: Option<String>,
    saving: bool,
    note: Option<String>,
}

impl DefaultApp {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        cx.observe_global::<crate::Desktop>(|this, cx| {
            this.now = Now::read(cx);
            cx.notify();
        })
        .detach();
        #[cfg(all(target_os = "linux", not(test)))]
        {
            let owner = cx.background_spawn(async { xx_sys::dbus::file_manager_owner() });
            cx.spawn(async move |this, cx| {
                let owner = owner.await;
                this.update(cx, |this, cx| {
                    this.shows_files = owner;
                    cx.notify();
                })
            })
            .detach();
        }
        Self {
            now: Now::read(cx),
            shows_files: None,
            saving: false,
            note: None,
        }
    }

    fn ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            QUESTION,
            Some(DETAIL),
            &["Make Default", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| this.make_default(cx));
            }
        })
        .detach();
    }

    fn make_default(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.saving, true) {
            return;
        }
        self.note = None;
        cx.notify();
        let task = cx.background_spawn(async {
            // Tests never change the owner's own defaults.
            if !cfg!(test) {
                xx_desktop::apps::make_default_file_manager()?;
            }
            Ok::<_, std::io::Error>(Arc::new(AppIndex::load()))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(apps) => {
                        if let Some(desktop) = cx.try_global::<crate::Desktop>() {
                            let mime = desktop.mime.clone();
                            cx.set_global(crate::Desktop { mime, apps });
                        }
                        this.now = Now::read(cx);
                        if !this.now.ours() {
                            this.note = Some(
                                "A higher-priority desktop preference still sets the default."
                                    .into(),
                            );
                        }
                    }
                    Err(e) => this.note = Some(format!("Couldn\u{2019}t change the default: {e}")),
                }
                cx.notify();
            })
        })
        .detach();
    }

    fn lines(&self) -> Vec<String> {
        let mut lines = vec![match &self.now.app {
            Some((_, name)) => format!("{name} opens folders."),
            None => "No app is set to open folders.".into(),
        }];
        if let Some(program) = &self.shows_files {
            lines.push(format!(
                "Other apps\u{2019} \u{201c}Show in folder\u{201d} goes to {program}."
            ));
        }
        if !self.now.installed && !self.now.ours() {
            lines.push("Install xxplorer first: its desktop entry isn\u{2019}t there.".into());
        }
        lines.extend(self.note.clone());
        lines
    }
}

impl Render for DefaultApp {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let this = cx.entity().downgrade();
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(8.))
            .children(self.lines().into_iter().map(|line| {
                div()
                    .whitespace_normal()
                    .text_size(px(12.))
                    .text_color(p.text_muted)
                    .child(line)
            }))
            .when(!self.now.ours(), |d| {
                d.child(
                    div()
                        .debug_selector(|| "settings-make-default".into())
                        .child(
                            Button::new("Make xxplorer the Default\u{2026}")
                                .id(87)
                                .size(ButtonSize::Small)
                                .variant(Variant::Outline)
                                .disabled(!self.now.installed || self.saving)
                                .on_activate(move |window, cx| {
                                    let _ = this.update(cx, |this, cx| this.ask(window, cx));
                                }),
                        ),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn it_says_who_opens_folders_and_whether_xxplorer_can(cx: &mut gpui::TestAppContext) {
        let now = |id: &str, name: &str, installed| Now {
            app: Some((id.into(), name.into())),
            installed,
        };
        let row = cx.new(DefaultApp::new);
        row.update(cx, |row, _| {
            assert_eq!(row.lines()[0], "No app is set to open folders.");
            row.now = now("org.gnome.Files.desktop", "Files", true);
            row.shows_files = Some("files".into());
            assert!(!row.now.ours());
            assert_eq!(
                row.lines(),
                [
                    "Files opens folders.",
                    "Other apps\u{2019} \u{201c}Show in folder\u{201d} goes to files."
                ]
            );
            row.now.installed = false;
            assert_eq!(row.lines().len(), 3);
            row.now = now(XXPLORER_DESKTOP_ID, "xxplorer", false);
            assert!(row.now.ours());
            assert_eq!(row.lines().len(), 2);
        });
    }
}

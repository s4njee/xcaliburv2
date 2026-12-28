//! Extract To… (plan-extract §5.4): where to extract, under what name, with which password and
//! zip filename encoding, and what to do afterwards. The last-used choices are remembered for
//! the session (§9 makes them settings).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::scale::px;
use gpui::{
    AppContext, Context, Entity, EventEmitter, IntoElement, ParentElement, PathPromptOptions,
    Render, Styled, Subscription, Task, Window, div, prelude::*,
};
use mkit::button::{Button, Variant};
use mkit::checkbox::Checkbox;
use mkit::select::{OptionItem, Select};
use mkit::text_field::TextField;
use xx_ops::archive::{self, Probe};

use crate::operations::Existing;
use crate::theme::palette;

/// What the user chose.
#[derive(Clone, Debug)]
pub struct Choice {
    pub destination: PathBuf,
    /// A new folder of this name (never an existing one: a taken name gets "(2)"), or `None`
    /// to put the contents straight into the destination, with the files there.
    pub subfolder: Option<OsString>,
    /// Without a folder of their own: what to do about files that are already there.
    pub(crate) existing: Existing,
    pub password: Option<Vec<u8>>,
    pub zip_charset: Option<String>,
    pub open_after: bool,
    pub trash_after: bool,
    pub close_when_done: bool,
    /// Extract Selected's members (empty for all).
    pub only: Vec<PathBuf>,
}

#[derive(Clone, Debug)]
pub enum OptionsEvent {
    Cancel,
    Extract(Choice),
}

/// The session's last choices.
#[derive(Clone)]
struct Remembered {
    recent: Vec<PathBuf>,
    subfolder: bool,
    existing: Existing,
    open_after: bool,
    trash_after: bool,
}

impl Default for Remembered {
    fn default() -> Self {
        Self {
            recent: Vec::new(),
            subfolder: true,
            existing: Existing::Ask,
            open_after: false,
            trash_after: false,
        }
    }
}

impl gpui::Global for Remembered {}

const RECENT: usize = 4;

/// Encodings offered for zip names stored without the UTF-8 flag (iconv names).
pub const ENCODINGS: &[(&str, &str)] = &[
    ("", "Automatic"),
    ("CP437", "DOS (CP437)"),
    ("CP850", "DOS Western (CP850)"),
    ("CP866", "DOS Cyrillic (CP866)"),
    ("CP1250", "Windows Central European (CP1250)"),
    ("CP1251", "Windows Cyrillic (CP1251)"),
    ("CP1252", "Windows Western (CP1252)"),
    ("SHIFT_JIS", "Japanese (Shift_JIS)"),
    ("GBK", "Chinese Simplified (GBK)"),
    ("BIG5", "Chinese Traditional (Big5)"),
    ("EUC-KR", "Korean (EUC-KR)"),
    ("UTF-8", "UTF-8"),
];

/// The field for the encoding of zip names, showing `chosen` (empty: automatic). One that isn't
/// in the list, from the settings file, is offered too.
pub(crate) fn encoding_select(chosen: &str, cx: &mut gpui::App) -> Entity<Select> {
    let mut encodings: Vec<OptionItem> = ENCODINGS
        .iter()
        .map(|(id, label)| OptionItem::new(*id, *label))
        .collect();
    if !ENCODINGS.iter().any(|(id, _)| *id == chosen) {
        encodings.push(OptionItem::new(chosen.to_owned(), chosen.to_owned()));
    }
    let chosen = chosen.to_owned();
    cx.new(|_| Select::new("Filename encoding", encodings, Some(chosen)))
}

pub struct ExtractOptions {
    destination: Entity<TextField>,
    /// The starting destination, kept as bytes: used if the field still shows it.
    initial_destination: PathBuf,
    subfolder: Entity<Checkbox>,
    name: Entity<TextField>,
    initial_name: OsString,
    existing: Entity<Select>,
    password: Entity<TextField>,
    encoding: Entity<Select>,
    open_after: Entity<Checkbox>,
    trash_after: Entity<Checkbox>,
    close_when_done: Entity<Checkbox>,
    probe: Option<Result<Probe, String>>,
    only: Vec<PathBuf>,
    recent: Vec<PathBuf>,
    error: Option<String>,
    focus_first: bool,
    _probe: Task<()>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<OptionsEvent> for ExtractOptions {}

impl ExtractOptions {
    /// `charset`: the encoding of zip names to start with.
    pub fn new(
        archive: &Path,
        only: Vec<PathBuf>,
        charset: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = crate::settings::archives(cx);
        let remembered = cx
            .try_global::<Remembered>()
            .cloned()
            .unwrap_or(Remembered {
                trash_after: settings.trash_archive_after,
                ..Remembered::default()
            });
        let initial_destination = archive.parent().map(Path::to_path_buf).unwrap_or_default();
        let initial_name = archive::folder_name(archive);
        let field = |label: &'static str, value: String, secure: bool, cx: &mut Context<Self>| {
            let f = cx.new(|cx| TextField::new(cx).with_label(label).secure(secure));
            f.update(cx, |f, cx| f.set_value(value, cx));
            f
        };
        let destination = field(
            "Destination",
            initial_destination.to_string_lossy().into_owned(),
            false,
            cx,
        );
        let name = field(
            "Folder name",
            initial_name.to_string_lossy().into_owned(),
            false,
            cx,
        );
        let password = cx.new(|cx| {
            TextField::new(cx)
                .with_label("Password")
                .with_placeholder("Password")
                .secure(true)
        });
        let encoding = encoding_select(&charset.unwrap_or_default(), cx);
        let close_remembered = settings.close_when_done;
        let subfolder =
            cx.new(|_| Checkbox::new("Create a folder for the contents", remembered.subfolder));
        let existing = cx.new(|_| {
            let choices = Existing::ALL.map(|(_, token, label)| OptionItem::new(token, label));
            let chosen = Some(remembered.existing.token().into());
            Select::new("Existing files", choices.to_vec(), chosen)
        });
        let open_after =
            cx.new(|_| Checkbox::new("Open the destination when done", remembered.open_after));
        let trash_after = cx.new(|_| {
            Checkbox::new(
                crate::words::bin("Move the archive to the Trash"),
                remembered.trash_after,
            )
        });
        let close_when_done =
            cx.new(|_| Checkbox::new("Close the progress window when done", close_remembered));
        let subs = vec![cx.observe(&subfolder, |_, _, cx| cx.notify())];
        let path = archive.to_path_buf();
        let probe = cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(
                    async move { archive::probe(&path).map_err(|e| format!("{e:#}")) },
                )
                .await;
            let _ = this.update(cx, |o, cx| {
                o.probe = Some(result);
                cx.notify();
            });
        });
        Self {
            destination,
            initial_destination,
            subfolder,
            name,
            initial_name,
            existing,
            password,
            encoding,
            open_after,
            trash_after,
            close_when_done,
            probe: None,
            only,
            recent: remembered.recent,
            error: None,
            focus_first: true,
            _probe: probe,
            _subs: subs,
        }
    }

    fn encrypted(&self) -> bool {
        matches!(&self.probe, Some(Ok(p)) if p.encrypted)
    }

    fn is_zip(&self) -> bool {
        matches!(&self.probe, Some(Ok(p)) if p.family == archive::Family::Zip)
    }

    /// The choice, or what's wrong with it.
    fn choice(&self, cx: &Context<Self>) -> Result<Choice, String> {
        let text = self.destination.read(cx).text().trim().to_owned();
        let destination = if text == self.initial_destination.to_string_lossy() {
            self.initial_destination.clone()
        } else {
            crate::shell::expand_user_path(&text, &self.initial_destination)
        };
        if !destination.is_absolute() || !destination.is_dir() {
            return Err(format!("“{text}” is not a folder"));
        }
        let subfolder = if self.subfolder.read(cx).is_checked() {
            let text = self.name.read(cx).text().trim().to_owned();
            if text.is_empty() {
                return Err("Enter a folder name".into());
            }
            if let Some(problem) = xx_core::rename::problem(&text) {
                return Err(problem.into());
            }
            Some(if text == self.initial_name.to_string_lossy() {
                self.initial_name.clone()
            } else {
                OsString::from(text)
            })
        } else {
            None
        };
        let existing = self.existing.read(cx).value();
        let existing = existing.and_then(Existing::from_token).unwrap_or_default();
        let password = self.password.read(cx).text();
        let charset = self.encoding.read(cx).value().unwrap_or_default();
        Ok(Choice {
            destination,
            subfolder,
            existing,
            password: (self.encrypted() && !password.is_empty())
                .then(|| password.as_bytes().to_vec()),
            zip_charset: (self.is_zip() && !charset.is_empty()).then(|| charset.to_owned()),
            open_after: self.open_after.read(cx).is_checked(),
            trash_after: self.trash_after.read(cx).is_checked(),
            close_when_done: self.close_when_done.read(cx).is_checked(),
            only: self.only.clone(),
        })
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        match self.choice(cx) {
            Ok(choice) => {
                let mut recent = self.recent.clone();
                recent.retain(|p| p != &choice.destination);
                recent.insert(0, choice.destination.clone());
                recent.truncate(RECENT);
                cx.set_global(Remembered {
                    recent,
                    subfolder: choice.subfolder.is_some(),
                    existing: choice.existing,
                    open_after: choice.open_after,
                    trash_after: choice.trash_after,
                });
                super::set_close_when_done(choice.close_when_done, cx);
                cx.emit(OptionsEvent::Extract(choice));
            }
            Err(e) => {
                self.error = Some(e);
                cx.notify();
            }
        }
    }

    fn browse(&mut self, cx: &mut Context<Self>) {
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Extract here".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = pick.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |o, cx| o.set_destination(&path, cx));
            }
        })
        .detach();
    }

    fn set_destination(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.initial_destination = path.to_path_buf();
        self.destination.update(cx, |f, cx| {
            f.set_value(path.to_string_lossy().into_owned(), cx)
        });
        self.error = None;
        cx.notify();
    }
}

impl Render for ExtractOptions {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        if self.focus_first {
            self.focus_first = false;
            let handle = gpui::Focusable::focus_handle(self.destination.read(cx), cx);
            window.focus(&handle, cx);
        }
        let this = cx.weak_entity();
        let caption = |text: &'static str| {
            div()
                .text_size(px(12.))
                .text_color(p.text_muted)
                .child(text)
        };
        let act = |label: &'static str,
                   id: usize,
                   variant: Variant,
                   f: fn(&mut ExtractOptions, &mut Context<ExtractOptions>)| {
            let this = this.clone();
            Button::new(label)
                .id(id)
                .variant(variant)
                .on_activate(move |_, cx| {
                    let _ = this.update(cx, f);
                })
        };
        let recent = self
            .recent
            .iter()
            .filter(|r| r.is_dir())
            .enumerate()
            .map(|(i, r)| {
                let this = this.clone();
                let path = r.clone();
                Button::new(
                    r.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "/".into()),
                )
                .id(40 + i)
                .variant(Variant::Ghost)
                .on_activate(move |_, cx| {
                    let _ = this.update(cx, |o, cx| o.set_destination(&path, cx));
                })
            })
            .collect::<Vec<_>>();
        let subfolder = self.subfolder.read(cx).is_checked();
        let submit = this.clone();
        div()
            .id("extract-options")
            .key_context(crate::shell::FORM_CONTEXT)
            .on_action(move |_: &crate::shell::AcceptFileOperation, _, cx| {
                let _ = submit.update(cx, |o, cx| o.submit(cx));
            })
            .w(px(560.))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(10.))
            .text_size(px(14.))
            .text_color(p.text)
            .child(caption("Destination"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(self.destination.clone()))
                    .child(act("Browse…", 30, Variant::Outline, Self::browse)),
            )
            .when(!recent.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(4.))
                        .child(caption("Recent:"))
                        .children(recent),
                )
            })
            .when(!self.only.is_empty(), |d| {
                let n = self.only.len();
                d.child(caption(if n == 1 {
                    "Only the selected item, with its folders"
                } else {
                    "Only the selected items, with their folders"
                }))
            })
            .child(self.subfolder.clone())
            .when(subfolder, |d| d.child(self.name.clone()))
            .when(!subfolder, |d| {
                d.child(caption("Files with the same name in the destination"))
                    .child(self.existing.clone())
            })
            .when(self.encrypted(), |d| {
                d.child(caption("This archive is encrypted. Password:"))
                    .child(self.password.clone())
            })
            .when(self.is_zip(), |d| {
                d.child(caption("Filename encoding (for names not stored as UTF-8)"))
                    .child(self.encoding.clone())
            })
            .child(caption("Afterwards"))
            .child(self.open_after.clone())
            .child(self.trash_after.clone())
            .child(self.close_when_done.clone())
            .when_some(self.error.clone(), |d, e| {
                d.child(div().text_color(p.danger).child(e))
            })
            .when_some(
                self.probe.as_ref().and_then(|r| r.as_ref().err()).cloned(),
                |d, e| {
                    d.child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.text_muted)
                            .child(format!("Couldn’t read the archive: {e}")),
                    )
                },
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(act("Cancel", 31, Variant::Outline, |_, cx| {
                        cx.emit(OptionsEvent::Cancel)
                    }))
                    .child(act("Extract", 32, Variant::Default, Self::submit)),
            )
    }
}

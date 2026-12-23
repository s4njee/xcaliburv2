//! Import Photos… (MAC-E4): a camera card's pictures and videos into dated folders, only the
//! new ones, through [`xx_ops::import`]. Offered in the menu of a drive with a `DCIM` folder.
//!
//! The dialog counts what is new in the background, then asks where to (Pictures unless
//! chosen), how to sort (by month, by day or one folder), and whether to delete from the card
//! and eject it afterwards. The import runs off the UI thread with its progress in the dialog,
//! which can be closed (it goes on, and says when it's done) or cancelled.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{
    AppContext, Context, Entity, IntoElement, ParentElement, PathPromptOptions, Render, Role,
    Styled, Subscription, WeakEntity, Window, div, prelude::*,
};
use mkit::button::{Button, Variant};
use mkit::checkbox::{ChangeRequested, Checkbox};
use mkit::dialog::{Dialog, OpenChanged};
use mkit::select::{OptionItem, Select, ValueChanged};
use xx_core::format_size;
use xx_ops::import::{self, ImportOptions, ImportProgress, ImportReport, Layout, Ledger};
use xx_sys::mounts::{Volume, VolumeKind};

use super::Shell;
use crate::scale::px;
use crate::theme::palette;

/// Whether `v` is a card a camera wrote: mounted here, with a `DCIM` folder.
pub(crate) fn has_photos(v: &Volume) -> bool {
    v.kind == VolumeKind::Local
        && v.mount_point
            .as_ref()
            .is_some_and(|m| m.join("DCIM").is_dir() || m.join("dcim").is_dir())
}

/// The card `folder` is, or holds: itself if it has a `DCIM` folder, its parent if it is one.
pub(super) fn card_of(folder: &Path) -> Option<PathBuf> {
    let dcim = |name: &std::ffi::OsStr| name.eq_ignore_ascii_case("DCIM");
    if folder.file_name().is_some_and(dcim) {
        return folder.parent().map(Path::to_owned);
    }
    ["DCIM", "dcim"]
        .iter()
        .any(|name| folder.join(name).is_dir())
        .then(|| folder.to_owned())
}

/// A folder imported from as if it were a card: it can't be ejected.
pub(super) fn folder_volume(card: PathBuf) -> Volume {
    Volume {
        id: card.to_string_lossy().into_owned(),
        label: card.file_name().map_or_else(
            || card.to_string_lossy().into_owned(),
            |name| name.to_string_lossy().into_owned(),
        ),
        kind: VolumeKind::Local,
        mount_point: Some(card),
        fs_type: String::new(),
        source: String::new(),
        usage: None,
        block: None,
        removable: false,
        can_unmount: false,
        can_eject: false,
        locked: false,
        drive: None,
        image: false,
        media: xx_sys::mounts::Media::Disk,
        read_only: false,
        uuid: None,
        pool: None,
    }
}

/// Where the ledger of imported photos is kept, for every card.
fn ledger_path() -> PathBuf {
    xx_desktop::xdg::state_home().join("xxplorer/imported-photos.jsonl")
}

/// The user's Pictures folder.
fn pictures() -> PathBuf {
    let home = xx_desktop::xdg::home();
    let dirs = std::fs::read_to_string(xx_desktop::xdg::config_home().join("user-dirs.dirs")).ok();
    xx_desktop::kind_icons::special_folders(&home, dirs.as_deref())
        .into_iter()
        .find(|(_, icon)| *icon == "folder-pictures")
        .map_or_else(|| home.join("Pictures"), |(path, _)| path)
}

/// When a photo or video was taken, as its own metadata says.
fn taken(path: &Path) -> Option<jiff::civil::Date> {
    let video = path.extension().is_some_and(|e| {
        let e = e.to_string_lossy().to_ascii_lowercase();
        ["mov", "mp4", "m4v", "avi", "mts", "m2ts", "mpg", "3gp"].contains(&e.as_str())
    });
    let format = if video {
        xx_meta::Format::Video
    } else {
        xx_meta::Format::Image
    };
    let seconds = xx_meta::read(path, format).taken?;
    let stamp = jiff::Timestamp::from_second(seconds).ok()?;
    Some(stamp.to_zoned(jiff::tz::TimeZone::system()).date())
}

/// "3 photos and videos", "1 photo or video".
fn items(n: usize) -> String {
    if n == 1 {
        "1 photo or video".into()
    } else {
        format!("{n} photos and videos")
    }
}

/// What counting the card found.
struct Counted {
    new: usize,
    bytes: u64,
    before: usize,
}

enum State {
    Counting,
    Nothing(String),
    Ready(Counted),
    Running {
        done: usize,
        of: usize,
        bytes: u64,
        total: u64,
    },
}

pub(crate) struct ImportView {
    shell: WeakEntity<Shell>,
    volume: Volume,
    state: State,
    destination: PathBuf,
    layout: Entity<Select>,
    delete: Entity<Checkbox>,
    eject: Entity<Checkbox>,
    cancel: Arc<AtomicBool>,
    _subs: Vec<Subscription>,
}

impl ImportView {
    fn new(shell: WeakEntity<Shell>, volume: Volume, cx: &mut Context<Self>) -> Self {
        let card = volume.mount_point.clone().unwrap_or_default();
        let device = volume.label.clone();
        cx.spawn(async move |this, cx| {
            let counted = cx
                .background_spawn(async move {
                    let groups = import::find(&card).map_err(|e| e.to_string())?;
                    let ledger = Ledger::open(&ledger_path()).map_err(|e| e.to_string())?;
                    let (mut new, mut bytes, mut before) = (0, 0, 0);
                    for group in &groups {
                        if ledger.has(&device, &card, group) {
                            before += 1;
                        } else {
                            new += 1;
                            bytes += (group.files.iter())
                                .filter_map(|f| std::fs::metadata(f).ok())
                                .map(|m| m.len())
                                .sum::<u64>();
                        }
                    }
                    Ok::<_, String>(Counted { new, bytes, before })
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.state = match counted {
                    Ok(c) if c.new + c.before == 0 => {
                        State::Nothing("There are no photos or videos on this card.".into())
                    }
                    Ok(c) => State::Ready(c),
                    Err(e) => State::Nothing(format!("Couldn't read the card: {e}")),
                };
                cx.notify();
            });
        })
        .detach();
        let layout = cx.new(|_| {
            Select::new(
                "Sort into",
                vec![
                    OptionItem::new("month", "A folder for each month (2026/12)"),
                    OptionItem::new("day", "A folder for each day (2026-12-15)"),
                    OptionItem::new("flat", "One folder"),
                ],
                Some("month".into()),
            )
        });
        let delete = cx.new(|_| Checkbox::new("Delete them from the card once copied", false));
        let eject = cx.new(|_| Checkbox::new("Eject the card when done", false));
        let notify = |cx: &mut Context<Self>| cx.notify();
        let subs = vec![
            cx.subscribe(&layout, move |_, _, _: &ValueChanged, cx| notify(cx)),
            cx.subscribe(&delete, move |_, _, _: &ChangeRequested, cx| notify(cx)),
            cx.subscribe(&eject, move |_, _, _: &ChangeRequested, cx| notify(cx)),
        ];
        Self {
            shell,
            volume,
            state: State::Counting,
            destination: pictures(),
            layout,
            delete,
            eject,
            cancel: Arc::new(AtomicBool::new(false)),
            _subs: subs,
        }
    }

    fn choose(&mut self, cx: &mut Context<Self>) {
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Import here".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = pick.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| {
                    this.destination = path;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let State::Ready(counted) = &self.state else {
            return;
        };
        let layout = match self.layout.read(cx).value() {
            Some("day") => Layout::Day,
            Some("flat") => Layout::Flat,
            _ => Layout::YearMonth,
        };
        let options = ImportOptions {
            card: self.volume.mount_point.clone().unwrap_or_default(),
            device: self.volume.label.clone(),
            destination: self.destination.clone(),
            layout,
            delete_after: self.delete.read(cx).is_checked(),
        };
        let eject = self.volume.can_eject && self.eject.read(cx).is_checked();
        self.state = State::Running {
            done: 0,
            of: counted.new,
            bytes: 0,
            total: counted.bytes,
        };
        cx.notify();
        let cancel = self.cancel.clone();
        let (tx, rx) = async_channel::unbounded::<ImportProgress>();
        let work = cx.background_spawn(async move {
            let mut ledger = Ledger::open(&ledger_path())?;
            let groups = import::find(&options.card)?;
            let plan = import::plan(groups, &ledger, &options, taken);
            Ok::<_, std::io::Error>(import::import(plan, &mut ledger, &options, &cancel, |p| {
                let _ = tx.try_send(p);
            }))
        });
        cx.spawn(async move |this, cx| {
            while let Ok(first) = rx.recv().await {
                let mut latest = vec![first];
                while let Ok(more) = rx.try_recv() {
                    latest.push(more);
                }
                let alive = this.update(cx, |this, cx| {
                    if let State::Running { done, bytes, .. } = &mut this.state {
                        for p in latest {
                            match p {
                                ImportProgress::Copied(b) => *bytes = b,
                                ImportProgress::Group(n) => *done = n,
                            }
                        }
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        let shell = self.shell.clone();
        let volume = self.volume.clone();
        cx.spawn(async move |_, cx| {
            let result = work.await;
            let _ = shell.update(cx, |shell, cx| {
                shell.import_done(result, volume, eject, cx);
            });
        })
        .detach();
    }
}

/// What a finished import says, in one line.
fn summary(report: &ImportReport, destination: &str) -> String {
    let mut parts = Vec::new();
    match report.imported + report.found {
        0 if report.cancelled => parts.push("Import cancelled; nothing was copied".into()),
        0 => parts.push("Nothing new to import".into()),
        n => parts.push(format!(
            "{} {} into {destination}",
            if report.cancelled {
                "Cancelled after importing"
            } else {
                "Imported"
            },
            items(n)
        )),
    }
    if report.deleted > 0 {
        parts.push(format!("{} deleted from the card", report.deleted));
    }
    if let Some((file, why)) = report.errors.first() {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        parts.push(match report.errors.len() {
            1 => format!("{name} couldn't be imported: {why}"),
            n => format!("{n} couldn't be imported, {name} first: {why}"),
        });
    }
    parts.join(" · ")
}

impl Render for ImportView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let body = div()
            .id("photo-import")
            .role(Role::Group)
            .aria_label("Import Photos")
            .w(px(480.))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(12.));
        let close = self.shell.clone();
        let close_button = |label: &'static str| {
            let close = close.clone();
            Button::new(label)
                .id(0)
                .variant(Variant::Outline)
                .on_activate(move |window, cx| {
                    let _ = close.update(cx, |s, cx| s.close_photo_import(window, cx));
                })
        };
        match &self.state {
            State::Counting => body
                .child(format!("Looking at {}…", self.volume.label))
                .into_any_element(),
            State::Nothing(why) => body
                .child(why.clone())
                .child(div().flex().justify_end().child(close_button("Close")))
                .into_any_element(),
            State::Running {
                done,
                of,
                bytes,
                total,
            } => {
                let fraction = (*bytes as f32 / (*total).max(1) as f32).clamp(0., 1.);
                let cancel = self.cancel.clone();
                body.child(format!(
                    "Importing {} of {}…",
                    (done + 1).min(*of),
                    items(*of)
                ))
                .child(
                    div().h(px(6.)).rounded(px(3.)).bg(p.muted).child(
                        div()
                            .h(px(6.))
                            .rounded(px(3.))
                            .bg(p.accent)
                            .w(gpui::relative(fraction)),
                    ),
                )
                .child(div().text_color(p.text_muted).child(format!(
                    "{} of {}. You can close this; you'll be told when it's done.",
                    format_size(*bytes),
                    format_size(*total)
                )))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(close_button("Close"))
                        .child(
                            Button::new("Stop")
                                .id(1)
                                .variant(Variant::Outline)
                                .on_activate(move |_, _| cancel.store(true, Ordering::Relaxed)),
                        ),
                )
                .into_any_element()
            }
            State::Ready(counted) => {
                let deleting = self.delete.read(cx).is_checked();
                let before = match counted.before {
                    0 => String::new(),
                    n if deleting => format!(" {} imported before.", items(n)),
                    n => format!(" {} imported before will be left alone.", items(n)),
                };
                let line = match counted.new {
                    0 => format!("Everything on {} was imported before.", self.volume.label),
                    n => format!(
                        "{} new on {} ({}).{before}",
                        items(n),
                        self.volume.label,
                        format_size(counted.bytes)
                    ),
                };
                let start = cx.entity().downgrade();
                let choose = cx.entity().downgrade();
                let field = |label: &'static str, control: gpui::AnyElement| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(p.text_muted)
                                .child(label),
                        )
                        .child(control)
                };
                let destination = div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(self.destination.to_string_lossy().into_owned()),
                    )
                    .child(
                        Button::new("Choose…")
                            .id(2)
                            .variant(Variant::Outline)
                            .on_activate(move |_, cx| {
                                let _ = choose.update(cx, |v, cx| v.choose(cx));
                            }),
                    );
                body.child(line)
                    .child(field("Import into", destination.into_any_element()))
                    .child(field("Sort into", self.layout.clone().into_any_element()))
                    .child(self.delete.clone())
                    .when(deleting, |d| {
                        d.child(div().text_color(p.text_muted).child(
                            "Each photo is deleted only after its copy has been read back and \
                             found to match. Photos imported before are deleted only where their \
                             copies still are.",
                        ))
                    })
                    .when(self.volume.can_eject, |d| d.child(self.eject.clone()))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(close_button("Cancel"))
                            .child(
                                Button::new("Import")
                                    .id(1)
                                    .variant(Variant::Default)
                                    .disabled(counted.new == 0 && !deleting)
                                    .on_activate(move |_, cx| {
                                        let _ = start.update(cx, |v, cx| v.start(cx));
                                    }),
                            ),
                    )
                    .into_any_element()
            }
        }
    }
}

pub(super) struct ImportPrompt {
    pub dialog: Entity<Dialog>,
    _view: Entity<ImportView>,
    _dismissed: Subscription,
}

impl Shell {
    pub(crate) fn photo_import_dialog(&self) -> Option<Entity<Dialog>> {
        self.photo_import.as_ref().map(|p| p.dialog.clone())
    }

    /// Import Photos… on a card just plugged in (MAC-E8).
    pub(crate) fn import_plugged(
        &mut self,
        volume: Volume,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt_photo_import(volume, window, cx);
    }

    pub(super) fn prompt_photo_import(
        &mut self,
        volume: Volume,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_photo_import(window, cx);
        let shell = cx.weak_entity();
        let view = cx.new(|cx| ImportView::new(shell, volume, cx));
        let content = view.clone();
        let dialog = cx.new(move |cx| {
            let mut d = Dialog::with_content("Import Photos", move || div().child(content.clone()));
            d.set_open(true, cx);
            d
        });
        let dismissed =
            cx.subscribe_in(&dialog, window, |shell, _, ev: &OpenChanged, window, cx| {
                if !ev.0 {
                    shell.close_photo_import(window, cx);
                }
            });
        self.photo_import = Some(ImportPrompt {
            dialog,
            _view: view,
            _dismissed: dismissed,
        });
        cx.notify();
    }

    pub(crate) fn close_photo_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.photo_import.take().is_some() {
            window.focus(&self.list_focus, cx);
            cx.notify();
        }
    }

    fn import_done(
        &mut self,
        result: std::io::Result<ImportReport>,
        volume: Volume,
        eject: bool,
        cx: &mut Context<Self>,
    ) {
        self.photo_import = None;
        let report = match result {
            Ok(report) => report,
            Err(e) => {
                self.status_notice(format!("Couldn't import from {}: {e}", volume.label), cx);
                return;
            }
        };
        let destination = match report.folders.as_slice() {
            [one] => super::tilde(one),
            _ => "Pictures".into(),
        };
        self.status_notice(summary(&report, &destination), cx);
        if eject && report.errors.is_empty() && !report.cancelled {
            self.eject_after_import(volume, cx);
        }
    }

    fn eject_after_import(&mut self, volume: Volume, cx: &mut Context<Self>) {
        let (Some(block), Some(mount)) = (volume.block.clone(), volume.mount_point.clone()) else {
            return;
        };
        let label = volume.label.clone();
        let task = cx.background_spawn(async move { xx_sys::drives::eject(&block, Some(&mount)) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => this.status_notice(format!("{label} can be removed safely"), cx),
                Err(e) => {
                    this.status_notice(format!("Imported, but couldn't eject {label}: {e}"), cx)
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_summary_says_what_was_imported_deleted_and_failed() {
        let mut report = ImportReport {
            imported: 3,
            found: 1,
            ..ImportReport::default()
        };
        assert_eq!(
            summary(&report, "Pictures"),
            "Imported 4 photos and videos into Pictures"
        );
        report.deleted = 4;
        report
            .errors
            .push(("/card/DCIM/IMG_9.CR3".into(), "Input/output error".into()));
        assert_eq!(
            summary(&report, "Pictures"),
            "Imported 4 photos and videos into Pictures · 4 deleted from the card · IMG_9.CR3 \
             couldn't be imported: Input/output error"
        );
        let nothing = ImportReport {
            cancelled: true,
            ..ImportReport::default()
        };
        assert_eq!(
            summary(&nothing, "Pictures"),
            "Import cancelled; nothing was copied"
        );
    }
}

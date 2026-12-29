//! The Flash view (IMG-I3, plan-imager.md §7): a tab that writes a disk image to a USB drive.
//! Three steps (the image, the drive, Flash), one confirmation that names everything on the
//! drive, then progress and the result. The design is `design/Flash.dc.html`.
//!
//! What may be written to is decided by `xx_image::targets`, and the write is a job
//! ([`crate::operations::enqueue_flash`]): closing the tab leaves it running on its card,
//! which shows this view again when clicked.

mod drives;
mod meter;
mod run;
pub(crate) mod save;
pub mod standalone;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AppContext, Context, Entity, EventEmitter, ExternalPaths, FocusHandle,
    Focusable, FontWeight, IntoElement, ParentElement, PathPromptOptions, Render, Role,
    SharedString, Styled, Subscription, Window, div, prelude::*,
};
use mkit::button::{Button, Size, Variant};
use mkit::checkbox::{ChangeRequested, Checkbox};
use mkit::dialog::{Dialog, OpenChanged};
use mkit::progress::Progress as Bar;
use mkit::text_field::{InputChanged, TextField};
use xx_core::format_size;
use xx_image::signature::Signature;
use xx_image::sums::Expected;
use xx_image::targets::{Identity, Snapshot};
use xx_image::{Image, Kind, Phase, Progress, Table};
use xx_ops::JobControl;

use drives::{Found, Listed};
pub(crate) use drives::{init, menu};
use meter::Meter;
use run::{End, duration, image_name, progress_text};
pub(crate) use run::{Event, run};

use crate::scale::px;
use crate::theme::{Palette, palette};
use crate::widgets::icon;

/// How often the drives are looked at while one is being chosen.
const LOOK: Duration = Duration::from_secs(2);
/// Images from Downloads listed under "Choose".
const RECENT: usize = 5;

/// What to open the view with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Start {
    pub image: Option<PathBuf>,
    /// A disk, partition or volume on the drive, by its name ("disk4s1").
    pub drive: Option<String>,
}

pub(crate) enum FlashEvent {
    Changed,
    ShowInFolder(PathBuf),
    /// Another tab with this image, for a drive to write meanwhile.
    OneMore(PathBuf),
}
impl EventEmitter<FlashEvent> for FlashView {}

/// The image's checksum against what was expected of it (§3.4).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Sum {
    /// Nothing to compare with.
    None,
    Checking {
        done: u64,
    },
    /// And who signed the file it is from, if somebody did.
    Matches(Option<Signature>),
    Differs,
    /// The image couldn't be read.
    Failed(String),
}

impl Sum {
    /// Whether writing this image needs a second thought.
    fn warns(&self) -> bool {
        matches!(
            self,
            Self::Differs | Self::Failed(_) | Self::Matches(Some(Signature::Bad))
        )
    }
}

enum Source {
    None,
    Reading(PathBuf),
    /// Refused, and why.
    Refused(PathBuf, String),
    Ready(Box<Image>),
}

enum Stage {
    Pick,
    Working {
        control: JobControl,
        progress: Progress,
        meter: Meter,
        /// What the write came to, once it is verifying.
        wrote: Option<String>,
    },
    Ended(End),
}

pub(crate) struct FlashView {
    focus: FocusHandle,
    source: Source,
    recent: Vec<PathBuf>,
    /// The expected SHA-256 and where it came from ("SHA256SUMS", "the one you pasted").
    expected: Option<(String, String)>,
    sum: Sum,
    /// Stops the checksum under way.
    summing: Arc<AtomicBool>,
    typed: Entity<TextField>,
    found: Option<Result<Found, String>>,
    /// The drive picked, by identity, so another stick in its place isn't.
    drive: Option<Identity>,
    /// A drive to pick once it is listed ("Flash to ▸").
    want: Option<String>,
    /// Both were chosen before the view opened: go to the confirmation when they are read.
    ask: bool,
    verify: Entity<Checkbox>,
    eject: Entity<Checkbox>,
    confirm: Option<(Entity<Dialog>, Subscription)>,
    stage: Stage,
    /// The drive being written, for the progress and the result.
    writing: Option<Listed>,
    /// Ejecting from the result page: what came of it.
    ejected: Option<Result<(), String>>,
    /// The page last drawn: whether it asked, and its stage.
    drawn: (bool, std::mem::Discriminant<Stage>),
    /// In a window of its own (`xximg`), with no tab to close and no card.
    standalone: bool,
    /// The disks, in tests.
    fixed: Option<Snapshot>,
    _subs: Vec<Subscription>,
}

impl FlashView {
    pub fn new(start: Start, cx: &mut Context<Self>) -> Self {
        Self::with_disks(start, None, cx)
    }

    fn with_disks(start: Start, fixed: Option<Snapshot>, cx: &mut Context<Self>) -> Self {
        let prefs = crate::settings::general(cx);
        let typed = cx.new(|cx| {
            TextField::new(cx)
                .with_label("SHA-256 from the download page")
                .with_placeholder("SHA-256, to check the image")
        });
        let verify = cx.new(|_| Checkbox::new("Verify after writing", prefs.flash_verify));
        let eject = cx.new(|_| Checkbox::new("Eject when done", prefs.flash_eject));
        let subs = vec![
            cx.subscribe(&typed, |this, field, _: &InputChanged, cx| {
                let text = field.read(cx).text().to_owned();
                this.typed_sum(&text, cx);
            }),
            cx.subscribe(&verify, |_, _, _: &ChangeRequested, cx| cx.notify()),
            cx.subscribe(&eject, |_, _, _: &ChangeRequested, cx| cx.notify()),
        ];
        let mut this = Self {
            focus: cx.focus_handle(),
            source: Source::None,
            recent: Vec::new(),
            expected: None,
            sum: Sum::None,
            summing: Arc::default(),
            typed,
            found: None,
            drive: None,
            ask: start.image.is_some() && start.drive.is_some(),
            want: start.drive,
            verify,
            eject,
            confirm: None,
            stage: Stage::Pick,
            writing: None,
            ejected: None,
            drawn: (false, std::mem::discriminant(&Stage::Pick)),
            standalone: false,
            fixed,
            _subs: subs,
        };
        match start.image {
            Some(image) => this.choose(image, cx),
            None => {
                this.look(cx);
                this.find_recent(cx);
            }
        }
        this.watch(cx);
        this
    }

    pub fn title(&self) -> String {
        let drive = match &self.stage {
            Stage::Pick => self.picked().map(|d| d.target.name()),
            _ => self.writing.as_ref().map(|d| d.target.name()),
        };
        drive.map_or("Flash".into(), |name| format!("Flash — {name}"))
    }

    // --- the image -------------------------------------------------------------------------

    fn image(&self) -> Option<&Image> {
        match &self.source {
            Source::Ready(image) => Some(image),
            _ => None,
        }
    }

    /// Use this image, once it is read.
    pub fn choose(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !matches!(self.stage, Stage::Pick) {
            return;
        }
        self.summing.store(true, Ordering::Relaxed);
        self.confirm = None;
        self.expected = None;
        self.sum = Sum::None;
        self.source = Source::Reading(path.clone());
        self.changed(cx);
        let read = cx.background_spawn({
            let path = path.clone();
            async move {
                let image = xx_image::inspect(&path).map_err(|e| e.to_string())?;
                let expected = xx_image::sums::find(&path);
                Ok::<_, String>((image, expected))
            }
        });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |this, cx| {
                if !matches!(&this.source, Source::Reading(now) if *now == path) {
                    return;
                }
                match result {
                    Err(why) => this.source = Source::Refused(path, why),
                    Ok((image, _)) if image.kind == Kind::Windows => {
                        this.source = Source::Refused(
                            path,
                            "Windows ISOs need their files copied onto a formatted stick, not \
                             written byte for byte. xxplorer can't make Windows sticks yet."
                                .into(),
                        )
                    }
                    Ok((image, expected)) => {
                        this.source = Source::Ready(Box::new(image));
                        if let Some(expected) = expected
                            && crate::settings::general(cx).flash_check_sums
                        {
                            let sum = expected.sha256.clone();
                            this.check(sum, image_name(&expected.file), Some(expected), cx);
                        } else {
                            let typed = this.typed.read(cx).text().to_owned();
                            this.typed_sum(&typed, cx);
                        }
                    }
                }
                if this.image().is_none() {
                    this.ask = false;
                }
                // Which drives are large enough, and which one the image is on, follow it.
                this.look(cx);
                this.changed(cx);
            });
        })
        .detach();
    }

    fn browse(&mut self, cx: &mut Context<Self>) {
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = pick.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| this.choose(path, cx));
            }
        })
        .detach();
    }

    /// The newest images in Downloads.
    fn find_recent(&mut self, cx: &mut Context<Self>) {
        let folder = crate::downloads::downloads_folder(&crate::settings::downloads(cx));
        let read = cx.background_spawn(async move {
            let mut images: Vec<_> = std::fs::read_dir(folder)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.file_name().to_str().is_some_and(xx_image::is_image_name))
                .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
                .collect();
            images.sort_by(|a, b| b.cmp(a));
            images.truncate(RECENT);
            images.into_iter().map(|(_, path)| path).collect()
        });
        cx.spawn(async move |this, cx| {
            let recent = read.await;
            let _ = this.update(cx, |this, cx| {
                this.recent = recent;
                cx.notify();
            });
        })
        .detach();
    }

    fn typed_sum(&mut self, text: &str, cx: &mut Context<Self>) {
        match xx_image::sums::clean_typed(text) {
            Some(sum) if self.image().is_some() => {
                self.check(sum, "the one you pasted".into(), None, cx);
            }
            _ => {
                // Cleared or unfinished: a pasted sum no longer counts.
                if self
                    .expected
                    .as_ref()
                    .is_some_and(|(_, from)| from == "the one you pasted")
                {
                    self.summing.store(true, Ordering::Relaxed);
                    self.expected = None;
                    self.sum = Sum::None;
                    self.changed(cx);
                }
            }
        }
    }

    /// Compare the image's SHA-256 with `sha256`, in the background, and see who signed the
    /// `sums` it is from.
    fn check(
        &mut self,
        sha256: String,
        from: String,
        sums: Option<Expected>,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.image().map(|i| i.path.clone()) else {
            return;
        };
        if self
            .expected
            .as_ref()
            .is_some_and(|(sum, _)| *sum == sha256)
        {
            return;
        }
        self.summing.store(true, Ordering::Relaxed);
        let stop = Arc::new(AtomicBool::new(false));
        self.summing = stop.clone();
        self.expected = Some((sha256.clone(), from));
        self.sum = Sum::Checking { done: 0 };
        self.changed(cx);
        let (tx, rx) = async_channel::unbounded();
        let read = cx.background_spawn({
            let (stop, sha256) = (stop.clone(), sha256.clone());
            async move {
                let found = xx_image::sums::sha256_file(&path, &stop, &|done| {
                    let _ = tx.try_send(done);
                });
                Ok::<_, std::io::Error>(match found? {
                    Some(sum) if sum == sha256 => Sum::Matches(sums.and_then(|sums| {
                        xx_image::signature::Checker::new(&xx_desktop::xdg::home())?
                            .check(&sums, path.file_name()?.to_str()?)
                    })),
                    Some(_) => Sum::Differs,
                    None => Sum::None,
                })
            }
        });
        cx.spawn(async move |this, cx| {
            while let Ok(done) = rx.recv().await {
                let _ = this.update(cx, |this, cx| {
                    if Arc::ptr_eq(&this.summing, &stop) {
                        this.sum = Sum::Checking { done };
                        cx.notify();
                    }
                });
            }
            let result = read.await;
            let _ = this.update(cx, |this, cx| {
                // Another image or sum took its place.
                if !Arc::ptr_eq(&this.summing, &stop) || stop.load(Ordering::Relaxed) {
                    return;
                }
                this.sum = result.unwrap_or_else(|e| Sum::Failed(e.to_string()));
                this.changed(cx);
                this.ask_if_due(cx);
            });
        })
        .detach();
    }

    // --- the drives ------------------------------------------------------------------------

    /// Look again while a drive is being chosen, when a disk came, went or was mounted.
    fn watch(&mut self, cx: &mut Context<Self>) {
        if self.fixed.is_some() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let mut seen = Vec::new();
            loop {
                cx.background_executor().timer(LOOK).await;
                let picking = this.read_with(cx, |this, _| matches!(this.stage, Stage::Pick));
                match picking {
                    Err(_) => return,
                    Ok(false) => continue,
                    Ok(true) => {}
                }
                let now = cx.background_spawn(async { drives::fingerprint() }).await;
                if now != seen {
                    seen = now;
                    let _ = this.update(cx, |this, cx| this.look(cx));
                }
            }
        })
        .detach();
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        let image = self.image().cloned();
        let fixed = self.fixed.clone();
        let read = cx.background_spawn({
            let image = image.clone();
            async move {
                let snapshot = match fixed {
                    Some(snapshot) => snapshot,
                    None => xx_sys::imager::read_snapshot()?,
                };
                Ok::<_, String>(drives::find(&snapshot, image.as_ref()))
            }
        });
        cx.spawn(async move |this, cx| {
            let found = read.await;
            let _ = this.update(cx, |this, cx| {
                // The image changed meanwhile: its own look is on the way.
                if this.image() != image.as_ref() {
                    return;
                }
                this.listed(found, cx);
            });
        })
        .detach();
    }

    fn listed(&mut self, found: Result<Found, String>, cx: &mut Context<Self>) {
        let unchanged = self.found.as_ref() == Some(&found);
        self.found = Some(found);
        let drives = self.drives();
        let still = |id: &Identity| drives.iter().any(|d| d.target.identity() == *id);
        let wanted = self.want.as_ref().and_then(|want| {
            drives.iter().find(|d| {
                d.target.block.object == *want
                    || d.target
                        .parts
                        .iter()
                        .any(|part| part.device.ends_with(want))
            })
        });
        let drive = match (&self.drive, wanted) {
            (_, Some(wanted)) => Some(wanted.target.identity()),
            (Some(id), None) if still(id) => Some(id.clone()),
            _ => None,
        };
        // Once: after it, the choice is the person's.
        if self.image().is_some() || !self.ask {
            self.want = None;
        }
        if drive != self.drive {
            // The confirmation was about another drive.
            self.confirm = None;
        }
        self.drive = drive;
        if !unchanged {
            self.changed(cx);
        }
        self.ask_if_due(cx);
    }

    /// "Flash to ▸" goes straight to the confirmation, once the image, its checksum and the
    /// drives are read.
    fn ask_if_due(&mut self, cx: &mut Context<Self>) {
        if self.ask
            && self.image().is_some()
            && self.found.is_some()
            && !matches!(self.sum, Sum::Checking { .. })
        {
            self.ask = false;
            self.open_confirm(cx);
        }
    }

    fn drives(&self) -> &[Listed] {
        match &self.found {
            Some(Ok(found)) => &found.drives,
            _ => &[],
        }
    }

    fn picked(&self) -> Option<&Listed> {
        let id = self.drive.as_ref()?;
        self.drives().iter().find(|d| d.target.identity() == *id)
    }

    fn pick(&mut self, id: Identity, cx: &mut Context<Self>) {
        self.drive = Some(id);
        self.changed(cx);
    }

    // --- writing ---------------------------------------------------------------------------

    /// The image and the drive, or what is missing.
    fn ready(&self) -> Result<(&Image, &Listed), String> {
        let image = match &self.source {
            Source::Ready(image) => image,
            Source::Reading(_) => return Err("Reading the image…".into()),
            _ => return Err("Choose an image".into()),
        };
        let drive = self.picked().ok_or("Choose a drive")?;
        if let Sum::Checking { .. } = self.sum {
            return Err("Checking the image…".into());
        }
        Ok((image, drive))
    }

    /// §4.3: everything on the drive by name, and no way around it.
    fn open_confirm(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.stage, Stage::Pick) {
            return;
        }
        let Ok((image, drive)) = self.ready() else {
            return;
        };
        let title = format!("Erase “{}”?", drive.target.name());
        let what = format!(
            "Everything on this drive ({}) will be lost, and {} will be written to it. This \
             can't be undone.",
            format_size(drive.target.block.size),
            image_name(&image.path)
        );
        let damaged = self.sum.warns();
        let sized = image.size.is_some();
        let (parts, mounted) = (drive.parts.clone(), drive.target.mounted());
        let this = cx.weak_entity();
        let dialog = cx.new(|cx| {
            let mut dialog = Dialog::with_content(title, move || {
                confirm_body(what.clone(), &parts, mounted, damaged, sized, this.clone())
            });
            dialog.set_open(true, cx);
            dialog
        });
        let closed = cx.subscribe(&dialog, |this, _, open: &OpenChanged, cx| {
            if !open.0 {
                this.confirm = None;
                this.changed(cx);
            }
        });
        self.confirm = Some((dialog, closed));
        self.changed(cx);
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        // The question is open and still about this image and this drive.
        if self.confirm.take().is_none() {
            return;
        }
        let Ok((image, drive)) = self.ready() else {
            return;
        };
        let (image, drive) = (image.clone(), drive.clone());
        let device = drive.target.block.device.clone();
        if crate::operations::running_on(std::slice::from_ref(&device), cx) > 0 {
            self.stage = Stage::Ended(End::Failed(run::Failure {
                title: "Nothing was written".into(),
                body: "Another job is writing to this drive.".into(),
                detail: String::new(),
            }));
            self.writing = Some(drive);
            self.changed(cx);
            return;
        }
        let (events, heard) = async_channel::unbounded();
        let request = crate::operations::FlashRequest {
            job: xx_sys::imager::Job {
                drive: drive.target.identity(),
                verify: self.verify.read(cx).is_checked(),
                image: image.clone(),
            },
            name: drive.target.name(),
            device,
            object: drive.target.block.object.clone(),
            eject: self.eject.read(cx).is_checked(),
            events,
        };
        let Some((id, control)) = crate::operations::enqueue_flash(request, cx) else {
            return;
        };
        self.writing = Some(drive);
        self.ejected = None;
        self.stage = Stage::Working {
            control,
            progress: Progress {
                phase: Phase::Writing,
                done: 0,
                total: image.size,
            },
            meter: Meter::default(),
            wrote: None,
        };
        // The card keeps the view: clicked, it shows it again.
        let view = cx.entity();
        crate::operations::set_reopen(
            id,
            std::rc::Rc::new(move |window, cx| {
                if let Some(Some(workspace)) = window.root::<crate::workspace::Workspace>() {
                    let view = view.clone();
                    workspace.update(cx, |workspace, cx| {
                        workspace.show_flash(view, window, cx);
                    });
                }
            }),
            cx,
        );
        cx.spawn(async move |this, cx| {
            let mut ended = false;
            while let Ok(event) = heard.recv().await {
                ended |= matches!(event, Event::Ended(_));
                let _ = this.update(cx, |this, cx| this.heard(event, cx));
            }
            if !ended {
                let _ = this.update(cx, |this, cx| {
                    let end = End::Failed(run::Failure {
                        title: "The write stopped".into(),
                        body: "It stopped unexpectedly. The drive may be only partly written."
                            .into(),
                        detail: String::new(),
                    });
                    this.heard(Event::Ended(end), cx);
                });
            }
        })
        .detach();
        self.changed(cx);
    }

    fn heard(&mut self, event: Event, cx: &mut Context<Self>) {
        let Stage::Working {
            progress,
            meter,
            wrote,
            ..
        } = &mut self.stage
        else {
            return;
        };
        match event {
            Event::Progress(now) => {
                if now.phase == Phase::Verifying && progress.phase != Phase::Verifying {
                    let seconds = meter.elapsed().as_secs_f64();
                    *wrote = Some(match seconds >= 1. {
                        true => format!(
                            "{} in {} · {}/s",
                            format_size(progress.done),
                            duration(meter.elapsed()),
                            format_size((progress.done as f64 / seconds) as u64)
                        ),
                        false => format_size(progress.done),
                    });
                    *meter = Meter::default();
                }
                *progress = now;
                meter.record(Instant::now(), now.done);
            }
            Event::Ended(end) => {
                if let End::Written { ejected, .. } = &end {
                    self.ejected = ejected.clone();
                }
                self.stage = Stage::Ended(end);
            }
        }
        self.changed(cx);
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Stage::Working { control, .. } = &self.stage {
            control.cancel();
            cx.notify();
        }
    }

    /// Back to the three steps, with the image kept; the drive is chosen again.
    fn again(&mut self, cx: &mut Context<Self>) {
        self.stage = Stage::Pick;
        self.drive = None;
        self.writing = None;
        self.ejected = None;
        self.look(cx);
        self.changed(cx);
    }

    fn eject_now(&mut self, cx: &mut Context<Self>) {
        let Some(disk) = self.writing.as_ref().map(|d| d.target.block.object.clone()) else {
            return;
        };
        let eject = cx.background_spawn(async move {
            xx_sys::drives::eject(&disk, None).map_err(|e| e.to_string())
        });
        cx.spawn(async move |this, cx| {
            let result = eject.await;
            let _ = this.update(cx, |this, cx| {
                this.ejected = Some(result);
                cx.notify();
            });
        })
        .detach();
    }

    /// A question or a page takes the buttons of the last one with it, and with them the keys:
    /// give those to what is there now, unless they are somewhere else in the window.
    fn keep_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = (self.confirm.is_some(), std::mem::discriminant(&self.stage));
        if std::mem::replace(&mut self.drawn, now) == now {
            return;
        }
        // Still as in the last frame.
        let ours = (window.focused(cx)).is_none_or(|focus| self.focus.contains(&focus, window));
        if !ours {
            return;
        }
        let this = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            let Ok(focus) = this.read_with(cx, |this, cx| match &this.confirm {
                Some((dialog, _)) => dialog.read(cx).focus_handle(cx),
                None => this.focus.clone(),
            }) else {
                return;
            };
            window.focus(&focus, cx);
        });
    }

    // --- outside ---------------------------------------------------------------------------

    fn state(&self) -> (&'static str, u64) {
        match &self.stage {
            Stage::Pick if self.confirm.is_some() => ("confirm", 0),
            Stage::Pick => ("idle", 0),
            Stage::Working { progress, .. } => match progress.phase {
                Phase::Verifying => ("verifying", progress.done),
                _ => ("writing", progress.done),
            },
            Stage::Ended(End::Written { report, .. }) => ("done", report.written),
            Stage::Ended(End::Cancelled { written }) => ("cancelled", *written),
            Stage::Ended(End::Failed(_)) => ("failed", 0),
        }
    }

    fn path(&self) -> Option<&Path> {
        match &self.source {
            Source::None => None,
            Source::Reading(path) | Source::Refused(path, _) => Some(path),
            Source::Ready(image) => Some(&image.path),
        }
    }

    /// Something others show changed: the tab's title, and `Locations`' line for this tab
    /// (`flash`, the image, the drive, the state, bytes; §8).
    fn changed(&mut self, cx: &mut Context<Self>) {
        let (state, bytes) = self.state();
        let drive = match &self.stage {
            Stage::Pick => self.picked(),
            _ => self.writing.as_ref(),
        };
        let line = format!(
            "flash\t{}\t{}\t{state}\t{bytes}",
            self.path().unwrap_or(Path::new("")).display(),
            drive.map(|d| d.target.name()).unwrap_or_default(),
        );
        crate::publish(cx.entity_id(), line, cx);
        cx.emit(FlashEvent::Changed);
        cx.notify();
    }

    // --- rendering -------------------------------------------------------------------------

    fn render_pick(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_wrap()
            .gap(px(14.))
            .items_stretch()
            .child(self.render_image(p, cx))
            .child(self.render_drives(p, cx))
            .child(self.render_flash(p, cx))
            .into_any_element()
    }

    fn render_image(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let step = step("1 · Image", "flash-image", 260., p);
        let head = |name: String, line: Option<String>| {
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(icon("disc", 32., p.text_muted).flex_none())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_color(p.text).child(name))
                        .children(line.map(|line| small(line, p))),
                )
        };
        let choose = |label: &str, cx: &mut Context<Self>| {
            div().flex().child(
                Button::new(label)
                    .id(0)
                    .variant(Variant::Outline)
                    .on_click(cx.listener(|this, _, _, cx| this.browse(cx))),
            )
        };
        let step = match &self.source {
            Source::None => {
                let recent = self.recent.iter().enumerate().map(|(i, path)| {
                    let chosen = path.clone();
                    let name = image_name(path);
                    div()
                        .id(("flash-recent", i))
                        .role(Role::Button)
                        .aria_label(SharedString::from(name.clone()))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(6.))
                        .py(px(3.))
                        .rounded(p.corner(4.))
                        .cursor_pointer()
                        .hover(|s| s.bg(p.hover))
                        .child(icon("disc", 14., p.text_muted).flex_none())
                        .child(div().min_w_0().truncate().child(name))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.choose(chosen.clone(), cx)),
                        )
                });
                step.child(small("Choose a disk image, or drop one here.", p))
                    .when(!self.recent.is_empty(), |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .child(small("In Downloads", p))
                                .children(recent),
                        )
                    })
                    .child(div().flex_1())
                    .child(choose("Choose…", cx))
            }
            Source::Reading(path) => step
                .child(head(image_name(path), Some("Reading…".into())))
                .child(div().flex_1()),
            Source::Refused(path, why) => step
                .child(head(image_name(path), None))
                .child(
                    div()
                        .debug_selector(|| "flash-refused".into())
                        .text_color(p.danger)
                        .child(why.clone()),
                )
                .child(div().flex_1())
                .child(choose("Change…", cx)),
            Source::Ready(image) => step
                .child(head(image_name(&image.path), Some(about(image))))
                .child(self.render_kind(image, p))
                .children(self.render_sum(image, p))
                .when(
                    !matches!(&self.expected, Some((_, from)) if from != "the one you pasted"),
                    |d| d.child(self.typed.clone()),
                )
                .child(div().flex_1())
                .child(choose("Change…", cx)),
        };
        step.into_any_element()
    }

    fn render_kind(&self, image: &Image, p: Palette) -> AnyElement {
        let chip = |text: String, color| {
            div()
                .px(px(6.))
                .py(px(1.))
                .rounded(p.corner(4.))
                .bg(p.muted)
                .text_size(px(11.))
                .text_color(color)
                .child(text)
        };
        let table = |table: Table| match table {
            Table::Mbr => "MBR",
            Table::Gpt => "GPT",
        };
        let chips = div().flex().flex_wrap().gap(px(6.));
        match &image.kind {
            Kind::Hybrid { table: t } => chips
                .child(chip("Boots from USB".into(), p.success))
                .child(chip(format!("hybrid, {}", table(*t)), p.text_muted)),
            Kind::Disk {
                table: t,
                partitions,
            } => chips.child(chip(
                format!(
                    "Disk image, {}, {partitions} {}",
                    table(*t),
                    if *partitions == 1 {
                        "partition"
                    } else {
                        "partitions"
                    }
                ),
                p.text_muted,
            )),
            Kind::PlainIso => chips.child(
                div()
                    .min_w_0()
                    .text_color(p.warning)
                    .child("This ISO isn't made for USB sticks. It may not boot."),
            ),
            Kind::Unknown | Kind::Windows => chips.child(
                div()
                    .min_w_0()
                    .text_color(p.warning)
                    .child("This doesn't look like a disk image. It may not boot."),
            ),
        }
        .into_any_element()
    }

    fn render_sum(&self, image: &Image, p: Palette) -> Option<AnyElement> {
        let (_, from) = self.expected.as_ref()?;
        let (color, text) = match &self.sum {
            Sum::None => return None,
            Sum::Checking { done } => (
                p.text_muted,
                format!(
                    "Checking against {from}… {:.0}%",
                    *done as f64 / image.file_size.max(1) as f64 * 100.
                ),
            ),
            Sum::Matches(None) => (p.success, format!("Matches {from}")),
            Sum::Matches(Some(Signature::Good { by })) => {
                (p.success, format!("Matches {from}, signed by {by}"))
            }
            Sum::Matches(Some(Signature::Unknown { key })) => (
                p.success,
                format!("Matches {from}. It is signed with a key you don't have ({key})."),
            ),
            Sum::Matches(Some(Signature::Bad)) => (
                p.danger,
                format!("The signature of {from} is wrong: the image may not be the real one."),
            ),
            Sum::Differs => (
                p.danger,
                format!("Doesn't match {from}: the download is damaged."),
            ),
            Sum::Failed(why) => (p.danger, format!("Couldn't be checked: {why}")),
        };
        Some(
            div()
                .id("flash-sum")
                .debug_selector(|| "flash-sum".into())
                .role(Role::Status)
                .aria_label(SharedString::from(text.clone()))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().flex_none().size(px(8.)).rounded_full().bg(color))
                .child(div().min_w_0().child(text))
                .into_any_element(),
        )
    }

    fn render_drives(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let step = step("2 · Drive", "flash-drive", 300., p);
        let step = match &self.found {
            None => step.child(small("Reading the drives…", p)),
            Some(Err(why)) => step.child(
                div()
                    .text_color(p.danger)
                    .child(format!("Couldn't read the drives: {why}")),
            ),
            Some(Ok(found)) => {
                let rows = found.drives.iter().enumerate().map(|(i, drive)| {
                    let id = drive.target.identity();
                    let on = self.drive.as_ref() == Some(&id);
                    let name = drive.target.name();
                    div()
                        .id(("flash-drive-row", i))
                        .debug_selector(move || format!("flash-drive-{i}"))
                        .role(Role::RadioButton)
                        .aria_label(SharedString::from(name.clone()))
                        .aria_toggled(on.into())
                        .flex()
                        .gap(px(10.))
                        .items_start()
                        .p(px(10.))
                        .rounded(p.corner(6.))
                        .border_1()
                        .border_color(if on { p.accent } else { p.border })
                        .bg(if on { p.selected } else { p.surface })
                        .cursor_pointer()
                        .child(
                            div()
                                .mt(px(3.))
                                .flex_none()
                                .size(px(12.))
                                .rounded_full()
                                .border_1()
                                .border_color(if on { p.accent } else { p.input_border })
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(on, |d| {
                                    d.child(div().size(px(6.)).rounded_full().bg(p.accent))
                                }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap(px(4.))
                                        .child(div().text_color(p.text).child(name))
                                        .child(div().text_color(p.text_muted).child(format!(
                                            "· {} · {}",
                                            format_size(drive.target.block.size),
                                            drive.bus()
                                        ))),
                                )
                                .child(small(drive.contents(), p)),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.pick(id.clone(), cx)))
                });
                step.when(found.drives.is_empty(), |d| {
                    d.child(
                        div()
                            .debug_selector(|| "flash-no-drive".into())
                            .child("Plug in a USB drive or an SD card."),
                    )
                })
                .child(
                    div()
                        .id("flash-drives")
                        .role(Role::RadioGroup)
                        .aria_label("USB drives")
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .children(rows),
                )
                .children(found.notes.iter().map(|note| small(note.clone(), p)))
            }
        };
        step.child(div().flex_1())
            .child(small(
                "Only USB drives and SD cards are listed. Internal disks never are.",
                p,
            ))
            .into_any_element()
    }

    fn render_flash(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let ready = self.ready();
        let what = match &ready {
            Ok((_, drive)) => format!(
                "Erases {} ({}) and writes the image.",
                drive.target.name(),
                format_size(drive.target.block.size)
            ),
            Err(why) => why.clone(),
        };
        let blocked = self.sum.warns();
        step("3 · Flash", "flash-flash", 240., p)
            .child(what)
            .child(self.verify.clone())
            .child(self.eject.clone())
            .child(div().flex_1())
            .child(small(
                crate::words::on_windows(
                    "Windows asks once whether xxplorer may open the drive.",
                    crate::words::pick(
                        "Your password is asked for once, by the system.",
                        "macOS asks for an administrator's password, to open the drive.",
                    ),
                ),
                p,
            ))
            .child(
                div().debug_selector(|| "flash-start".into()).flex().child(
                    Button::new(if blocked {
                        "Write anyway…"
                    } else {
                        "Flash…"
                    })
                    .id(1)
                    .variant(if blocked {
                        Variant::Outline
                    } else {
                        Variant::Default
                    })
                    .disabled(ready.is_err())
                    .on_click(cx.listener(|this, _, _, cx| this.open_confirm(cx))),
                ),
            )
            .into_any_element()
    }

    fn render_working(
        &self,
        control: &JobControl,
        progress: &Progress,
        meter: &Meter,
        wrote: Option<&str>,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let verifying = progress.phase == Phase::Verifying;
        let stopping = control.is_cancelled();
        let paused = control.is_paused();
        let headline = match progress.phase {
            _ if stopping => "Stopping…",
            _ if paused => "Paused",
            Phase::Writing if progress.done == 0 => "Opening the drive…",
            Phase::Writing => "Writing…",
            Phase::Syncing => "Finishing the write…",
            Phase::Verifying => "Verifying: reading the drive back…",
        };
        let now = progress_text(progress, meter, Instant::now());
        let fraction = progress
            .total
            .filter(|total| *total > 0)
            .map(|total| (progress.done as f32 / total as f32).min(1.));
        let bar = |label: &'static str, text: String, value: Option<f32>| {
            let bar = Bar::new(label, value.unwrap_or_default()).range(0., 1.);
            div()
                // Every bar of mkit has the same ID, which screen readers need to differ.
                .id(label)
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .text_color(p.text_muted)
                        .child(label)
                        .child(text),
                )
                .child(if value.is_none() {
                    bar.indeterminate()
                } else {
                    bar
                })
        };
        let (write, check) = if verifying {
            (
                (wrote.unwrap_or_default().to_owned(), Some(1.)),
                (now, fraction),
            )
        } else {
            ((now, fraction), ("waits for the write".into(), Some(0.)))
        };
        page()
            .debug_selector(|| "flash-progress".into())
            .child(
                div()
                    .child(title(headline, p))
                    .child(small(self.route(), p)),
            )
            .child(bar("Write", write.0, write.1))
            .when(self.verify.read(cx).is_checked(), |d| {
                d.child(bar("Verify", check.0, check.1))
            })
            .child(small(
                if self.standalone {
                    "Don't unplug the drive or close this window until it is done."
                } else {
                    "Don't unplug the drive. You can close this tab: the write goes on, and its \
                     card at the bottom of the window brings you back."
                },
                p,
            ))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        Button::new("Cancel")
                            .id(2)
                            .variant(Variant::Outline)
                            .disabled(stopping)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                    )
                    // Each drive has its own question, job and result (IMG-I5).
                    .when(!self.standalone, |d| {
                        d.child(
                            div().debug_selector(|| "flash-one-more".into()).child(
                                Button::new("Flash another drive")
                                    .id(6)
                                    .variant(Variant::Ghost)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(image) = this.path() {
                                            cx.emit(FlashEvent::OneMore(image.to_path_buf()));
                                        }
                                    })),
                            ),
                        )
                    }),
            )
            .into_any_element()
    }

    /// "debian.iso → SanDisk Ultra (32 GB)".
    fn route(&self) -> String {
        let image = self.path().map(image_name).unwrap_or_default();
        match &self.writing {
            Some(drive) => format!(
                "{image} → {} ({})",
                drive.target.name(),
                format_size(drive.target.block.size)
            ),
            None => image,
        }
    }

    fn render_end(&self, end: &End, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let image = self.path().map(image_name).unwrap_or_default();
        let name = self
            .writing
            .as_ref()
            .map(|d| d.target.name())
            .unwrap_or_default();
        let (color, glyph, heading, body, detail) = match end {
            End::Written { report, .. } => (
                p.success,
                "check",
                if report.verified {
                    "Written and verified"
                } else {
                    "Written"
                }
                .to_owned(),
                format!("{image} is on {name}."),
                if report.verified {
                    format!("SHA-256 {}, read back from the drive", report.sha256)
                } else {
                    format!("SHA-256 {}. The drive wasn't read back.", report.sha256)
                },
            ),
            End::Cancelled { written: 0 } => (
                p.warning,
                "close",
                "Cancelled".into(),
                format!("Nothing was written. {name} is as it was."),
                String::new(),
            ),
            End::Cancelled { written } => (
                p.warning,
                "close",
                "Cancelled".into(),
                format!(
                    "{name} was only partly written. It won't work until it is written again or \
                     formatted."
                ),
                format!("{} written", format_size(*written)),
            ),
            End::Failed(failure) => (
                p.danger,
                "close",
                failure.title.clone(),
                failure.body.clone(),
                failure.detail.clone(),
            ),
        };
        let written = matches!(end, End::Written { .. });
        let gone = matches!(self.ejected, Some(Ok(())));
        let eject = match &self.ejected {
            Some(Ok(())) => Some((p.text, "It was ejected and can be unplugged.".to_owned())),
            Some(Err(why)) => Some((p.danger, format!("Couldn't eject it: {why}"))),
            None => None,
        };
        let show = self.path().map(Path::to_path_buf);
        page()
            .id("flash-result")
            .debug_selector(|| "flash-result".into())
            .p(px(18.))
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            .rounded(p.corner(8.))
            .role(Role::Status)
            .aria_label(SharedString::from(format!("{heading}. {body}")))
            .child(
                div()
                    .flex()
                    .gap(px(16.))
                    .items_start()
                    .child(
                        div()
                            .flex_none()
                            .size(px(36.))
                            .rounded_full()
                            .bg(color)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(glyph, 18., p.background)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(title(heading, p))
                            .child(body)
                            .when(!detail.is_empty(), |d| {
                                d.child(small(detail, p).font_family(crate::theme::mono()))
                            })
                            .children(
                                eject.map(|(color, text)| div().text_color(color).child(text)),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .when(written && !gone, |d| {
                        d.child(
                            Button::new("Eject")
                                .id(3)
                                .on_click(cx.listener(|this, _, _, cx| this.eject_now(cx))),
                        )
                    })
                    .child(
                        Button::new(if written {
                            "Flash another"
                        } else {
                            "Try again"
                        })
                        .id(4)
                        .variant(if written {
                            Variant::Outline
                        } else {
                            Variant::Default
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.again(cx))),
                    )
                    .children(show.map(|path| {
                        Button::new("Show image in folder")
                            .id(5)
                            .variant(Variant::Ghost)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(FlashEvent::ShowInFolder(path.clone()))
                            }))
                    })),
            )
            .into_any_element()
    }
}

/// "754 MB · “Debian 13.2.0 amd64 n”"; a compressed image's written size too.
fn about(image: &Image) -> String {
    let mut text = format_size(image.file_size);
    match image.size {
        Some(size) if size != image.file_size => {
            text.push_str(&format!(", {} to write", format_size(size)))
        }
        None => text.push_str(", compressed: its full size isn't known until it is written"),
        _ => {}
    }
    if let Some(label) = image.label.as_ref().filter(|l| !l.trim().is_empty()) {
        text.push_str(&format!(" · “{}”", label.trim()));
    }
    text
}

fn small(text: impl Into<SharedString>, p: Palette) -> gpui::Div {
    div()
        .text_size(px(11.))
        .text_color(p.text_muted)
        .child(text.into())
}

fn title(text: impl Into<SharedString>, p: Palette) -> gpui::Div {
    div()
        .text_size(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.text)
        .child(text.into())
}

fn page() -> gpui::Div {
    div()
        .w_full()
        .max_w(px(720.))
        .flex()
        .flex_col()
        .gap(px(18.))
}

/// One of the three cards.
fn step(heading: &'static str, selector: &'static str, width: f32, p: Palette) -> gpui::Div {
    div()
        .debug_selector(move || selector.into())
        .flex_1()
        .flex_basis(px(width))
        .min_w(px(width))
        .p(px(14.))
        .flex()
        .flex_col()
        .gap(px(10.))
        .bg(p.surface)
        .border_1()
        .border_color(p.border)
        .rounded(p.corner(8.))
        .child(
            div()
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.text_muted)
                .child(heading),
        )
}

fn confirm_body(
    what: String,
    parts: &[drives::Content],
    mounted: bool,
    damaged: bool,
    sized: bool,
    view: gpui::WeakEntity<FlashView>,
) -> gpui::Div {
    let (yes, no) = (view.clone(), view);
    div()
        .w(px(440.))
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(what)
        .children(parts.iter().map(|part| {
            div()
                .flex()
                .gap(px(10.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(part.label.clone()),
                )
                .child(format_size(part.size))
                .child(
                    div()
                        .w(px(80.))
                        .flex()
                        .justify_end()
                        .children(part.used_text()),
                )
        }))
        .when(parts.is_empty(), |d| {
            d.child("Nothing on it can be read here, but it may still hold files.")
        })
        .when(mounted, |d| {
            d.child("It is mounted. It will be unmounted first.")
        })
        .when(damaged, |d| {
            d.child("The image didn't pass its check. What is written may not work, or not be what it says.")
        })
        .when(!sized, |d| {
            d.child(
                "The image's size isn't known until it is written. If it is too large, the \
                 write stops when the drive is full.",
            )
        })
        .child(
            div()
                .flex()
                .justify_end()
                .gap(px(8.))
                .child(
                    Button::new("Cancel")
                        .id(0)
                        .variant(Variant::Outline)
                        .on_activate(move |_, cx| {
                            let _ = no.update(cx, |view, cx| {
                                view.confirm = None;
                                view.changed(cx);
                            });
                        }),
                )
                .child(
                    Button::new(if damaged {
                        "Erase and write anyway"
                    } else {
                        "Erase and write"
                    })
                    .id(1)
                    .size(Size::Default)
                    .variant(Variant::Destructive)
                    .on_activate(move |_, cx| {
                        let _ = yes.update(cx, |view, cx| view.start(cx));
                    }),
                ),
        )
}

impl Focusable for FlashView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Drop for FlashView {
    fn drop(&mut self) {
        self.summing.store(true, Ordering::Relaxed);
    }
}

impl Render for FlashView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.keep_focus(window, cx);
        let p = palette(cx);
        let body = match &self.stage {
            Stage::Pick => self.render_pick(p, cx),
            Stage::Working {
                control,
                progress,
                meter,
                wrote,
            } => self.render_working(control, progress, meter, wrote.as_deref(), p, cx),
            Stage::Ended(end) => self.render_end(end, p, cx),
        };
        div()
            .id("flash")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .bg(p.background)
            .text_color(p.text)
            .child(
                div()
                    .id("flash-body")
                    .size_full()
                    .overflow_y_scroll()
                    .p(px(28.))
                    .child(body),
            )
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                if let Some(path) = paths.paths().first() {
                    this.choose(path.clone(), cx);
                }
            }))
            .on_drop(cx.listener(|this, drag: &crate::shell::DragFiles, _, cx| {
                if let Some(path) = drag.paths().into_iter().next() {
                    this.choose(path, cx);
                }
            }))
            .children(
                self.confirm
                    .as_ref()
                    .map(|(dialog, _)| crate::shell::overlay(dialog.clone())),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use xx_image::targets::{Block, Drive};

    const GB: u64 = 1_000_000_000;

    fn drive(name: &str, bus: &str, size: u64) -> Drive {
        Drive {
            object: format!("/drives/{name}"),
            model: name.into(),
            serial: format!("{name}-1"),
            size,
            removable: bus == "usb",
            bus: bus.into(),
            ..Default::default()
        }
    }

    fn block(name: &str, drive: &str, size: u64) -> Block {
        Block {
            object: name.into(),
            device: format!("/dev/{name}").into(),
            drive: Some(format!("/drives/{drive}")),
            size,
            ..Default::default()
        }
    }

    /// The internal disk, a stick with a volume called Photos, and one of 1 MB.
    pub(super) fn disks() -> Snapshot {
        let mut system = block("disk0", "Internal", 500 * GB);
        system.mount_points = vec!["/".into()];
        let mut photos = block("disk4s1", "Ultra", 28 * GB);
        photos.partition_of = Some("disk4".into());
        photos.label = "Photos".into();
        photos.fs_type = "exfat".into();
        Snapshot {
            drives: vec![
                drive("Internal", "nvme", 500 * GB),
                drive("Ultra", "usb", 32 * GB),
                drive("Tiny", "usb", 1_000_000),
            ],
            blocks: vec![
                system,
                block("disk4", "Ultra", 32 * GB),
                photos,
                block("disk5", "Tiny", 1_000_000),
            ],
        }
    }

    pub(super) fn image(folder: &Path) -> PathBuf {
        let path = folder.join("test.img");
        std::fs::write(&path, vec![7u8; 2_000_000]).unwrap();
        path
    }

    fn open(
        start: Start,
        cx: &mut TestAppContext,
    ) -> (Entity<FlashView>, &mut gpui::VisualTestContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            crate::settings::install(Default::default(), cx);
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
        });
        let (view, cx) =
            cx.add_window_view(|_, cx| FlashView::with_disks(start, Some(disks()), cx));
        cx.run_until_parked();
        (view, cx)
    }

    #[gpui::test]
    fn no_drive_is_picked_for_the_person_and_internal_ones_are_not_listed(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let start = Start {
            image: Some(image(folder.path())),
            drive: None,
        };
        let (view, cx) = open(start, cx);
        view.update(cx, |view, cx| {
            let names: Vec<_> = view.drives().iter().map(|d| d.target.name()).collect();
            assert_eq!(names, ["Ultra"]);
            assert!(view.drive.is_none());
            assert_eq!(view.ready().unwrap_err(), "Choose a drive");
            // The one that is too small is explained; the internal disk isn't mentioned.
            let Some(Ok(found)) = &view.found else {
                panic!()
            };
            assert_eq!(found.notes.len(), 1);
            assert!(
                found.notes[0].starts_with("Tiny is too small"),
                "{:?}",
                found.notes
            );
            // Nothing opens, and nothing starts, without a drive and an answer.
            view.open_confirm(cx);
            assert!(view.confirm.is_none());
            view.start(cx);
            assert!(matches!(view.stage, Stage::Pick));
        });
        let row = cx.debug_bounds("flash-drive-0").unwrap();
        cx.simulate_click(row.center(), gpui::Modifiers::default());
        view.read_with(cx, |view, _| {
            assert_eq!(view.picked().unwrap().target.name(), "Ultra");
            assert_eq!(view.title(), "Flash — Ultra");
        });
        let button = cx.debug_bounds("flash-start").unwrap();
        cx.simulate_click(
            button.origin + gpui::point(gpui::px(12.), gpui::px(12.)),
            gpui::Modifiers::default(),
        );
        cx.run_until_parked();
        cx.update(|window, cx| {
            let dialog = view.read(cx).confirm.as_ref().unwrap().0.clone();
            let focus = dialog.read(cx).focus_handle(cx);
            assert!(focus.is_focused(window), "the keys go to the question");
        });
        view.update(cx, |view, cx| {
            assert!(view.confirm.is_some());
            assert_eq!(view.state().0, "confirm");
            // Another drive than the one asked about: the question goes.
            let Some(Ok(found)) = view.found.clone() else {
                panic!()
            };
            let mut other = found.clone();
            other.drives[0].target.drive.serial = "another stick".into();
            view.listed(Ok(other), cx);
            assert!(view.confirm.is_none() && view.drive.is_none());
            view.start(cx);
            assert!(matches!(view.stage, Stage::Pick));
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(view.read(cx).confirm.is_none());
            assert!(view.read(cx).focus.is_focused(window), "and come back");
        });
    }

    #[gpui::test]
    fn flash_to_asks_at_once_about_the_volumes_drive(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let start = Start {
            image: Some(image(folder.path())),
            drive: Some("disk4s1".into()),
        };
        let (view, cx) = open(start, cx);
        view.update(cx, |view, cx| {
            let photos = format!("Photos ({})", format_size(28 * GB));
            assert_eq!(view.picked().unwrap().contents(), photos);
            assert!(view.confirm.take().is_some());
            // Closed: it doesn't come back by itself.
            view.look(cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(view.confirm.is_none()));
    }

    #[gpui::test]
    fn another_drive_can_be_written_meanwhile(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let path = image(folder.path());
        let start = Start {
            image: Some(path.clone()),
            drive: None,
        };
        let (view, cx) = open(start, cx);
        let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let heard = asked.clone();
        cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event, _| {
                if let FlashEvent::OneMore(image) = event {
                    heard.borrow_mut().push(image.clone());
                }
            })
            .detach()
        });
        view.update(cx, |view, cx| {
            view.stage = Stage::Working {
                control: JobControl::default(),
                progress: Progress {
                    phase: Phase::Writing,
                    done: 0,
                    total: None,
                },
                meter: Meter::default(),
                wrote: None,
            };
            view.changed(cx);
        });
        cx.run_until_parked();
        let button = cx.debug_bounds("flash-one-more").unwrap().center();
        cx.simulate_click(button, Default::default());
        assert_eq!(*asked.borrow(), [path]);
        view.read_with(cx, |view, _| {
            assert!(matches!(view.stage, Stage::Working { .. }))
        });
    }

    #[gpui::test]
    fn the_image_is_checked_against_the_sums_beside_it(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let path = image(folder.path());
        let sum = xx_image::sums::sha256_file(&path, &AtomicBool::new(false), &|_| {})
            .unwrap()
            .unwrap();
        let sums = folder.path().join("SHA256SUMS");
        std::fs::write(&sums, format!("{sum}  test.img\n")).unwrap();
        let start = Start {
            image: Some(path.clone()),
            drive: Some("disk4".into()),
        };
        let (view, cx) = open(start, cx);
        view.update(cx, |view, cx| {
            assert_eq!(view.sum, Sum::Matches(None));
            assert!(view.confirm.is_some(), "asked once the sum was known");
            std::fs::write(&sums, format!("{}  test.img\n", "0".repeat(64))).unwrap();
            view.choose(path, cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            assert_eq!(view.sum, Sum::Differs);
            // One pasted takes its place, and clearing the field drops it.
            view.typed_sum(&sum.to_uppercase(), cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            assert_eq!(view.sum, Sum::Matches(None));
            view.typed_sum("", cx);
            assert_eq!(view.sum, Sum::None);
        });
    }
}

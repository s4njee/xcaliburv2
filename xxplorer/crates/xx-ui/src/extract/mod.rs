//! The Extract dialog (plan-extract §4): a modal with the destination, a progress bar with
//! rate and time left, a verbose black console, and Pause / Run in Background / Cancel. It
//! drains the job's event channel once per frame; the worker writes the full log file.

pub mod console;
pub mod options;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::scale::px;
use gpui::{
    AppContext, ClipboardItem, Context, Entity, EventEmitter, FontWeight, IntoElement,
    ParentElement, Render, SharedString, Styled, Subscription, Task, Window, div, prelude::*,
};
use mkit::button::{Button, Variant};
use mkit::checkbox::{ChangeRequested, Checkbox};
use mkit::progress::Progress as Bar;
use mkit::text_field::TextField;
use xx_core::format_size;
use xx_ops::JobControl;
use xx_ops::archive::{MemberOutcome, Progress};

use crate::theme::palette;
use console::{Console, Line, Tag};

/// What the dialog is for.
#[derive(Clone, Debug)]
pub enum Purpose {
    /// Extraction into the folder of `output` (the requested output path).
    Extract {
        output: PathBuf,
        /// The contents go into that folder with the files there, not under a name of their own.
        into: bool,
    },
    /// Test Archive: nothing written.
    Test,
}

#[derive(Clone, Debug, PartialEq)]
enum State {
    Running,
    Done { warnings: usize, errors: usize },
    Failed(String),
    Cancelled,
}

/// What the dialog asks its host (the shell) to do.
#[derive(Clone, Debug)]
pub enum DialogEvent {
    /// Hide it (Close, or Run in Background while running).
    Close,
    /// Show the output in the file view, selected.
    Reveal(PathBuf),
    /// Show this folder, which the contents went into.
    Open(PathBuf),
    /// Run the same job again (after a failure), with this password if one was asked for.
    Retry(Option<Vec<u8>>),
}

/// Turn a job event into a console line (shared with the log file writer).
pub fn line_for(event: &Progress) -> Option<Line> {
    let line = |tag, text: String, size: Option<String>| Line {
        tag,
        text: text.into(),
        size: size.map(Into::into),
    };
    Some(match event {
        Progress::Opened {
            format,
            filters,
            backend,
        } => {
            let mut f = format.clone();
            for filter in filters {
                f.push_str(" + ");
                f.push_str(filter);
            }
            line(
                Tag::Info,
                format!("xxplorer extract · {backend} · {f}"),
                None,
            )
        }
        Progress::Planning { .. }
        | Progress::Transferring { .. }
        | Progress::Reading { .. }
        | Progress::Waiting => return None,
        Progress::Member {
            path,
            size,
            outcome,
        } => {
            let p = path.to_string_lossy().into_owned();
            match outcome {
                MemberOutcome::Written => line(Tag::Ok, p, (*size > 0).then(|| format_size(*size))),
                MemberOutcome::Skipped(why) => line(Tag::Skip, format!("{p}: {why}"), None),
                MemberOutcome::Warning(why) => line(Tag::Warn, format!("{p}: {why}"), None),
                MemberOutcome::Failed(why) => line(Tag::Error, format!("{p}: {why}"), None),
            }
        }
        Progress::Note(text) => {
            if let Some(rest) = text.strip_prefix("error: ") {
                line(Tag::Error, rest.to_owned(), None)
            } else if let Some(rest) = text.strip_prefix("warning: ") {
                line(Tag::Warn, rest.to_owned(), None)
            } else if let Some(rest) = text.strip_prefix("tool: ") {
                line(Tag::Tool, rest.to_owned(), None)
            } else {
                line(Tag::Info, text.clone(), None)
            }
        }
        Progress::Publishing => line(Tag::Info, "publishing".into(), None),
        Progress::NeedsPassword { .. } => return None,
        Progress::Published { name } => line(
            Tag::Info,
            format!("published as “{}”", name.to_string_lossy()),
            None,
        ),
    })
}

/// Where a job's full log goes: `~/.local/state/xxplorer/logs/extract-<time>-<name>.log`.
pub fn log_path(archive: &Path) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let name = archive
        .file_name()
        .map(|n| n.to_string_lossy().replace(['/', '\n'], "_"))
        .unwrap_or_default();
    xx_desktop::xdg::state_home()
        .join("xxplorer/logs")
        .join(format!("extract-{stamp}-{name}.log"))
}

/// Appends events to the log file, on the worker thread.
pub struct LogWriter(Option<std::io::BufWriter<std::fs::File>>);

impl LogWriter {
    pub fn open(path: Option<&Path>) -> Self {
        Self(path.and_then(|p| {
            std::fs::create_dir_all(p.parent()?).ok()?;
            std::fs::File::create(p).ok().map(std::io::BufWriter::new)
        }))
    }

    pub fn write(&mut self, event: &Progress) {
        if let (Some(w), Some(line)) = (self.0.as_mut(), line_for(event)) {
            let _ = writeln!(w, "{}", line.plain());
        }
    }
}

impl Drop for LogWriter {
    fn drop(&mut self) {
        if let Some(w) = self.0.as_mut() {
            let _ = w.flush();
        }
    }
}

pub struct ExtractDialog {
    title: SharedString,
    purpose: Purpose,
    console: Entity<Console>,
    state: State,
    control: Option<JobControl>,
    paused: bool,
    log: PathBuf,
    /// Progress 0–100, `None` while waiting.
    percent: Option<f32>,
    figures: String,
    current: String,
    items: u64,
    bytes: u64,
    started: Instant,
    rate: f64,
    last_sample: Option<(Instant, u64)>,
    remaining: Option<f64>,
    published: Option<PathBuf>,
    warnings: usize,
    errors: usize,
    close_when_done: Entity<Checkbox>,
    /// Shown when the job stopped for a password (`wrong` one, or none).
    password: Option<(Entity<TextField>, bool)>,
    /// Focus the password field on the next frame (it was just shown).
    focus_password: bool,
    /// Show the output in the file view when the job finishes cleanly (Extract To…'s "Open
    /// the destination when done").
    reveal_when_done: bool,
    /// `[archives] console = "summary"`: no line per written member or tool output (the log
    /// file still has them).
    summary: bool,
    _subs: Vec<Subscription>,
    _drain: Task<()>,
}

impl EventEmitter<DialogEvent> for ExtractDialog {}

/// Remember "Close when done" (`[archives] close_when_done`).
pub(crate) fn set_close_when_done(on: bool, cx: &mut gpui::App) {
    let mut prefs = crate::settings::archives(cx);
    if prefs.close_when_done != on {
        prefs.close_when_done = on;
        crate::settings::set_archives(prefs, cx).detach();
    }
}

/// How to read archives, from the `[archives]` settings: damaged members, the external tools
/// and the zip filename encoding.
pub fn read_options(cx: &gpui::App) -> xx_ops::archive::ReadOptions {
    let prefs = crate::settings::archives(cx);
    xx_ops::archive::ReadOptions {
        publish_damaged: prefs.publish_damaged,
        no_external: prefs.external_tools == xx_core::config::ExternalTools::Never,
        zip_charset: prefs.zip_encoding,
        ..xx_ops::archive::ReadOptions::default()
    }
}

impl ExtractDialog {
    pub fn new(
        archive: &Path,
        purpose: Purpose,
        events: async_channel::Receiver<Progress>,
        control: Option<JobControl>,
        log: PathBuf,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = archive
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let title = match purpose {
            Purpose::Extract { .. } => format!("Extracting “{name}”"),
            Purpose::Test => format!("Testing “{name}”"),
        };
        let remembered = crate::settings::archives(cx).close_when_done;
        let close_when_done = cx.new(|_| Checkbox::controlled("Close when done", remembered));
        let subs = vec![
            cx.subscribe(&close_when_done, |_, checkbox, ev: &ChangeRequested, cx| {
                let on = ev.0;
                set_close_when_done(on, cx);
                checkbox.update(cx, |c, cx| c.set_checked(on, cx));
            }),
        ];
        let drain = cx.spawn(async move |this, cx| {
            while let Ok(first) = events.recv().await {
                let mut batch = vec![first];
                while let Ok(more) = events.try_recv() {
                    batch.push(more);
                    if batch.len() >= 4096 {
                        break;
                    }
                }
                if this.update(cx, |d, cx| d.apply_all(batch, cx)).is_err() {
                    return;
                }
                // One batch per frame: a fast job would otherwise keep the channel non-empty
                // and never give the UI thread back (E3 found the window frozen).
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(16))
                    .await;
            }
            let _ = this.update(cx, |d, cx| d.finish(cx));
        });
        Self {
            title: title.into(),
            purpose,
            console: cx.new(|_| Console::new()),
            state: State::Running,
            control,
            paused: false,
            log,
            percent: None,
            figures: "Starting…".into(),
            current: String::new(),
            items: 0,
            bytes: 0,
            started: Instant::now(),
            rate: 0.0,
            last_sample: None,
            remaining: None,
            published: None,
            warnings: 0,
            errors: 0,
            close_when_done,
            password: None,
            focus_password: false,
            reveal_when_done: false,
            summary: crate::settings::archives(cx).console
                == xx_core::config::ConsoleDetail::Summary,
            _subs: subs,
            _drain: drain,
        }
    }

    pub fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn sample(&mut self, done: u64, fraction: Option<f64>) {
        let now = Instant::now();
        if let Some((at, before)) = self.last_sample {
            let dt = now.duration_since(at).as_secs_f64();
            if dt >= 0.25 {
                let inst = done.saturating_sub(before) as f64 / dt;
                self.rate = if self.rate == 0.0 {
                    inst
                } else {
                    0.7 * self.rate + 0.3 * inst
                };
                self.last_sample = Some((now, done));
            }
        } else {
            self.last_sample = Some((now, done));
        }
        self.remaining = match fraction {
            Some(f) if f > 0.0 && self.started.elapsed().as_secs_f64() >= 2.0 => {
                let elapsed = self.started.elapsed().as_secs_f64();
                Some(elapsed * (1.0 - f) / f)
            }
            _ => None,
        };
    }

    fn apply_all(&mut self, batch: Vec<Progress>, cx: &mut Context<Self>) {
        let mut lines = Vec::new();
        for event in batch {
            match &event {
                Progress::Waiting => {
                    self.percent = None;
                    self.figures = "Waiting for another job on this disk".into();
                }
                Progress::Transferring { done, total } => {
                    let f = if *total > 0 {
                        *done as f64 / *total as f64
                    } else {
                        1.0
                    };
                    self.percent = Some((f * 100.0) as f32);
                    self.bytes = *done;
                    self.figures = format!(
                        "{} % · {} of {} · {} items",
                        (f * 100.0) as u32,
                        format_size(*done),
                        format_size(*total),
                        self.items
                    );
                    self.sample(*done, Some(f));
                }
                Progress::Reading {
                    packed,
                    packed_total,
                    unpacked,
                } => {
                    let f = if *packed_total > 0 {
                        (*packed as f64 / *packed_total as f64).min(1.0)
                    } else {
                        1.0
                    };
                    self.percent = Some((f * 100.0) as f32);
                    self.bytes = *unpacked;
                    self.figures = format!(
                        "{} % · {} read of {} · {} written · {} items",
                        (f * 100.0) as u32,
                        format_size(*packed),
                        format_size(*packed_total),
                        format_size(*unpacked),
                        self.items
                    );
                    self.sample(*unpacked, Some(f));
                }
                Progress::Member { path, outcome, .. } => {
                    self.items += 1;
                    self.current = path.to_string_lossy().into_owned();
                    match outcome {
                        MemberOutcome::Warning(_) | MemberOutcome::Skipped(_) => self.warnings += 1,
                        MemberOutcome::Failed(_) => self.errors += 1,
                        MemberOutcome::Written => {}
                    }
                }
                Progress::Note(text) if text.starts_with("error: ") => {
                    self.errors += 1;
                    if self.state == State::Running {
                        self.state = State::Failed(text["error: ".len()..].to_owned());
                    }
                }
                Progress::Note(text) if text.starts_with("warning: ") => self.warnings += 1,
                Progress::NeedsPassword { wrong } => {
                    let field = cx.new(|cx| {
                        TextField::new(cx)
                            .with_label("Password")
                            .with_placeholder("Password")
                            .secure(true)
                    });
                    self.password = Some((field, *wrong));
                    self.focus_password = true;
                }
                Progress::Published { name } => {
                    if let Purpose::Extract { output, into } = &self.purpose
                        && let Some(folder) = output.parent()
                    {
                        self.published = Some(if *into {
                            folder.to_owned()
                        } else {
                            folder.join(name)
                        });
                    }
                }
                _ => {}
            }
            if let Some(l) = line_for(&event)
                && !(self.summary && matches!(l.tag, Tag::Ok | Tag::Tool))
            {
                lines.push(l);
            }
        }
        self.console.update(cx, |c, cx| {
            for l in lines {
                c.push(l);
            }
            c.settle(cx);
        });
        cx.notify();
    }

    /// The job ended (its event channel closed).
    fn finish(&mut self, cx: &mut Context<Self>) {
        let cancelled = self.control.as_ref().is_some_and(JobControl::is_cancelled);
        if self.state == State::Running {
            self.state = if cancelled {
                State::Cancelled
            } else {
                State::Done {
                    warnings: self.warnings,
                    errors: self.errors,
                }
            };
        }
        let elapsed = self.started.elapsed().as_secs_f64();
        let summary = match &self.state {
            State::Done { warnings, errors } => {
                let what = match self.purpose {
                    Purpose::Extract { .. } => "extracted",
                    Purpose::Test => "tested",
                };
                let mut s = format!(
                    "{} {}, {} {what} in {:.1} s",
                    self.items,
                    if self.items == 1 { "item" } else { "items" },
                    format_size(self.bytes),
                    elapsed
                );
                if *warnings > 0 {
                    s.push_str(&format!(" · {warnings} warnings"));
                }
                if *errors > 0 {
                    s.push_str(&format!(" · {errors} damaged"));
                } else if matches!(self.purpose, Purpose::Test) {
                    s.push_str(" · no errors found");
                }
                s
            }
            // The job's own note already said so.
            State::Cancelled => String::new(),
            State::Failed(e) => format!("failed: {e}; nothing was published"),
            State::Running => String::new(),
        };
        self.percent = match self.state {
            State::Done { .. } => Some(100.0),
            _ => self.percent,
        };
        self.console.update(cx, |c, cx| {
            if !summary.is_empty() {
                c.push(Line {
                    tag: if matches!(self.state, State::Done { errors: 0, .. }) {
                        Tag::Info
                    } else {
                        Tag::Error
                    },
                    text: summary.into(),
                    size: None,
                });
            }
            c.settle(cx);
            if !matches!(self.state, State::Done { .. })
                && let Some(ix) = c.first_error()
            {
                c.show(ix, cx);
            }
        });
        let clean = matches!(
            self.state,
            State::Done {
                warnings: 0,
                errors: 0
            }
        );
        if matches!(self.state, State::Done { .. })
            && self.reveal_when_done
            && let Some(out) = self.published.clone()
        {
            cx.emit(self.show(out));
        } else if clean && self.close_when_done.read(cx).is_checked() {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                let _ = this.update(cx, |_, cx| cx.emit(DialogEvent::Close));
            })
            .detach();
        }
        cx.notify();
    }

    /// How to show `output`.
    fn show(&self, output: PathBuf) -> DialogEvent {
        match self.purpose {
            Purpose::Extract { into: true, .. } => DialogEvent::Open(output),
            _ => DialogEvent::Reveal(output),
        }
    }

    pub fn reveal_when_done(&mut self, on: bool) {
        self.reveal_when_done = on;
    }

    /// Run again with the password typed in the prompt.
    fn retry_with_password(&mut self, cx: &mut Context<Self>) {
        let Some((field, _)) = &self.password else {
            return;
        };
        let password = field.read(cx).text().as_bytes().to_vec();
        if password.is_empty() {
            return;
        }
        cx.emit(DialogEvent::Retry(Some(password)));
    }

    /// The password field, to focus when the prompt appears.
    pub fn password_field(&self) -> Option<Entity<TextField>> {
        self.password.as_ref().map(|(f, _)| f.clone())
    }

    fn running(&self) -> bool {
        self.state == State::Running
    }
}

impl Render for ExtractDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let this = cx.weak_entity();
        if self.focus_password
            && let Some((field, _)) = &self.password
        {
            self.focus_password = false;
            let handle = gpui::Focusable::focus_handle(field.read(cx), cx);
            window.focus(&handle, cx);
        }
        let destination = match &self.purpose {
            Purpose::Extract { output, .. } => Some(
                self.published
                    .clone()
                    .unwrap_or_else(|| output.parent().map(Path::to_path_buf).unwrap_or_default()),
            ),
            Purpose::Test => None,
        };
        let rate = if self.rate > 0.0 && self.running() {
            let mut s = format!("{}/s", format_size(self.rate as u64));
            if let Some(r) = self.remaining {
                s.push_str(&format!(" · about {} left", human_secs(r)));
            }
            s
        } else {
            String::new()
        };
        let bar = match self.percent {
            Some(v) => Bar::new("Extraction progress", v),
            None => Bar::new("Extraction progress", 0.0).indeterminate(),
        };
        let mut buttons = div().flex().items_center().gap(px(8.));
        let button =
            |label: &'static str,
             id: usize,
             variant: Variant,
             act: fn(&mut ExtractDialog, &mut Context<ExtractDialog>)| {
                let this = this.clone();
                Button::new(label)
                    .id(id)
                    .variant(variant)
                    .on_activate(move |_, cx| {
                        let _ = this.update(cx, act);
                    })
            };
        buttons = buttons.child(button("Copy log", 10, Variant::Ghost, |d, cx| {
            let text = d.console.read(cx).text();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }));
        buttons = buttons.child(button("Open log", 11, Variant::Ghost, |d, cx| {
            if let Ok(url) = url::Url::from_file_path(&d.log) {
                cx.open_url(url.as_str());
            }
        }));
        if self.running() {
            buttons = buttons
                .child(button(
                    if self.paused { "Resume" } else { "Pause" },
                    12,
                    Variant::Outline,
                    |d, cx| {
                        if let Some(c) = &d.control {
                            if d.paused {
                                c.resume();
                            } else {
                                c.pause();
                            }
                            d.paused = !d.paused;
                            cx.notify();
                        }
                    },
                ))
                .child(button(
                    "Run in Background",
                    13,
                    Variant::Outline,
                    |_, cx| cx.emit(DialogEvent::Close),
                ))
                .child(button("Cancel", 14, Variant::Outline, |d, cx| {
                    if let Some(c) = &d.control {
                        c.resume();
                        c.cancel();
                    }
                    cx.notify();
                }));
        } else {
            if self.password.is_some() {
                buttons = buttons.child(button("Extract", 15, Variant::Default, |d, cx| {
                    d.retry_with_password(cx)
                }));
            } else if matches!(self.state, State::Failed(_)) {
                buttons = buttons.child(button("Retry", 15, Variant::Outline, |_, cx| {
                    cx.emit(DialogEvent::Retry(None))
                }));
            }
            buttons = buttons.child(button("Close", 16, Variant::Outline, |_, cx| {
                cx.emit(DialogEvent::Close)
            }));
            if let Some(out) = self.published.clone() {
                let this = this.clone();
                buttons = buttons.child(Button::new("Show in Folder").id(17).on_activate(
                    move |_, cx| {
                        let out = out.clone();
                        let _ = this.update(cx, |this, cx| cx.emit(this.show(out)));
                    },
                ));
            }
        }
        div()
            .w(px(720.))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .text_color(p.text)
            .when_some(destination, |d, dest| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_size(px(14.))
                        .child(div().w(px(24.)).text_color(p.text_muted).child("To"))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(dest.to_string_lossy().into_owned()),
                        ),
                )
            })
            .child(bar)
            .child(
                div()
                    .flex()
                    .justify_between()
                    .gap(px(8.))
                    .text_size(px(12.))
                    .text_color(p.text_muted)
                    .child(self.figures.clone())
                    .child(rate),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(p.text_muted)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(if self.running() {
                        self.current.clone()
                    } else {
                        String::new()
                    }),
            )
            .when_some(self.password.clone(), |d, (field, wrong)| {
                let this = this.clone();
                d.child(
                    div()
                        .id("extract-password")
                        .key_context(crate::shell::FORM_CONTEXT)
                        .on_action(move |_: &crate::shell::AcceptFileOperation, _, cx| {
                            let _ = this.update(cx, |d, cx| d.retry_with_password(cx));
                        })
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(14.))
                                .text_color(if wrong { p.danger } else { p.text })
                                .child(if wrong {
                                    "That password is wrong. Try again:"
                                } else {
                                    "This archive is encrypted. Enter its password:"
                                }),
                        )
                        .child(field),
                )
            })
            .child(self.console.clone())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(14.))
                    .child(self.close_when_done.clone())
                    .child(div().flex_1())
                    .child(buttons),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(p.text_muted)
                    .child(match &self.state {
                        State::Running if self.paused => "Paused".to_owned(),
                        State::Running => String::new(),
                        State::Done { .. } => "Done".to_owned(),
                        State::Failed(e) => format!("Failed: {e}"),
                        State::Cancelled => "Cancelled".to_owned(),
                    }),
            )
    }
}

fn human_secs(s: f64) -> String {
    let s = s.round() as u64;
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} min {} s", s / 60, s % 60)
    } else {
        format!("{} h {} min", s / 3600, (s % 3600) / 60)
    }
}

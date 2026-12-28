//! Jobs and how far one is (GUI-4), as in design/JobProgress.dc.html.

use crate::assets::Icon;
use crate::bb::{self, Button, Progress, ProgressStyle, Rate, Tone};
use crate::keys;
use crate::overview::{fraction, heading, page, route, state, table_head};
use crate::say;
use crate::theme::Palette;
use crate::window::{MainWindow, empty, row};
use blackbird::scale::px;
use gpui::{
    AnyElement, Context, Div, FontWeight, MouseButton, Role, SharedString, div, prelude::*, size,
};
use jiff::{Timestamp, tz::TimeZone};
use xb_proto::{Job, Level, State};

/// The job whose view is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Shown {
    pub job: u64,
    /// Leave out what is not a warning.
    pub warnings: bool,
}

fn kind(job: &Job) -> &'static str {
    match job.kind.as_str() {
        "backup" => "Backup",
        "restore" => "Restore",
        "dump" => "Archive",
        "check" => "Check",
        "drill" => "Restore drill",
        "prune" => "Prune",
        "retain" => "Retention",
        "import_tar" => "Import",
        "repair" => "Repair",
        "rewrite" => "Rewrite",
        "replicate" => "Replication",
        _ => "Job",
    }
}

fn took(job: &Job, now: Timestamp) -> String {
    let Some(start) = say::parse(&job.started) else {
        return String::new();
    };
    let end = job.finished.as_deref().and_then(say::parse);
    say::time(say::age(start, end.unwrap_or(now)))
}

/// What there is to say about it in the list.
fn outcome(job: &Job) -> String {
    let progress = &job.progress;
    match (&job.error, job.state) {
        (Some(error), _) => error.lines().next().unwrap_or_default().into(),
        (None, State::Queued) => "Waits for another job".into(),
        (None, State::Running) => match fraction(job) {
            Some(part) => format!("{:.0}%", part * 100.),
            None => progress.phase.as_deref().map_or_else(String::new, phase),
        },
        _ if job.failed > 0 => format!("{} failed", say::count(job.failed)),
        _ if let Some(drill) = &job.drill => {
            let mut text = format!("{} files came back", say::count(drill.files));
            if let Some(millis) = drill.estimate_millis {
                let time = say::time(std::time::Duration::from_millis(millis));
                text.push_str(&format!(", all would take {time}"));
            }
            text
        }
        _ if job.kind == "backup" => format!(
            "{} files, {} new",
            say::count(progress.entries),
            say::size(progress.uploaded)
        ),
        _ => String::new(),
    }
}

/// `finishing_extraction` as words.
fn phase(name: &str) -> String {
    match name {
        "compressing" => "Read, compress and store".into(),
        "finalizing_archive" => "Write the snapshot".into(),
        name => say::capital(&name.replace(['_', '-'], " ")),
    }
}

/// The phases of a kind of job in their order, as the engine names them.
fn phases(job: &Job) -> &'static [&'static str] {
    match job.kind.as_str() {
        "backup" => &["scanning", "compressing", "finalizing_archive"],
        "restore" => &[
            "scanning",
            "extracting",
            "finishing_extraction",
            "verifying",
        ],
        "dump" => &["scanning", "extracting"],
        "check" => &["reading", "verifying"],
        _ => &[],
    }
}

/// The seconds that are left, when the scan is over and there is a pace.
fn left(job: &Job, now: Timestamp) -> Option<std::time::Duration> {
    let part = fraction(job)?;
    let age = say::age(say::parse(&job.started)?, now);
    // It says nothing before, and the first files are often unchanged. After
    // the last file its parts still have to be stored.
    if !(0.02..1.).contains(&part)
        || age.as_secs() < 5
        || job.progress.phase.as_deref() == Some("scanning")
    {
        return None;
    }
    Some(age.mul_f32((1. - part) / part))
}

fn cells(cells: Vec<AnyElement>) -> Div {
    let widths = [90., 200., 120., 70., 140., 0.];
    row()
        .h(px(30.))
        .gap(px(10.))
        .px(px(14.))
        .children(cells.into_iter().zip(widths).map(|(cell, width)| {
            let cell = div().min_w_0().truncate().child(cell);
            if width == 0. {
                cell.flex_1()
            } else {
                cell.flex_none().w(px(width))
            }
        }))
}

impl MainWindow {
    pub(crate) fn show_job(&mut self, job: u64, cx: &mut Context<Self>) {
        // It would be behind the editor.
        if self.editor.is_some() {
            return;
        }
        self.shown = Some(Shown {
            job,
            warnings: false,
        });
        self.refocus = true;
        cx.notify();
    }

    pub(crate) fn job_line(
        &self,
        list: &'static str,
        job: &Job,
        now: Timestamp,
        p: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = job.id;
        let (dot, word) = state(job);
        let time = say::parse(&job.started).map(|time| say::moment(time, now));
        let text = |text: String, color| {
            let line = div().truncate().text_color(color).child(text);
            line.into_any_element()
        };
        let failed = matches!(job.state, State::Failed);
        let line = cells(vec![
            text(kind(job).into(), p.text_secondary),
            text(route(job), p.text_primary),
            text(time.unwrap_or_default(), p.text_muted),
            text(took(job, now), p.text_muted),
            row()
                .gap(px(6.))
                .child(bb::status_dot(format!("{list}-dot-{id}"), word, dot, p))
                .child(word)
                .into_any_element(),
            text(
                outcome(job),
                if failed { p.error_text } else { p.text_muted },
            ),
        ])
        .id((list, id as usize))
        .debug_selector(move || format!("{list}-{id}"))
        .role(Role::Button)
        .aria_label(format!("{} {}, {word}", kind(job), route(job)))
        .border_t_1()
        .border_color(p.border_row)
        .hover(|d| d.bg(crate::theme::hover()));
        let act = Self::act(cx, move |this, _, cx| this.show_job(id, cx));
        bb::activate(line, p, act)
    }

    pub(crate) fn jobs(&self, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let now = Timestamp::now();
        let active: Vec<&Job> = model.active().collect();
        if active.is_empty() && model.history.is_empty() {
            let text = "Backups, restores and checks appear here.";
            return empty(Icon::Jobs, "No jobs yet", Some(text.into()), p).into_any_element();
        }
        let head = ["Job", "What", "Started", "Took", "State", "Result"];
        let table = |list, jobs: &mut dyn Iterator<Item = &Job>| {
            let jobs = jobs.map(|job| self.job_line(list, job, now, p, cx));
            div()
                .flex_none()
                .border_1()
                .border_color(p.border_default)
                .rounded(px(p.radius_card))
                .overflow_hidden()
                .child(cells(table_head(&head, p)).bg(p.bg_chrome))
                .children(jobs.collect::<Vec<_>>())
        };
        let title = |text: &'static str| {
            div()
                .flex_none()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.text_primary)
                .child(text)
        };
        let running = model.running().count();
        let text = format!("{running} running, {} waiting", active.len() - running);
        page("jobs")
            .child(heading("Jobs", text, p).flex_none())
            .when(!active.is_empty(), |d| {
                let mut jobs = active.iter().copied();
                d.child(title("Now")).child(table("active", &mut jobs))
            })
            .when(!model.history.is_empty(), |d| {
                // The page is not virtual, and more than this nobody reads here.
                let mut jobs = model.history.iter().take(100);
                d.child(title("Ended")).child(table("ended", &mut jobs))
            })
            .into_any_element()
    }

    pub(crate) fn job_dialog(&self, p: Palette, cx: &Context<Self>) -> Option<impl IntoElement> {
        let shown = self.shown?;
        let model = self.model.read(cx);
        let job = model.job(shown.job)?;
        let now = Timestamp::now();
        let id = job.id;
        let over = job.state.is_over();
        let cancelling = model.cancelling.contains(&id);
        let (dot, word) = state(job);
        let word = if cancelling { "Stopping" } else { word };
        let started = say::parse(&job.started).map(|time| say::moment(time, now));
        let close = || {
            Self::act(cx, |this, _, cx| {
                this.shown = None;
                this.refocus = true;
                cx.notify();
            })
        };
        let head = row()
            .flex_none()
            .h(px(42.))
            .gap(px(10.))
            .pl(px(14.))
            .pr(px(8.))
            .bg(p.bg_toolbar)
            .border_b_1()
            .border_color(p.border_default)
            .child(bb::status_dot("job-dot", word, dot, p))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text_primary)
                    .child(format!("{} {}", kind(job), route(job))),
            )
            .child(
                div()
                    .text_color(p.text_dim)
                    .child(format!("{word} · started {}", started.unwrap_or_default())),
            )
            .child(div().flex_1())
            .child(blackbird::widgets::window_control(
                "close-job",
                "Close",
                "close",
                p,
                close(),
            ));
        let can_cancel = !over && !cancelling;
        let cancel = bb::button(
            "cancel-job",
            if cancelling { "Stopping…" } else { "Cancel" },
            if can_cancel {
                Button::Danger
            } else {
                Button::Disabled
            },
            true,
            p,
        );
        let cancel = if can_cancel {
            let act = Self::act(cx, move |this, _, cx| {
                this.model.update(cx, |model, cx| model.cancel(id, cx));
            });
            bb::activate(cancel, p, act).into_any_element()
        } else {
            cancel.into_any_element()
        };
        let hint = match job.kind.as_str() {
            "backup" if !over => "A backup that is cancelled goes on from its checkpoint next time",
            _ => "",
        };
        let foot = row()
            .flex_none()
            .h(px(56.))
            .gap(px(8.))
            .px(px(16.))
            .bg(p.bg_chrome)
            .border_t_1()
            .border_color(p.border_default)
            .child(div().flex_1().min_w_0().text_color(p.text_dim).child(hint))
            .when(!over, |d| d.child(cancel))
            .child(bb::activate(
                bb::button(
                    "background-job",
                    if over { "Close" } else { "Run in background" },
                    Button::Primary,
                    true,
                    p,
                ),
                p,
                close(),
            ));
        let dialog = div()
            .id("job")
            .debug_selector(|| "job".into())
            .role(Role::Dialog)
            .aria_label(format!("{} {}", kind(job), route(job)))
            .occlude()
            .flex()
            .flex_col()
            .w(px(820.))
            .h(px(640.))
            .max_w_full()
            .max_h_full()
            .bg(p.bg_app)
            .border_1()
            .border_color(p.border_window)
            .rounded(px(p.radius_panel))
            .overflow_hidden()
            .child(head)
            .child(self.job_body(job, now, p, cx))
            .child(foot);
        Some(
            div()
                .id("scrim")
                .track_focus(&self.dialog)
                .occlude()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .p(px(24.))
                .bg(gpui::rgba(0x0000_0099))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.shown = None;
                        this.refocus = true;
                        cx.notify();
                    }),
                )
                .child(dialog),
        )
    }

    fn job_body(&self, job: &Job, now: Timestamp, p: Palette, cx: &Context<Self>) -> Div {
        let model = self.model.read(cx);
        let progress = &job.progress;
        let backup = job.kind == "backup";
        let running = job.state == State::Running;
        let label = |text: &'static str| {
            div()
                .text_size(px(11.))
                .text_color(p.text_dim)
                .child(text.to_uppercase())
        };
        let known = phases(job);
        let at = known
            .iter()
            .position(|name| Some(*name) == progress.phase.as_deref());
        let chips = known.iter().enumerate().map(|(index, name)| {
            let done = job.state == State::Succeeded || at.is_some_and(|at| index < at);
            let (mark, tone) = match () {
                () if done => ("✓ ", Tone::Default),
                () if running && at == Some(index) => ("▸ ", Tone::Accent),
                () => ("", Tone::Skip),
            };
            bb::chip(
                format!("phase-{name}"),
                format!("{mark}{}", phase(name)),
                tone,
                true,
                p,
            )
        });
        let part = match job.state {
            State::Succeeded => Some(1.),
            _ => fraction(job),
        };
        let text = match (part, progress.total_bytes) {
            (Some(part), 1..) => format!(
                "{:.0}% · {} of {}",
                part * 100.,
                say::size(progress.read),
                say::size(progress.total_bytes)
            ),
            (Some(part), _) => format!("{:.0}%", part * 100.),
            (None, _) => String::new(),
        };
        let bar = match job.state {
            State::Failed => Progress::Error,
            State::Succeeded | State::Partial => Progress::Complete,
            State::Running => Progress::Active,
            _ => Progress::Stopped,
        };
        let style = ProgressStyle {
            thin: false,
            show_text: !text.is_empty(),
        };
        let rate = model.rates.get(&job.id);
        let storing = running && part == Some(1.);
        let side = if running {
            let left = left(job, now).map(|left| format!("{} left", say::time(left)));
            let rate = rate.map(|rate| format!("▲ {}/s", say::size(rate.now() as u64)));
            row()
                .gap(px(12.))
                .children(rate.map(|rate| div().text_color(p.rate_up).child(rate)))
                .children(left)
                .when(storing, |d| d.child("Storing the last parts"))
        } else {
            row().child(took(job, now))
        };
        let share = |bytes: u64| {
            let of = progress.read.max(1) as f64;
            format!("{:.0}%", 100. * bytes as f64 / of)
        };
        let card = |id: &'static str, label: &'static str, value: String, text: String, rate| {
            let card = bb::stat_card(id, label, value, text, rate, p);
            div().flex_1().min_w_0().overflow_hidden().child(card)
        };
        let cards = [
            card(
                "job-files",
                "Files done",
                say::count(progress.entries),
                format!("of {}", say::count(progress.total_files)),
                Rate::Neutral,
            ),
            card(
                "job-new",
                if backup { "New data" } else { "Written" },
                say::size(progress.written),
                format!("of {} read", say::size(progress.read)),
                Rate::Neutral,
            ),
            card(
                "job-saved",
                "Stored already",
                share(progress.saved),
                say::size(progress.saved),
                Rate::Neutral,
            ),
            card(
                "job-stored",
                "Uploaded",
                say::size(progress.uploaded),
                say::things(progress.parts as usize, "part", "parts"),
                Rate::Up,
            ),
        ];
        let samples = rate.map(crate::link::Rate::samples).unwrap_or_default();
        let current = progress.current.clone().unwrap_or_else(|| "—".into());
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap(px(12.))
            .px(px(20.))
            .py(px(16.))
            .when(!known.is_empty(), |d| {
                d.child(row().flex_none().flex_wrap().gap(px(6.)).children(chips))
            })
            .child(
                row()
                    .flex_none()
                    .gap(px(12.))
                    .child(div().flex_1().child(bb::progress_with(
                        "job-progress",
                        "How far the job is",
                        part.unwrap_or(0.),
                        bar,
                        style,
                        text,
                        p,
                    )))
                    .child(side),
            )
            .children(job.error.clone().map(|error| {
                div()
                    .id("job-error")
                    .role(Role::Alert)
                    .flex_none()
                    .max_h(px(90.))
                    .overflow_y_scroll()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(p.radius_card))
                    .bg(p.error_tint)
                    .text_color(p.error_text)
                    .child(error)
            }))
            .when(backup, |d| {
                d.child(div().flex().flex_none().gap(px(10.)).children(cards))
            })
            .when(running, |d| {
                let plot = size(258., 64.);
                let spark = bb::sparkline("job-rate", "Upload rate", &[], &samples, plot, p);
                d.child(
                    div()
                        .flex()
                        .flex_none()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_none()
                                .gap(px(6.))
                                .child(label("Upload · last 5 min"))
                                .child(spark),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(label("Now"))
                                .child(
                                    div()
                                        .font_family(p.mono)
                                        .text_size(px(11.5))
                                        .line_clamp(3)
                                        .text_color(p.text_secondary)
                                        .child(current),
                                ),
                        ),
                )
            })
            .child(self.job_log(job, p, cx))
    }

    fn job_log(&self, job: &Job, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let only = self.shown.is_some_and(|shown| shown.warnings);
        let filter = [("All", false), ("Warnings", true)].map(|(label, warnings)| {
            let chosen = only == warnings;
            let act = Self::act(cx, move |this, _, cx| {
                if let Some(shown) = &mut this.shown {
                    shown.warnings = warnings;
                }
                cx.notify();
            });
            let button = div()
                .id(label)
                .debug_selector(move || format!("log-{label}"))
                .role(Role::Button)
                .aria_label(label)
                .aria_selected(chosen)
                .px(px(6.))
                .rounded(px(p.radius_control))
                .text_size(px(11.))
                .text_color(if chosen { p.text_primary } else { p.text_dim })
                .when(chosen, |d| d.bg(p.bg_control_active))
                .child(label);
            bb::activate(button, p, act)
        });
        let zone = TimeZone::system();
        let lines: Vec<_> = model
            .logs
            .get(&job.id)
            .into_iter()
            .flatten()
            .rev()
            .filter(|line| !only || line.level == Level::Warning)
            .take(200)
            .map(|line| {
                let time = line.time.to_zoned(zone.clone()).strftime("%H:%M:%S");
                let (word, color) = match line.level {
                    Level::Warning => ("warn", p.status_warn),
                    Level::Detail => ("part", p.rate_up_text),
                    Level::Info => ("info", p.text_muted),
                };
                row()
                    .gap(px(10.))
                    .child(div().text_color(p.text_dim).child(time.to_string()))
                    .child(div().w(px(36.)).text_color(color).child(word))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(p.text_secondary)
                            .child(SharedString::from(line.message.clone())),
                    )
            })
            .collect();
        let none = lines.is_empty();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(90.))
            .gap(px(6.))
            .child(
                row()
                    .flex_none()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(11.))
                            .text_color(p.text_dim)
                            .child("LOG · NEWEST FIRST"),
                    )
                    .children(filter),
            )
            .child(
                keys::scroll(
                    div()
                        .id("job-log")
                        .debug_selector(|| "job-log".into())
                        .role(Role::Log)
                        .aria_label("Log")
                        .flex_1()
                        .min_h_0()
                        .px(px(10.))
                        .py(px(8.))
                        .border_1()
                        .border_color(p.border_default)
                        .rounded(px(p.radius_card))
                        .bg(p.bg_panel)
                        .font_family(p.mono)
                        .text_size(px(11.)),
                )
                .stop()
                .children(lines)
                .when(none, |d| {
                    d.child(div().text_color(p.text_dim).child(if job.warnings > 0 {
                        "The log is not kept. The service's own log has the warnings."
                    } else {
                        "Nothing yet. The log has what came while this window was open."
                    }))
                }),
            )
    }
}

//! Downloads (plan-downloads.md, DL-03): the app's one download queue, the toolbar button that
//! shows how it stands, and the panel under the button ([`panel`]).
//!
//! The queue does its work on its own threads. This reads it a few times a second while anything
//! runs, and not at all otherwise.

pub(crate) mod headers;
mod notice;
mod panel;
mod text;

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext, Bounds, Context, Entity, Global, Hsla, InteractiveElement, ParentElement,
    PathBuilder, Pixels, Role, StatefulInteractiveElement, Styled, Window, WindowId, canvas, div,
    point,
};
use xx_core::config::{ClearFinished, DownloadPrefs};
use xx_ops::downloads::{
    Check, DownloadId, DownloadOptions, DownloadQueue, DownloadRow, DownloadState, NewDownload,
};

use crate::scale::px;
use crate::theme::Palette;

pub(crate) use panel::{DownloadPanel, PanelEvent, key_bindings};

/// What the field's menu sets for the links added next (DL-03.7).
#[derive(Clone, Debug, Default)]
struct Batch {
    streams: Option<usize>,
    paused: bool,
    name: Option<OsString>,
    check: Option<Check>,
}

/// The web links in `text`, if it holds nothing else.
pub(crate) fn only_links(text: &str) -> Option<Vec<String>> {
    let whole = |word: &str| {
        xx_ops::downloads::is_url(OsStr::new(word)) && xx_ops::downloads::parse_url(word).is_ok()
    };
    let words: Vec<_> = text.split_whitespace().map(str::to_owned).collect();
    (!words.is_empty() && words.iter().all(|word| whole(word))).then_some(words)
}

/// How often the list is read while something runs.
const TICK: Duration = Duration::from_millis(200);
/// The stretch a speed is measured over.
const SPAN: Duration = Duration::from_secs(4);
const HOUR: Duration = Duration::from_secs(60 * 60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

struct Ui(Entity<Downloads>);
impl Global for Ui {}

pub(crate) struct Downloads {
    queue: Option<DownloadQueue>,
    /// Why there is no queue.
    problem: Option<String>,
    /// While the list is being opened: what to add to it then.
    early: Option<Vec<NewDownload>>,
    rows: Vec<DownloadRow>,
    speeds: HashMap<DownloadId, Speed>,
    /// Something finished or failed since a panel was last open.
    news: bool,
    /// The panels open now, over all windows.
    panels: usize,
    ticking: bool,
    /// Where each window last drew its button, which the panel hangs from.
    anchors: Rc<RefCell<HashMap<WindowId, Bounds<Pixels>>>>,
}

/// Opens the list kept from last time, off the UI thread.
pub(crate) fn init(cx: &mut App) {
    // A second instance beside the first would run the same list twice.
    if std::env::var_os("XXPLORER_MULTI_INSTANCE").is_some() {
        install(Err("Downloads are off in this extra instance.".into()), cx);
        return;
    }
    let downloads = install(Err("The download list is still opening.".into()), cx);
    downloads.update(cx, |this, _| this.early = Some(Vec::new()));
    let database = crate::session::database_path();
    let prefs = crate::settings::downloads(cx);
    let task = cx.background_spawn(async move {
        let queue = DownloadQueue::open(&database, options(&prefs))
            .map_err(|error| format!("The download list can't be opened: {error:#}."))?;
        // Those of the last run, which "on quit" leaves for now so that quitting stays quick.
        if prefs.clear_finished == ClearFinished::Quit
            && let Err(error) = queue.clear_finished(Duration::ZERO)
        {
            tracing::warn!("finished downloads stay listed: {error:#}");
        }
        Ok(queue)
    });
    cx.spawn(async move |cx| {
        let queue = task.await;
        downloads.update(cx, |this, cx| this.opened(queue, cx));
        loop {
            downloads.update(cx, |this, cx| this.clear_old(cx));
            cx.background_executor().timer(HOUR).await;
        }
    })
    .detach();
    cx.on_app_quit(|cx| {
        let queue = view(cx).and_then(|view| view.read(cx).queue.clone());
        cx.background_spawn(async move {
            // GPUI waits a fifth of a second. A download cut off by that continues from its last
            // checkpoint, as after a crash.
            if let Some(queue) = queue {
                queue.close(Duration::from_secs(2));
            }
        })
    })
    .detach();
}

fn options(prefs: &DownloadPrefs) -> DownloadOptions {
    DownloadOptions {
        streams: prefs.streams as usize,
        at_once: prefs.at_once as usize,
        per_server: prefs.per_server as usize,
        speed_limit: (prefs.speed_limit > 0).then(|| u64::from(prefs.speed_limit) * 1000),
        sign_in: Some(headers::sign_in()),
        ..DownloadOptions::default()
    }
}

/// Applies the `[downloads]` settings.
pub(crate) fn settings_changed(cx: &mut App) {
    let Some(downloads) = view(cx) else { return };
    downloads.update(cx, |this, cx| {
        if let Some(queue) = &this.queue {
            queue.set_options(options(&crate::settings::downloads(cx)));
        }
        this.clear_old(cx);
        this.refresh(cx);
    });
    // The toolbar's button.
    cx.refresh_windows();
}

/// How many downloads run, and the part of them that is done, for the Dock (DL-03.9).
pub(crate) fn activity(cx: &App) -> (usize, Option<f64>) {
    let Some(view) = view(cx) else {
        return (0, None);
    };
    let rows = &view.read(cx).rows;
    let part = match badge(rows, false) {
        Badge::Running(percent) if percent > 0 => Some(f64::from(percent) / 100.),
        _ => None,
    };
    (rows.iter().filter(|row| row.is_active()).count(), part)
}

fn install(queue: Result<DownloadQueue, String>, cx: &mut App) -> Entity<Downloads> {
    let downloads = cx.new(|cx| {
        let mut this = Downloads {
            queue: None,
            problem: None,
            early: None,
            rows: Vec::new(),
            speeds: HashMap::new(),
            news: false,
            panels: 0,
            ticking: false,
            anchors: Rc::default(),
        };
        this.opened(queue, cx);
        this
    });
    cx.set_global(Ui(downloads.clone()));
    downloads
}

pub(crate) fn view(cx: &App) -> Option<Entity<Downloads>> {
    cx.try_global::<Ui>().map(|ui| ui.0.clone())
}

/// How many downloads quitting now would stop.
pub(crate) fn running(cx: &App) -> usize {
    view(cx).map_or(0, |view| {
        let rows = &view.read(cx).rows;
        rows.iter().filter(|row| row.is_active()).count()
    })
}

/// What the toolbar button shows.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Badge {
    #[default]
    Idle,
    /// The part done of all that runs, in percent.
    Running(u8),
    /// A dot, until the panel is opened.
    News,
}

fn badge(rows: &[DownloadRow], news: bool) -> Badge {
    let active: Vec<_> = rows.iter().filter(|row| row.is_active()).collect();
    if active.is_empty() {
        return if news { Badge::News } else { Badge::Idle };
    }
    // One whose size isn't known yet can't be counted.
    let (done, total) = active
        .iter()
        .filter_map(|row| Some((row.done, row.total?)))
        .fold((0u128, 0u128), |(done, total), (d, t)| {
            (done + u128::from(d.min(t)), total + u128::from(t))
        });
    Badge::Running((done * 100).checked_div(total).unwrap_or(0) as u8)
}

/// Bytes a second over the last few seconds.
#[derive(Default)]
struct Speed(VecDeque<(Instant, u64)>);

impl Speed {
    fn record(&mut self, now: Instant, done: u64) {
        // Starting again from less isn't a speed.
        if self.0.back().is_some_and(|&(_, last)| done < last) {
            self.0.clear();
        }
        self.0.push_back((now, done));
        while self.0.len() > 2 && now.duration_since(self.0[1].0) >= SPAN {
            self.0.pop_front();
        }
    }

    fn get(&self) -> Option<u64> {
        let (&(from, first), &(to, last)) = self.0.front().zip(self.0.back())?;
        let seconds = to.duration_since(from).as_secs_f64();
        (seconds >= 0.5).then(|| ((last - first) as f64 / seconds) as u64)
    }
}

impl Downloads {
    fn opened(&mut self, queue: Result<DownloadQueue, String>, cx: &mut Context<Self>) {
        let early = self.early.take().unwrap_or_default();
        match queue {
            Ok(queue) => {
                self.problem = None;
                if !early.is_empty()
                    && let Err(error) = queue.add(early)
                {
                    self.problem = Some(format!("{error:#}"));
                }
                self.queue = Some(queue);
            }
            Err(problem) => self.problem = Some(problem),
        }
        self.refresh(cx);
    }

    /// Takes what finished over a day ago off the list, when the settings say so.
    fn clear_old(&mut self, cx: &mut Context<Self>) {
        if crate::settings::downloads(cx).clear_finished == ClearFinished::Day
            && self.queue.is_some()
            && let Err(problem) = self.with(cx, |queue| queue.clear_finished(DAY))
        {
            tracing::warn!("finished downloads stay listed: {problem}");
        }
    }

    pub(crate) fn badge(&self) -> Badge {
        badge(&self.rows, self.news)
    }

    /// The button's tooltip: how many run, and how fast together.
    fn summary(&self) -> String {
        let active = self.rows.iter().filter(|row| row.is_active()).count();
        if active == 0 {
            return "Downloads".into();
        }
        let speed: u64 = self.speeds.values().filter_map(Speed::get).sum();
        let count = if active == 1 {
            "1 download".into()
        } else {
            format!("{active} downloads")
        };
        if speed == 0 {
            count
        } else {
            format!("{count} · {}/s", xx_core::format_size(speed))
        }
    }

    /// Reads the queue, and keeps reading while it changes by itself.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(queue) = &self.queue else {
            cx.notify();
            return;
        };
        let rows = queue.rows();
        let ended =
            |state: &DownloadState| matches!(state, DownloadState::Done | DownloadState::Failed(_));
        let news: Vec<_> = rows
            .iter()
            .filter(|row| {
                ended(&row.state)
                    && self
                        .rows
                        .iter()
                        .any(|old| old.id == row.id && !ended(&old.state))
            })
            .cloned()
            .collect();
        self.news = self.panels == 0 && (self.news || !news.is_empty());
        // While a window is in front the button's dot and the new file's glow say it.
        if !news.is_empty() && cx.active_window().is_none() {
            notice::post(&news, cx);
        }
        let now = Instant::now();
        self.speeds.retain(|id, _| {
            rows.iter()
                .any(|row| row.id == *id && row.state == DownloadState::Downloading)
        });
        for row in &rows {
            if row.state == DownloadState::Downloading {
                self.speeds.entry(row.id).or_default().record(now, row.done);
            }
        }
        self.rows = rows;
        cx.notify();
        // Deferred: the jobs' side reads this entity.
        cx.defer(crate::operations::sync_system);
        if !self.ticking && self.moving() {
            self.ticking = true;
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(TICK).await;
                    let more = this.update(cx, |this, cx| {
                        this.refresh(cx);
                        this.ticking = this.moving();
                        this.ticking
                    });
                    if !more.unwrap_or(false) {
                        return;
                    }
                }
            })
            .detach();
        }
    }

    /// Whether the list can change without anyone doing anything.
    fn moving(&self) -> bool {
        self.rows
            .iter()
            .any(|row| row.is_active() || matches!(row.state, DownloadState::NoSpace { .. }))
    }

    /// Does something with the queue. An error is given back as a sentence.
    fn with<T>(
        &mut self,
        cx: &mut Context<Self>,
        act: impl FnOnce(&DownloadQueue) -> anyhow::Result<T>,
    ) -> Result<T, String> {
        let result = match &self.queue {
            Some(queue) => act(queue).map_err(|error| format!("{error:#}")),
            None => Err(self.problem.clone().unwrap_or_default()),
        };
        self.refresh(cx);
        result
    }

    fn add(
        &mut self,
        links: Vec<url::Url>,
        folder: &Path,
        batch: Batch,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let new = links
            .into_iter()
            .map(|url| NewDownload {
                url,
                folder: folder.to_path_buf(),
                name: batch.name.clone(),
                paused: batch.paused,
                streams: batch.streams,
                check: batch.check.clone(),
            })
            .collect();
        if let Some(early) = &mut self.early {
            early.extend(new);
            return Ok(());
        }
        self.with(cx, |queue| queue.add(new)).map(|_| ())
    }

    fn panel_opened(&mut self, cx: &mut Context<Self>) {
        self.panels += 1;
        self.news = false;
        self.refresh(cx);
    }

    fn panel_closed(&mut self) {
        self.panels = self.panels.saturating_sub(1);
    }

    /// `window` shows no button now, so its panel hangs in the corner.
    pub(crate) fn no_button(&self, window: WindowId) {
        self.anchors.borrow_mut().remove(&window);
    }

    pub(crate) fn anchor(&self, window: WindowId) -> Option<Bounds<Pixels>> {
        self.anchors.borrow().get(&window).copied()
    }
}

/// The toolbar's Downloads button (DL-03.1): `width` wide, `open` while the panel is.
pub(crate) fn button(
    width: f32,
    p: Palette,
    window: &Window,
    cx: &App,
) -> Option<mkit::tooltip::Tooltip> {
    let downloads = view(cx)?;
    let downloads = downloads.read(cx);
    let badge = downloads.badge();
    let anchors = downloads.anchors.clone();
    let id = window.window_handle().window_id();
    let (track, fill) = (p.border, p.text);
    let label = match badge {
        Badge::Idle => "Downloads".to_owned(),
        Badge::Running(percent) => format!("Downloads, {percent} percent done"),
        Badge::News => "Downloads, new since you last looked".to_owned(),
    };
    let hint = crate::keymap::hint(
        &downloads.summary(),
        "ShowDownloads",
        crate::words::pick("Ctrl+Shift+Y", ""),
        cx,
    );
    Some(crate::widgets::tip(
        hint,
        crate::widgets::nav_button("downloads", "download", true, p)
            .debug_selector(|| "downloads-button".into())
            .relative()
            .flex_none()
            .w(px(if p.panels { width - 4. } else { width }))
            .role(Role::Button)
            .aria_label(label)
            .child(
                canvas(
                    move |bounds, _, _| {
                        anchors.borrow_mut().insert(id, bounds);
                    },
                    move |bounds, _, window, _| {
                        if let Badge::Running(percent) = badge {
                            ring(bounds, 100, track, window);
                            ring(bounds, percent, fill, window);
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .children((badge == Badge::News).then(|| {
                div()
                    .absolute()
                    .top(px(5.))
                    .right(px(5.))
                    .size(px(6.))
                    .rounded_full()
                    .bg(p.success)
            }))
            .on_click(|_, window, cx| {
                window.dispatch_action(Box::new(crate::workspace::ShowDownloads), cx);
            }),
    ))
}

/// Draws the first `percent` of a circle round the middle of `bounds`, clockwise from the top.
fn ring(bounds: Bounds<Pixels>, percent: u8, color: Hsla, window: &mut Window) {
    let centre = bounds.center();
    let radius = px(12.);
    let at = |part: f32| {
        let angle = part * std::f32::consts::TAU;
        centre + point(radius * angle.sin(), radius * -angle.cos())
    };
    let part = f32::from(percent.min(100)) / 100.;
    if part <= 0. {
        return;
    }
    let mut path = PathBuilder::stroke(px(1.5));
    path.move_to(at(0.));
    // Two arcs: one can't draw a whole circle, whose ends are the same point.
    let radii = point(radius, radius);
    path.arc_to(radii, px(0.), false, true, at(part / 2.));
    path.arc_to(radii, px(0.), false, true, at(part));
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

/// Where links go when the folder in view can't take files: the one chosen in Settings, or the
/// user's Downloads folder.
pub(crate) fn downloads_folder(prefs: &DownloadPrefs) -> PathBuf {
    if let Some(folder) = &prefs.folder {
        return folder.clone();
    }
    let home = xx_desktop::xdg::home();
    let named = std::fs::read_to_string(xx_desktop::xdg::config_home().join("user-dirs.dirs"))
        .ok()
        .and_then(|dirs| {
            dirs.lines().find_map(|line| {
                let value = line.trim().strip_prefix("XDG_DOWNLOAD_DIR=")?;
                let value = value.trim_matches('"');
                Some(match value.strip_prefix("$HOME/") {
                    Some(rest) => home.join(rest),
                    None => PathBuf::from(value),
                })
            })
        })
        .filter(|path| path.is_absolute());
    named.unwrap_or_else(|| home.join("Downloads"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn row(id: i64, state: DownloadState, done: u64, total: Option<u64>) -> DownloadRow {
        DownloadRow {
            id: DownloadId::for_tests(id),
            url: "https://example.org/file.iso".into(),
            folder: "/tmp".into(),
            name: "file.iso".into(),
            state,
            done,
            total,
            streams: Vec::new(),
            ranges: Some(true),
        }
    }

    #[test]
    fn the_button_adds_up_what_runs() {
        use DownloadState::*;
        assert_eq!(badge(&[], false), Badge::Idle);
        let done = row(1, Done, 10, Some(10));
        assert_eq!(badge(std::slice::from_ref(&done), true), Badge::News);
        let rows = [
            done,
            row(2, Downloading, 30, Some(100)),
            row(3, Waiting, 0, Some(100)),
            row(4, Connecting, 0, None),
            row(5, Paused, 90, Some(100)),
        ];
        assert_eq!(badge(&rows, true), Badge::Running(15));
        assert_eq!(
            badge(&[row(1, Connecting, 0, None)], false),
            Badge::Running(0)
        );
    }

    #[test]
    fn a_speed_is_of_the_last_seconds_and_starts_over_with_the_file() {
        let start = Instant::now();
        let mut speed = Speed::default();
        speed.record(start, 1_000);
        assert_eq!(speed.get(), None);
        for second in 1..=10 {
            speed.record(start + Duration::from_secs(second), 1_000 + second * 100);
        }
        assert_eq!(speed.get(), Some(100));
        for second in 11..=20 {
            speed.record(start + Duration::from_secs(second), 2_000);
        }
        assert_eq!(speed.get(), Some(0), "a stall shows");
        speed.record(start + Duration::from_secs(21), 5);
        assert_eq!(speed.get(), None);
    }
}

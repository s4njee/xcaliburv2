//! What is in the repositories (GUI-5), as in design/Snapshots.dc.html.

use crate::assets::Icon;
use crate::bb::{self, Button, Tone};
use crate::keys::{self, Cursor};
use crate::link::{Connection, Model};
use crate::mount;
use crate::say;
use crate::theme::{self, Palette};
use crate::window::{empty, row};
use blackbird::{scale::px, widgets};
use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, Entity, EventEmitter, FontWeight, KeyDownEvent,
    Render, Role, ScrollStrategy, SharedString, Subscription, Task, Window, div, prelude::*, svg,
    uniform_list,
};
use jiff::{Timestamp, tz::TimeZone};
use mkit::text_field;
use std::collections::BTreeSet;
use std::ops::Range;
use std::time::Duration;
use xb_proto::{
    Call, Change, Changes, EntryKind, FileEntry, Folder, Name, Repository, Snapshot, Version,
    Versions,
};

/// More rows than anybody scrolls through. The filter does not see the rest.
const ROWS: usize = 200_000;
/// While the service still reads old snapshots for the versions of a file.
const AGAIN: Duration = Duration::from_millis(50);

/// Restore these paths of a snapshot, all of which are in one directory.
#[derive(Clone)]
pub(crate) struct Wanted {
    pub repository: String,
    pub snapshot: Snapshot,
    pub folder: Name,
    /// Names in it. Without any it is the whole directory.
    pub items: Vec<Name>,
    /// It is one file.
    pub plain: bool,
    /// As an archive.
    pub archive: bool,
}

impl EventEmitter<Wanted> for Browser {}

/// How much of the timeline there is: the newest snapshot of each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Zoom {
    All,
    Days,
    Weeks,
    Months,
}

impl Zoom {
    const ALL: [Self; 4] = [Self::All, Self::Days, Self::Weeks, Self::Months];

    fn text(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Days => "Days",
            Self::Weeks => "Weeks",
            Self::Months => "Months",
        }
    }

    /// Two snapshots with the same text are in the same period.
    fn period(self, time: Timestamp, zone: &TimeZone) -> String {
        let format = match self {
            Self::All => "%s",
            Self::Days => "%F",
            Self::Weeks => "%G-%V",
            Self::Months => "%Y-%m",
        };
        time.to_zoned(zone.clone()).strftime(format).to_string()
    }
}

/// Which snapshots the timeline has.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Of {
    All,
    Plan(String),
    Host(String),
}

impl Of {
    fn text(&self) -> String {
        match self {
            Self::All => "All".into(),
            Self::Plan(name) | Self::Host(name) => name.clone(),
        }
    }

    fn takes(&self, snapshot: &Snapshot) -> bool {
        match self {
            Self::All => true,
            Self::Plan(name) => snapshot.plan() == Some(name),
            Self::Host(name) => snapshot.host == *name,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Line {
    Day(String),
    /// Its place in the list.
    Snapshot(usize),
}

/// The timeline, the newest first. `kept` stays in it in any zoom.
fn timeline(
    all: &[Snapshot],
    of: &Of,
    zoom: Zoom,
    kept: Option<&str>,
    now: Timestamp,
    zone: &TimeZone,
) -> Vec<Line> {
    let mut lines = Vec::new();
    let (mut last_day, mut last_period) = (String::new(), None);
    let today = now.to_zoned(zone.clone()).date();
    for (index, snapshot) in all.iter().enumerate().filter(|(_, it)| of.takes(it)) {
        let Some(time) = say::parse(&snapshot.time) else {
            continue;
        };
        let period = (
            zoom.period(time, zone),
            snapshot.host.clone(),
            snapshot.paths.clone(),
        );
        let same = zoom != Zoom::All && last_period.as_ref() == Some(&period);
        if same && kept != Some(&snapshot.id) {
            continue;
        }
        last_period = Some(period);
        let date = time.to_zoned(zone.clone());
        let day = match today.duration_until(date.date()).as_hours() / 24 {
            _ if zoom == Zoom::Months || zoom == Zoom::Weeks => date.strftime("%Y").to_string(),
            0 => date.strftime("Today · %a %-d %b").to_string(),
            -1 => date.strftime("Yesterday · %a %-d %b").to_string(),
            _ => date.strftime("%a %-d %b %Y").to_string(),
        };
        if day != last_day {
            lines.push(Line::Day(day.clone()));
            last_day = day;
        }
        lines.push(Line::Snapshot(index));
    }
    lines
}

/// Directories first, then by name.
fn sort(rows: &mut [FileEntry]) {
    rows.sort_by_cached_key(|row| {
        let name = row.name.text().to_lowercase();
        (row.kind != EntryKind::Dir, name, row.name.clone())
    });
}

/// Mark what is different, and add what is gone.
fn mark(rows: &mut Vec<FileEntry>, changes: Changes) {
    let mut changes: std::collections::HashMap<_, _> = changes
        .entries
        .into_iter()
        .map(|entry| (entry.name.clone(), entry))
        .collect();
    for row in rows.iter_mut() {
        if let Some(change) = changes.remove(&row.name) {
            row.change = change.change;
        }
    }
    let gone = changes.into_values();
    rows.extend(gone.filter(|entry| entry.change == Some(Change::Removed)));
    sort(rows);
}

fn mode(entry: &FileEntry) -> String {
    let kind = match entry.kind {
        EntryKind::File => '-',
        EntryKind::Dir => 'd',
        EntryKind::Symlink => 'l',
        EntryKind::Other => '?',
    };
    let mut text = String::from(kind);
    for (index, letter) in "rwxrwxrwx".chars().enumerate() {
        let set = entry.mode & (0o400 >> index) != 0;
        text.push(if set { letter } else { '-' });
    }
    text
}

fn date(nanoseconds: i64) -> String {
    let time = Timestamp::from_nanosecond(nanoseconds.into());
    let time = time.map(|time| time.to_zoned(TimeZone::system()));
    time.map_or_else(|_| "—".into(), |it| it.strftime("%F %H:%M").to_string())
}

/// `9c1e4f0b…44a0c3`
fn digest(entry: &FileEntry) -> String {
    match entry.b3.as_deref() {
        Some(b3) if b3.len() == 64 && b3.is_ascii() => format!("{}…{}", &b3[..8], &b3[58..]),
        _ => "—".into(),
    }
}

fn changed(change: Change) -> (&'static str, Tone) {
    match change {
        Change::Added => ("New", Tone::Accent),
        Change::Removed => ("Deleted", Tone::Error),
        Change::Modified => ("Modified", Tone::Warn),
        Change::Metadata => ("Attributes", Tone::Default),
    }
}

pub(crate) struct Browser {
    model: Entity<Model>,
    repository: Option<String>,
    of: Of,
    zoom: Zoom,
    snapshots: Vec<Snapshot>,
    /// The ID of the one that is open.
    selected: Option<String>,
    folder: Name,
    /// All below the folder that is different, with whole paths.
    deep: bool,
    rows: Vec<FileEntry>,
    /// Those that the filter leaves.
    visible: Vec<usize>,
    /// Whole paths.
    checked: BTreeSet<Name>,
    file: Option<(Name, FileEntry)>,
    versions: Option<Result<Versions, String>>,
    filter: Entity<text_field::TextField>,
    words: String,
    /// What is on its way.
    listing: bool,
    reading: bool,
    /// There is more than the list shows.
    cut: bool,
    problem: Option<String>,
    /// The service has shown other jobs since, and there can be new snapshots.
    last_job: u64,
    mounted: bool,
    /// It is mounted or unmounted now.
    mounting: bool,
    /// The list goes to the open file once it is there.
    aim: bool,
    /// The folder in this one from which somebody came back.
    from: Option<Name>,
    /// In the files, and in the timeline.
    pub(crate) cursor: Cursor,
    pub(crate) moments: Cursor,
    _list: Task<()>,
    _rows: Task<()>,
    _versions: Task<()>,
    _subscriptions: [Subscription; 2],
}

impl Browser {
    pub(crate) fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| {
            text_field::TextField::new(cx)
                .with_label("Filter this list")
                .with_placeholder("Filter this list")
        });
        let subscriptions = [
            cx.observe(&model, |this, _, cx| this.look(cx)),
            cx.subscribe(&filter, |this, _, text, cx| {
                let text_field::InputChanged(text) = text;
                this.words = text.trim().to_lowercase();
                this.sift();
                cx.notify();
            }),
        ];
        let mut browser = Self {
            model,
            repository: None,
            of: Of::All,
            zoom: Zoom::All,
            snapshots: Vec::new(),
            selected: None,
            folder: "/".into(),
            deep: false,
            rows: Vec::new(),
            visible: Vec::new(),
            checked: BTreeSet::new(),
            file: None,
            versions: None,
            filter,
            words: String::new(),
            listing: false,
            reading: false,
            cut: false,
            problem: None,
            last_job: 0,
            mounted: false,
            mounting: false,
            aim: false,
            from: None,
            cursor: Cursor::new(cx),
            moments: Cursor::new(cx),
            _list: Task::ready(()),
            _rows: Task::ready(()),
            _versions: Task::ready(()),
            _subscriptions: subscriptions,
        };
        browser.look(cx);
        browser
    }

    /// The repositories and jobs can be others now.
    fn look(&mut self, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let names: Vec<_> = model
            .repositories
            .iter()
            .map(|it| it.name.clone())
            .collect();
        let known = |name: &String| names.contains(name);
        let backups = model.history.iter().filter(|job| {
            job.snapshot.is_some() && Some(&job.repository) == self.repository.as_ref()
        });
        let newest = backups.map(|job| job.id).max().unwrap_or(0);
        if !self.repository.as_ref().is_some_and(known) {
            if let Some(name) = names.into_iter().next() {
                self.open(name, cx);
            }
        } else if newest > self.last_job {
            self.last_job = newest;
            self.list(cx);
        }
        self.find_mount();
        cx.notify();
    }

    pub(crate) fn open(&mut self, repository: String, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let jobs = model.history.iter();
        self.last_job = jobs
            .filter(|job| job.repository == repository)
            .map(|job| job.id)
            .max()
            .unwrap_or(0);
        self.repository = Some(repository);
        self.of = Of::All;
        self.snapshots.clear();
        self.selected = None;
        self.clear();
        self.find_mount();
        self.list(cx);
    }

    fn find_mount(&mut self) {
        let place = self.repository.as_deref().and_then(mount::place);
        self.mounted = place.is_some_and(|place| mount::is_mounted(&place));
    }

    fn mount(&mut self, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let chosen = |it: &&Repository| Some(&it.name) == self.repository.as_ref();
        let Some(repository) = model.repositories.iter().find(chosen).cloned() else {
            return;
        };
        if std::mem::replace(&mut self.mounting, true) {
            return;
        }
        cx.notify();
        let unmount = self.mounted;
        let (sender, answer) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = sender.send_blocking(if unmount {
                mount::unmount(&repository.name)
            } else {
                mount::mount(&repository)
            });
        });
        cx.spawn(async move |this, cx| {
            let answer = answer.recv().await;
            let _ = this.update(cx, |this, cx| {
                this.mounting = false;
                this.find_mount();
                if let Ok(Err(error)) = answer {
                    this.model.update(cx, |model, cx| {
                        model.problem = Some(error);
                        cx.notify();
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn clear(&mut self) {
        self.rows.clear();
        self.visible.clear();
        self.checked.clear();
        self.file = None;
        self.versions = None;
        self.problem = None;
        self.cut = false;
    }

    fn list(&mut self, cx: &mut Context<Self>) {
        let Some(repository) = self.repository.clone() else {
            return;
        };
        self.listing = true;
        cx.notify();
        let answer = self
            .model
            .read(cx)
            .ask::<Vec<Snapshot>>(Call::Snapshots { repository });
        self._list = cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                this.listing = false;
                match answer {
                    Ok(snapshots) => {
                        this.problem = None;
                        this.snapshots = snapshots;
                        let has = |id: &String| this.snapshots.iter().any(|it| it.id == *id);
                        if !this.selected.as_ref().is_some_and(has) {
                            this.newest(cx);
                        }
                    }
                    Err(error) => this.problem = Some(error),
                }
                cx.notify();
            });
        });
    }

    fn current(&self) -> Option<&Snapshot> {
        let selected = self.selected.as_ref()?;
        self.snapshots.iter().find(|it| it.id == *selected)
    }

    /// Open the newest snapshot that the timeline has.
    fn newest(&mut self, cx: &mut Context<Self>) {
        let newest = self.snapshots.iter().find(|it| self.of.takes(it));
        if let Some(id) = newest.map(|it| it.id.clone()) {
            self.select(&id, cx);
        } else {
            self.selected = None;
            self.clear();
        }
    }

    pub(crate) fn select(&mut self, id: &str, cx: &mut Context<Self>) {
        let old = self.current().map(|it| (it.host.clone(), it.paths.clone()));
        self.selected = Some(id.into());
        let new = self.current().map(|it| (it.host.clone(), it.paths.clone()));
        if new.is_some() && old != new {
            // The place where the files are.
            let paths = new.map(|(_, paths)| paths).unwrap_or_default();
            self.folder = match paths.as_slice() {
                [only] if only.0.starts_with(b"/") => only.clone(),
                _ => "/".into(),
            };
        }
        self.checked.clear();
        // The keyboard goes on from the one that is open.
        let index = self.snapshots.iter().position(|it| it.id == id);
        let line = index.map(Line::Snapshot);
        let at = self.timeline().into_iter().position(|it| Some(it) == line);
        self.moments.at = at.unwrap_or(0);
        self.load(cx);
    }

    /// Show something that a search found.
    pub(crate) fn reveal(
        &mut self,
        repository: &str,
        snapshot: &Snapshot,
        entry: &FileEntry,
        cx: &mut Context<Self>,
    ) {
        if self.repository.as_deref() != Some(repository) {
            self.open(repository.into(), cx);
        }
        // It can be newer than the list.
        if !self.snapshots.iter().any(|it| it.id == snapshot.id) {
            self.snapshots.insert(0, snapshot.clone());
            self.list(cx);
        }
        self.of = Of::All;
        self.deep = false;
        self.selected = Some(snapshot.id.clone());
        let path = entry.name.clone();
        if entry.kind == EntryKind::Dir {
            self.enter(path, cx);
            return;
        }
        self.enter(path.parent().unwrap_or_else(|| "/".into()), cx);
        self.aim = true;
        let name = path.last();
        self.look_at(
            path,
            FileEntry {
                name,
                ..entry.clone()
            },
            cx,
        );
    }

    fn enter(&mut self, folder: Name, cx: &mut Context<Self>) {
        self.aim = false;
        self.from = None;
        self.folder = folder;
        self.checked.clear();
        self.file = None;
        self.versions = None;
        self.filter.update(cx, |field, cx| field.set_value("", cx));
        self.words.clear();
        self.cursor.reset();
        self.load(cx);
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let (Some(repository), Some(snapshot)) = (self.repository.clone(), self.selected.clone())
        else {
            return;
        };
        let (path, deep) = (self.folder.clone(), self.deep);
        self.reading = true;
        cx.notify();
        let page = |after: Option<Name>| Call::Folder {
            repository: repository.clone(),
            snapshot: snapshot.clone(),
            path: path.clone(),
            after,
        };
        let changes = Call::Changes {
            repository: repository.clone(),
            snapshot: snapshot.clone(),
            path: path.clone(),
            deep,
        };
        let first = (!deep).then(|| page(None));
        let pages: Box<dyn Fn(Name) -> Call> = {
            let (repository, snapshot, path) = (repository.clone(), snapshot.clone(), path.clone());
            Box::new(move |after| Call::Folder {
                repository: repository.clone(),
                snapshot: snapshot.clone(),
                path: path.clone(),
                after: Some(after),
            })
        };
        // A new task ends the one before, so no answer comes too late.
        self._rows = cx.spawn(async move |this, cx| {
            let mut rows: Vec<FileEntry> = Vec::new();
            let mut next = first;
            let mut cut = false;
            while let Some(call) = next.take() {
                let Ok(answer) =
                    this.update(cx, |this, cx| this.model.read(cx).ask::<Folder>(call))
                else {
                    return;
                };
                let folder = match answer.await {
                    Ok(folder) => folder,
                    Err(error) => {
                        let _ = this.update(cx, |this, cx| this.fail(error, cx));
                        return;
                    }
                };
                let start = rows.is_empty();
                rows.extend(folder.entries);
                cut = folder.more && rows.len() >= ROWS;
                if folder.more && !cut {
                    next = rows.last().map(|last| pages(last.name.clone()));
                }
                // The first page is there at once, and the rest together.
                if start || next.is_none() {
                    let mut shown = rows.clone();
                    sort(&mut shown);
                    let _ = this.update(cx, |this, cx| this.show(shown, cut, cx));
                }
            }
            let Ok(answer) =
                this.update(cx, |this, cx| this.model.read(cx).ask::<Changes>(changes))
            else {
                return;
            };
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                this.reading = false;
                match answer {
                    Ok(changes) if deep => {
                        let cut = changes.more;
                        this.show(changes.entries, cut, cx);
                    }
                    Ok(changes) => {
                        let mut rows = rows;
                        mark(&mut rows, changes);
                        this.show(rows, cut, cx);
                    }
                    Err(error) => this.fail(error, cx),
                }
                cx.notify();
            });
        });
    }

    fn fail(&mut self, error: String, cx: &mut Context<Self>) {
        self.reading = false;
        self.show(Vec::new(), false, cx);
        self.problem = Some(error);
    }

    fn show(&mut self, rows: Vec<FileEntry>, cut: bool, cx: &mut Context<Self>) {
        self.problem = None;
        self.rows = rows;
        self.cut = cut;
        self.sift();
        cx.notify();
    }

    fn sift(&mut self) {
        let words = &self.words;
        let fits = |row: &FileEntry| {
            words.is_empty() || row.name.text().to_lowercase().contains(words.as_str())
        };
        let rows = self.rows.iter().enumerate();
        self.visible = rows
            .filter(|(_, row)| fits(row))
            .map(|(at, _)| at)
            .collect();
        self.cursor.at = self.cursor.at.min(self.visible.len().saturating_sub(1));
        let path = match (&self.file, &self.from) {
            (Some((path, _)), _) if self.aim => Some(path.clone()),
            (_, Some(from)) => Some(self.folder.join(from)),
            _ => None,
        };
        if let Some(path) = path {
            let is_it = |at: &usize| self.path(&self.rows[*at]) == path;
            if let Some(at) = self.visible.iter().position(is_it) {
                self.cursor.at = at;
                self.cursor
                    .scroll
                    .scroll_to_item(at, ScrollStrategy::Center);
            }
        }
    }

    /// A key in the list of files.
    fn key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if event.keystroke.modifiers.modified() {
            return;
        }
        if !self.cursor.step(key, self.visible.len(), |_| true) {
            let row = self.visible.get(self.cursor.at).copied();
            match (key, row) {
                ("enter", Some(row)) => self.click(row, cx),
                ("space", Some(row)) if self.can_check(&self.rows[row]) => {
                    self.check(self.path(&self.rows[row]), cx);
                }
                ("backspace", _) if !self.deep => {
                    let from = self.folder.last();
                    if let Some(parent) = self.folder.parent() {
                        self.enter(parent, cx);
                        self.from = Some(from);
                    }
                }
                _ => return,
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// A key in the timeline.
    fn moment_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let lines = self.timeline();
        let key = event.keystroke.key.as_str();
        if event.keystroke.modifiers.modified() {
            return;
        }
        let can = |at: usize| matches!(lines.get(at), Some(Line::Snapshot(_)));
        if !self.moments.step(key, lines.len(), can) {
            let Some(Line::Snapshot(index)) = lines.get(self.moments.at) else {
                return;
            };
            let Some(id) = self.snapshots.get(*index).map(|it| it.id.clone()) else {
                return;
            };
            if key != "enter" {
                return;
            }
            self.select(&id, cx);
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn timeline(&self) -> Vec<Line> {
        let kept = self.selected.as_deref();
        let (now, zone) = (Timestamp::now(), TimeZone::system());
        timeline(&self.snapshots, &self.of, self.zoom, kept, now, &zone)
    }

    /// Only what is in this folder can be chosen for a restore.
    fn can_check(&self, row: &FileEntry) -> bool {
        !self.deep && row.change != Some(Change::Removed)
    }

    /// The whole path of a row.
    fn path(&self, row: &FileEntry) -> Name {
        if self.deep {
            row.name.clone()
        } else {
            self.folder.join(&row.name)
        }
    }

    pub(crate) fn click(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index) else {
            return;
        };
        let (path, row) = (self.path(row), row.clone());
        self.aim = false;
        if row.kind == EntryKind::Dir && !self.deep && row.change != Some(Change::Removed) {
            self.enter(path, cx);
        } else {
            self.look_at(path, row, cx);
        }
    }

    /// Show what is known of a file, and ask for its versions.
    fn look_at(&mut self, path: Name, entry: FileEntry, cx: &mut Context<Self>) {
        self.file = Some((path.clone(), entry));
        self.versions = None;
        cx.notify();
        let (Some(repository), Some(snapshot)) = (self.repository.clone(), self.selected.clone())
        else {
            return;
        };
        self._versions = cx.spawn(async move |this, cx| {
            loop {
                let call = Call::Versions {
                    repository: repository.clone(),
                    snapshot: snapshot.clone(),
                    path: path.clone(),
                };
                let Ok(answer) =
                    this.update(cx, |this, cx| this.model.read(cx).ask::<Versions>(call))
                else {
                    return;
                };
                let answer = answer.await;
                let more = answer.as_ref().is_ok_and(|it| it.unread > 0);
                let set = this.update(cx, |this, cx| {
                    this.versions = Some(answer);
                    cx.notify();
                });
                if !more || set.is_err() {
                    return;
                }
                cx.background_executor().timer(AGAIN).await;
            }
        });
    }

    fn check(&mut self, path: Name, cx: &mut Context<Self>) {
        if !self.checked.remove(&path) {
            self.checked.insert(path);
        }
        cx.notify();
    }

    fn toggle_deep(&mut self, cx: &mut Context<Self>) {
        self.deep = !self.deep;
        self.checked.clear();
        self.rows.clear();
        self.visible.clear();
        self.cursor.reset();
        self.load(cx);
    }

    /// What the button in the title bar and the one of the page restore.
    pub(crate) fn wanted(&self) -> Option<Wanted> {
        let snapshot = self.current()?.clone();
        let one = |path: &Name| (path.parent().unwrap_or_else(|| "/".into()), path.last());
        let items: Vec<Name> = self.checked.iter().map(|path| one(path).1).collect();
        Some(Wanted {
            repository: self.repository.clone()?,
            folder: self.folder.clone(),
            plain: items.len() == 1 && self.is_file(&items[0]),
            items,
            snapshot,
            archive: false,
        })
    }

    fn is_file(&self, name: &Name) -> bool {
        let file = |row: &&FileEntry| row.kind == EntryKind::File && row.name == *name;
        self.rows.iter().any(|row| file(&row))
    }

    pub(crate) fn restore(&self, archive: bool, cx: &mut Context<Self>) {
        if let Some(wanted) = self.wanted() {
            cx.emit(Wanted { archive, ..wanted });
        }
    }

    /// The file as it is in some snapshot.
    fn restore_version(&self, id: &str, cx: &mut Context<Self>) {
        let snapshot = self.snapshots.iter().find(|it| it.id == id).cloned();
        if let (Some((path, file)), Some(snapshot), Some(repository)) =
            (&self.file, snapshot, self.repository.clone())
        {
            cx.emit(Wanted {
                repository,
                snapshot,
                folder: path.parent().unwrap_or_else(|| "/".into()),
                items: vec![path.last()],
                plain: file.kind == EntryKind::File,
                archive: false,
            });
        }
    }

    fn act(
        cx: &Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let view = cx.weak_entity();
        move |_, cx| {
            let _ = view.update(cx, |this, cx| action(this, cx));
        }
    }
}

/// A row of which one is chosen.
fn choice<T: Clone + PartialEq + 'static>(
    label: &'static str,
    options: &[(T, String)],
    chosen: &T,
    p: Palette,
    cx: &Context<Browser>,
    act: impl Fn(&mut Browser, &T, &mut Context<Browser>) + Clone + 'static,
) -> impl IntoElement {
    let options = options.iter().map(|(value, name)| {
        let on = value == chosen;
        let selector = format!("{label}-{name}");
        let item = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .role(Role::RadioButton)
            .aria_label(name.clone())
            .aria_toggled(on.into())
            .flex()
            .flex_none()
            .items_center()
            .h(px(22.))
            .px(px(10.))
            .rounded(px(p.radius_control))
            .text_size(px(12.))
            .text_color(if on { p.text_primary } else { p.text_muted })
            .when(on, |d| d.bg(p.bg_control_active))
            .child(name.clone());
        let (value, act) = (value.clone(), act.clone());
        bb::activate(
            item,
            p,
            Browser::act(cx, move |this, cx| act(this, &value, cx)),
        )
    });
    row()
        .id(label)
        .role(Role::RadioGroup)
        .aria_label(label)
        .flex_none()
        .max_w_full()
        .overflow_x_scroll()
        .p(px(2.))
        .rounded(px(p.radius_control))
        .border_1()
        .border_color(p.border_control)
        .bg(p.bg_control)
        .children(options.collect::<Vec<_>>())
}

fn caption(text: impl Into<SharedString>, p: Palette) -> Div {
    let text: SharedString = text.into();
    div()
        .text_size(px(10.5))
        .text_color(p.text_dim)
        .child(text.to_uppercase())
}

/// The columns of the files.
fn columns(cells: [AnyElement; 6]) -> Div {
    let widths = [20., 0., 84., 130., 90., 150.];
    let cells = cells.into_iter().zip(widths).enumerate();
    row()
        .w_full()
        .gap(px(10.))
        .px(px(14.))
        .children(cells.map(|(at, (cell, width))| {
            let cell = row().min_w_0().overflow_hidden().child(cell);
            match at {
                1 => cell.flex_1().min_w(px(120.)),
                // Sizes end below each other.
                2 => cell.flex_none().w(px(width)).justify_end(),
                _ => cell.flex_none().w(px(width)),
            }
        }))
}

impl Browser {
    fn tools(&self, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let repositories: Vec<_> = model
            .repositories
            .iter()
            .map(|it| (it.name.clone(), it.name.clone()))
            .collect();
        let plans: BTreeSet<_> = self.snapshots.iter().filter_map(Snapshot::plan).collect();
        let hosts: BTreeSet<_> = self.snapshots.iter().map(|it| &it.host).collect();
        let mut of = vec![Of::All];
        of.extend(plans.into_iter().map(|plan| Of::Plan(plan.into())));
        if hosts.len() > 1 {
            of.extend(hosts.into_iter().map(|host| Of::Host(host.clone())));
        }
        let of: Vec<_> = of
            .into_iter()
            .map(|it| {
                (
                    it.clone(),
                    if it == Of::All {
                        "All plans".into()
                    } else {
                        it.text()
                    },
                )
            })
            .collect();
        let chosen = self.repository.clone().unwrap_or_default();
        let has_previous = self.current().is_some_and(|it| it.previous.is_some());
        let diff = if self.deep {
            "Show files"
        } else {
            "Diff with previous"
        };
        let diff: AnyElement = if has_previous || self.deep {
            let button = bb::button("diff", diff, Button::Default, false, p);
            bb::activate(button, p, Self::act(cx, Self::toggle_deep)).into_any_element()
        } else {
            let button = bb::button("diff", diff, Button::Disabled, false, p);
            let why = "This is the first snapshot of these files";
            widgets::unavailable(button.text_color(p.text_dim), diff, why).into_any_element()
        };
        let text = match self.checked.len() {
            0 => "Restore this folder…".to_owned(),
            count => format!("Restore {}…", say::things(count, "item", "items")),
        };
        // What is shown with whole paths is not in one directory.
        let can = self.current().is_some() && !self.deep;
        let restore: AnyElement = if can {
            let button = bb::button("restore-items", text, Button::Primary, false, p);
            let act = Self::act(cx, |this, cx| this.restore(false, cx));
            bb::activate(button, p, act).into_any_element()
        } else {
            bb::button("restore-items", text, Button::Disabled, false, p)
                .text_color(p.text_dim)
                .into_any_element()
        };
        let download: AnyElement = if can {
            let button = bb::button("download", "Download as…", Button::Default, false, p);
            let act = Self::act(cx, |this, cx| this.restore(true, cx));
            bb::activate(button, p, act).into_any_element()
        } else {
            bb::button("download", "Download as…", Button::Disabled, false, p)
                .text_color(p.text_dim)
                .into_any_element()
        };
        let words = match (self.mounting, self.mounted) {
            (true, true) => "Unmounting…",
            (true, false) => "Mounting…",
            (false, true) => "Unmount",
            (false, false) => "Mount",
        };
        // The files with the passwords of the computer's service are for root.
        let system = matches!(&model.connection, Connection::Online(it) if it.system);
        let why = match () {
            () if !cfg!(target_os = "linux") => Some("Mounting works only on Linux so far"),
            () if system && !self.mounted => Some("Only for repositories of this user's service"),
            () => None,
        };
        let mount: AnyElement = match why {
            Some(why) => {
                let button = bb::button("mount", words, Button::Disabled, false, p);
                widgets::unavailable(button.text_color(p.text_dim), words, why).into_any_element()
            }
            None => {
                let button = bb::button("mount", words, Button::Default, false, p);
                bb::activate(button, p, Self::act(cx, Self::mount)).into_any_element()
            }
        };
        row()
            .flex_none()
            .flex_wrap()
            .gap(px(10.))
            .px(px(16.))
            .pt(px(14.))
            .pb(px(12.))
            .border_b_1()
            .border_color(p.border_default)
            .child(
                div()
                    .mr(px(8.))
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text_primary)
                    .child("Snapshots"),
            )
            .when(repositories.len() > 1, |d| {
                let act = |this: &mut Self, name: &String, cx: &mut Context<Self>| {
                    this.open(name.clone(), cx);
                };
                d.child(choice("Repository", &repositories, &chosen, p, cx, act))
            })
            .when(of.len() > 2, |d| {
                let act = |this: &mut Self, of: &Of, cx: &mut Context<Self>| {
                    this.of = of.clone();
                    if !this.current().is_some_and(|it| of.takes(it)) {
                        this.newest(cx);
                    }
                    cx.notify();
                };
                d.child(choice("Plan", &of, &self.of, p, cx, act))
            })
            .child(div().w(px(220.)).child(self.filter.clone()))
            .child(div().flex_1())
            .child(diff)
            .child(mount)
            .child(download)
            .child(restore)
    }

    fn time_line(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let lines = self.timeline();
        let zooms = Zoom::ALL.map(|zoom| (zoom, zoom.text().to_owned()));
        let act = |this: &mut Self, zoom: &Zoom, cx: &mut Context<Self>| {
            this.zoom = *zoom;
            cx.notify();
        };
        let zoom = choice("Zoom", &zooms, &self.zoom, p, cx, act);
        let count = lines.len();
        let list = uniform_list(
            "timeline-rows",
            count,
            cx.processor(move |this, range: Range<usize>, window, cx| {
                let lines = range.filter_map(|at| Some((at, lines.get(at)?)));
                let lines = lines.map(|(at, line)| match line {
                    Line::Day(day) => row()
                        .h(px(40.))
                        .items_end()
                        .px(px(14.))
                        .pb(px(4.))
                        .child(caption(day.clone(), p))
                        .into_any_element(),
                    Line::Snapshot(index) => {
                        this.moment(*index, this.moments.is_on(at, window), p, cx)
                    }
                });
                lines.collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.moments.scroll);
        div()
            .id("timeline")
            .debug_selector(|| "timeline".into())
            .role(Role::List)
            .aria_label("Snapshot timeline")
            .flex()
            .flex_col()
            .flex_none()
            .w(px(280.))
            .bg(p.bg_panel)
            .border_r_1()
            .border_color(p.border_default)
            .child(row().flex_none().px(px(14.)).pt(px(8.)).child(zoom))
            .child(
                // One stop for the Tab key.
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .track_focus(&self.moments.focus)
                    .on_key_down(cx.listener(|this, event, _, cx| this.moment_key(event, cx)))
                    .child(list.flex_1().min_h_0()),
            )
    }

    fn moment(&self, index: usize, on: bool, p: Palette, cx: &Context<Self>) -> AnyElement {
        let Some(snapshot) = self.snapshots.get(index) else {
            return div().into_any_element();
        };
        let model = self.model.read(cx);
        let selected = self.selected.as_ref() == Some(&snapshot.id);
        let time = say::parse(&snapshot.time);
        let time = time.map(|it| it.to_zoned(TimeZone::system()));
        let format = match self.zoom {
            Zoom::Weeks | Zoom::Months => "%-d %b",
            _ => "%H:%M",
        };
        let time = time.map_or_else(String::new, |it| it.strftime(format).to_string());
        let job = model
            .history
            .iter()
            .find(|job| job.snapshot.as_ref() == Some(&snapshot.id));
        let size = match job {
            Some(job) => format!("+{}", say::size(job.progress.uploaded)),
            None => say::size(snapshot.bytes),
        };
        let name = snapshot.plan().unwrap_or(&snapshot.host).to_owned();
        let id = snapshot.id.clone();
        let item = row()
            .id(SharedString::from(format!("snapshot-{id}")))
            .debug_selector({
                let id = id.clone();
                move || format!("snapshot-{id}")
            })
            .role(Role::ListItem)
            .aria_label(format!("{name}, {}", snapshot.time))
            .aria_selected(selected)
            .w_full()
            .h(px(40.))
            .px(px(14.))
            .gap(px(8.))
            .text_size(px(12.))
            .rounded(px(p.radius_control))
            .when(selected, |d| d.bg(theme::selected()))
            .when(!selected, |d| d.hover(|s| s.bg(theme::hover())))
            .child(
                div()
                    .flex_none()
                    .w(px(48.))
                    .text_color(p.text_primary)
                    .font_weight(FontWeight::MEDIUM)
                    .child(time),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .line_height(px(16.))
                    .child(div().truncate().text_color(p.text_secondary).child(name))
                    .child(
                        div()
                            .truncate()
                            .font_family(p.mono)
                            .text_size(px(10.5))
                            .text_color(p.text_dim)
                            .child(snapshot.short().to_owned()),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.))
                    .text_color(p.text_muted)
                    .child(size),
            );
        let act = Self::act(cx, move |this, cx| this.select(&id, cx));
        keys::pick(item, on, p, act).into_any_element()
    }

    /// The path of the folder, each part of which can be opened.
    fn crumbs(&self, p: Palette, cx: &Context<Self>) -> Div {
        let mut folders = vec![self.folder.clone()];
        while let Some(parent) = folders.last().and_then(Name::parent) {
            folders.push(parent);
        }
        let count = folders.len();
        let parts = folders.into_iter().rev().enumerate().map(|(at, folder)| {
            let last = at + 1 == count;
            let text = match at {
                0 => "/".to_owned(),
                _ => folder.last().text().into_owned(),
            };
            let part = div()
                .id(("crumb", at))
                .debug_selector(move || format!("crumb-{at}"))
                .role(Role::Link)
                .aria_label(folder.text().into_owned())
                .rounded(px(2.))
                .when(last, |d| d.text_color(p.text_primary))
                .child(text);
            let act = Self::act(cx, move |this, cx| this.enter(folder.clone(), cx));
            row()
                .when(at > 1, |d| d.child(div().text_color(p.text_dim).child("/")))
                .child(bb::activate(part, p, act))
        });
        row()
            .flex_wrap()
            .min_w_0()
            .font_family(p.mono)
            .text_size(px(11.5))
            .text_color(p.text_secondary)
            .children(parts.collect::<Vec<_>>())
    }

    fn files(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let head = ["", "Name", "Size", "Modified", "Change", "BLAKE3"];
        let head = head.map(|text| caption(text, p).into_any_element());
        let facts = self.current().map(|snapshot| {
            let text = format!(
                "{} files · {}",
                say::count(snapshot.files),
                say::size(snapshot.bytes)
            );
            row()
                .flex_none()
                .gap(px(8.))
                .child(bb::chip(
                    "stock",
                    "Restorable with stock tools",
                    Tone::Cyan,
                    false,
                    p,
                ))
                .child(bb::chip("facts", text, Tone::Default, false, p))
        });
        let list: AnyElement = if self.visible.is_empty() {
            let (icon, title, text) = match () {
                () if self.problem.is_some() => (
                    Icon::Repositories,
                    "This cannot be shown",
                    self.problem.clone(),
                ),
                () if self.reading || self.listing => (Icon::Snapshots, "Reading…", None),
                () if self.snapshots.is_empty() => {
                    let text = "They appear here after the first backup.";
                    (Icon::Snapshots, "No snapshots yet", Some(text.into()))
                }
                () if !self.words.is_empty() => (Icon::Search, "Nothing has this name", None),
                () if self.deep => (Icon::Diff, "Nothing changed here", None),
                () => (Icon::Folder, "This snapshot has nothing here", None),
            };
            empty(icon, title, text, p).into_any_element()
        } else {
            uniform_list(
                "file-rows",
                self.visible.len(),
                cx.processor(move |this, range: Range<usize>, window, cx| {
                    let rows = range.filter_map(|at| Some((at, *this.visible.get(at)?)));
                    rows.map(|(at, index)| {
                        this.file_row(at, index, this.cursor.is_on(at, window), p, cx)
                    })
                    .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.cursor.scroll)
            .flex_1()
            .min_h_0()
            .into_any_element()
        };
        let list = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .track_focus(&self.cursor.focus)
            .on_key_down(cx.listener(|this, event, _, cx| this.key(event, cx)))
            .child(list);
        div()
            .id("files")
            .debug_selector(|| "files".into())
            .role(Role::Table)
            .aria_label("Files in snapshot")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .child(
                row()
                    .flex_none()
                    .flex_wrap()
                    .gap(px(8.))
                    .px(px(14.))
                    .py(px(8.))
                    .bg(p.bg_chrome)
                    .border_b_1()
                    .border_color(p.border_default)
                    .child(self.crumbs(p, cx))
                    .child(div().flex_1())
                    .children(facts),
            )
            .child(columns(head).flex_none().h(px(28.)).bg(p.bg_chrome))
            .child(list)
            .when(self.cut, |d| {
                let text = format!(
                    "Only the first {} are shown.",
                    say::count(self.rows.len() as u64)
                );
                d.child(
                    div()
                        .flex_none()
                        .px(px(14.))
                        .py(px(6.))
                        .text_color(p.text_dim)
                        .child(text),
                )
            })
    }

    fn file_row(
        &self,
        at: usize,
        index: usize,
        on: bool,
        p: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(entry) = self.rows.get(index) else {
            return div().into_any_element();
        };
        let path = self.path(entry);
        let gone = entry.change == Some(Change::Removed);
        let selected = self.file.as_ref().is_some_and(|(file, _)| *file == path);
        let checked = self.checked.contains(&path);
        let name = entry.name.text().into_owned();
        let icon = match entry.kind {
            EntryKind::Dir => Icon::Folder,
            _ => Icon::File,
        };
        let check: AnyElement = if !self.can_check(entry) {
            div().into_any_element()
        } else {
            let toggled = path.clone();
            let mark = div()
                .id(("check", index))
                .debug_selector(move || format!("check-{index}"))
                .role(Role::CheckBox)
                .aria_label(format!("Restore {name}"))
                .aria_toggled(checked.into())
                .flex()
                .items_center()
                .justify_center()
                .size(px(14.))
                .rounded(px(3.))
                .border_1()
                .border_color(if checked { p.accent } else { p.border_control })
                .when(checked, |d| {
                    let tick = svg().path(Icon::Check.path()).size(px(10.));
                    d.bg(p.accent).child(tick.text_color(p.bg_app))
                });
            let act = Self::act(cx, move |this, cx| this.check(toggled.clone(), cx));
            // The row behind it has its own click, and the keyboard.
            keys::pick(mark, false, p, act)
                .on_mouse_down(gpui::MouseButton::Left, widgets::stop)
                .into_any_element()
        };
        let known = |text: String| if gone { "—".to_owned() } else { text };
        let text = |text: String, color| {
            div()
                .truncate()
                .text_color(color)
                .child(text)
                .into_any_element()
        };
        let size = match entry.kind {
            EntryKind::File => known(say::size(entry.size)),
            _ => "—".into(),
        };
        let time = match entry.mtime_ns {
            0 => "—".into(),
            time => known(date(time)),
        };
        let cells = [
            check,
            row()
                .gap(px(8.))
                .child(
                    svg()
                        .path(icon.path())
                        .flex_none()
                        .size(px(14.))
                        .text_color(p.text_muted),
                )
                .child(
                    div()
                        .truncate()
                        .text_color(if gone { p.text_dim } else { p.text_secondary })
                        .child(name.clone()),
                )
                .into_any_element(),
            text(size, p.text_muted),
            text(time, p.text_muted),
            match entry.change.map(changed) {
                Some((word, tone)) => {
                    bb::chip(format!("change-{index}"), word, tone, false, p).into_any_element()
                }
                None => text("—".into(), p.text_dim),
            },
            div()
                .font_family(p.mono)
                .text_size(px(11.))
                .text_color(p.text_dim)
                .child(digest(entry))
                .into_any_element(),
        ];
        let line = columns(cells)
            .id(("file", index))
            .debug_selector(move || format!("file-{index}"))
            .role(Role::Row)
            .aria_label(name)
            .aria_selected(selected)
            .h(px(p.h_row_compact))
            .border_t_1()
            .border_color(p.border_row)
            .rounded(px(p.radius_control))
            .when(at % 2 == 1, |d| d.bg(p.bg_row_alt))
            .when(selected, |d| d.bg(theme::selected()))
            .when(!selected, |d| d.hover(|s| s.bg(theme::hover())));
        let act = Self::act(cx, move |this, cx| {
            this.cursor.at = at;
            this.click(index, cx);
        });
        keys::pick(line, on, p, act).into_any_element()
    }

    fn details(&self, p: Palette, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let (path, entry) = self.file.as_ref()?;
        let facts = [
            (
                "Mode",
                format!("{} {}:{}", mode(entry), entry.user, entry.group),
            ),
            ("Modified", date(entry.mtime_ns)),
            ("BLAKE3", entry.b3.clone().unwrap_or_else(|| "—".into())),
            ("Path", path.text().into_owned()),
        ];
        let facts = facts.into_iter().chain(
            entry
                .target
                .as_ref()
                .map(|target| ("Leads to", target.text().into_owned())),
        );
        let facts = facts.map(|(name, value)| {
            div()
                .flex()
                .gap(px(10.))
                .text_size(px(11.5))
                .child(
                    div()
                        .flex_none()
                        .w(px(64.))
                        .text_color(p.text_dim)
                        .child(name),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family(p.mono)
                        .text_color(p.text_secondary)
                        // There are no spaces to break it at.
                        .child(value.replace('/', "/\u{200b}")),
                )
        });
        let (title, versions): (String, Vec<AnyElement>) = match &self.versions {
            None => ("Versions · reading…".into(), Vec::new()),
            Some(Err(error)) => {
                let error = div()
                    .p(px(10.))
                    .text_color(p.error_text)
                    .child(error.clone());
                ("Versions".into(), vec![error.into_any_element()])
            }
            Some(Ok(all)) => {
                let mut title = format!(
                    "Versions · {} in {}",
                    say::count(all.versions.len() as u64),
                    say::things(all.snapshots as usize, "snapshot", "snapshots")
                );
                if all.unread > 0 {
                    title += &format!(", {} to read", say::count(all.unread));
                }
                let last = all.versions.len().saturating_sub(1);
                let rows = all.versions.iter().enumerate();
                let rows = rows.map(|(at, version)| self.version(version, at == last, p, cx));
                (title, rows.collect())
            }
        };
        let this = self.current().map(|it| it.id.clone()).unwrap_or_default();
        let gone = entry.change == Some(Change::Removed);
        let copied = path.text().into_owned();
        Some(
            keys::scroll(
                div()
                    .id("details")
                    .debug_selector(|| "details".into())
                    .role(Role::Complementary)
                    .aria_label("File versions")
                    .flex()
                    .flex_col()
                    .flex_none()
                    .w(px(310.))
                    .gap(px(12.))
                    .p(px(16.))
                    .bg(p.bg_panel)
                    .border_l_1()
                    .border_color(p.border_default),
            )
            .child(
                div()
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text_primary)
                            .child(path.last().text().into_owned()),
                    )
                    .child(div().text_color(p.text_dim).child(say::size(entry.size))),
            )
            .child(div().flex().flex_col().gap(px(6.)).children(facts))
            .child(caption(title, p).mt(px(4.)))
            .child(
                div()
                    .flex_none()
                    .border_1()
                    .border_color(p.border_default)
                    .rounded(px(p.radius_control))
                    .overflow_hidden()
                    .children(versions),
            )
            .child(
                row()
                    .flex_none()
                    .flex_wrap()
                    .gap(px(8.))
                    .when(!gone, |d| {
                        let text = "Restore this version…";
                        let button = bb::button("restore-version", text, Button::Primary, false, p);
                        let act = Self::act(cx, move |this_, cx| this_.restore_version(&this, cx));
                        d.child(bb::activate(button, p, act))
                    })
                    .child(bb::activate(
                        bb::button("copy-path", "Copy path", Button::Ghost, false, p),
                        p,
                        move |_, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                        },
                    )),
            ),
        )
    }

    fn version(
        &self,
        version: &Version,
        first: bool,
        p: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let now = Timestamp::now();
        let selected = self
            .current()
            .map(|it| it.time.as_str())
            .unwrap_or_default();
        let here = (
            say::parse(&version.since),
            say::parse(selected),
            say::parse(&version.until),
        );
        let here = matches!(here, (Some(a), Some(b), Some(c)) if a <= b && b <= c);
        let time = say::parse(&version.since).map(|time| say::moment(time, now));
        let (word, tone) = match () {
            () if here => ("This", Tone::Accent),
            () if first => ("First seen", Tone::Cyan),
            () => ("Changed", Tone::Default),
        };
        let id = version.snapshot.clone();
        let line = row()
            .id(SharedString::from(format!("version-{id}")))
            .debug_selector({
                let id = id.clone();
                move || format!("version-{id}")
            })
            .role(Role::Button)
            .aria_label(format!("Version of {}, {word}", version.since))
            .h(px(28.))
            .gap(px(8.))
            .px(px(10.))
            .border_t_1()
            .border_color(p.border_row)
            .when(here, |d| d.bg(theme::selected()))
            .when(!here, |d| d.hover(|s| s.bg(theme::hover())))
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .text_color(p.text_secondary)
                    .child(time.unwrap_or_default()),
            )
            .child(
                div()
                    .text_color(p.text_muted)
                    .child(say::size(version.entry.size)),
            )
            .child(bb::chip(format!("version-word-{id}"), word, tone, false, p));
        let entry = version.entry.clone();
        let act = Self::act(cx, move |this, cx| {
            this.select(&id, cx);
            if let Some((path, _)) = this.file.clone() {
                this.look_at(path, entry.clone(), cx);
            }
        });
        bb::activate(line, p, act).into_any_element()
    }
}

impl Render for Browser {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = theme::palette(cx);
        if self.repository.is_none() {
            let text = "Add one with `xxbackup daemon add`.";
            return empty(
                Icon::Repositories,
                "No repository yet",
                Some(text.into()),
                p,
            )
            .into_any_element();
        }
        let lines = self.timeline();
        let can = |at: usize| matches!(lines.get(at), Some(Line::Snapshot(_)));
        self.moments.settle(lines.len(), can);
        div()
            .id("snapshots")
            .debug_selector(|| "snapshots".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .size_full()
            .child(self.tools(p, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.time_line(p, cx))
                    .child(self.files(p, cx))
                    .children(self.details(p, cx)),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(id: &str, time: &str, plan: &str) -> Snapshot {
        Snapshot {
            id: id.into(),
            time: time.into(),
            host: "test".into(),
            tags: vec![format!("plan:{plan}")],
            ..Snapshot::default()
        }
    }

    #[test]
    fn the_timeline_can_be_zoomed() {
        let all = [
            snapshot("e", "2026-12-25T10:00:00Z", "home"),
            snapshot("d", "2026-12-25T09:00:00Z", "home"),
            snapshot("c", "2026-12-24T09:00:00Z", "etc"),
            snapshot("b", "2026-12-21T09:00:00Z", "home"),
            snapshot("a", "2026-11-02T09:00:00Z", "home"),
        ];
        let now = say::parse("2026-12-25T12:00:00Z").unwrap();
        let shown = |of: Of, zoom, kept| {
            let lines = timeline(&all, &of, zoom, kept, now, &TimeZone::UTC);
            let ids = lines.iter().filter_map(|line| match line {
                Line::Snapshot(at) => Some(all[*at].id.as_str()),
                Line::Day(_) => None,
            });
            (ids.collect::<String>(), lines[0].clone())
        };
        let today = Line::Day("Today · Fri 25 Dec".into());
        assert_eq!(shown(Of::All, Zoom::All, None), ("edcba".into(), today));
        assert_eq!(shown(Of::Plan("etc".into()), Zoom::All, None).0, "c");
        assert_eq!(shown(Of::All, Zoom::Days, None).0, "ecba");
        assert_eq!(shown(Of::All, Zoom::Weeks, None).0, "ea");
        // The open one stays.
        assert_eq!(shown(Of::All, Zoom::Months, Some("c")).0, "eca");
    }

    #[test]
    fn rows_show_what_changed_and_what_is_gone() {
        let entry = |name: &str, kind, change| FileEntry {
            name: name.into(),
            kind,
            change,
            ..FileEntry::default()
        };
        let (file, dir) = (EntryKind::File, EntryKind::Dir);
        let mut rows = vec![
            entry("b", file, None),
            entry("A", file, None),
            entry("z", dir, None),
        ];
        let changes = Changes {
            entries: vec![
                entry("z", dir, Some(Change::Modified)),
                entry("Gone", file, Some(Change::Removed)),
                // More than the list has.
                entry("x", file, Some(Change::Added)),
            ],
            more: false,
        };
        mark(&mut rows, changes);
        let rows: Vec<_> = rows
            .iter()
            .map(|row| (row.name.text(), row.change))
            .collect();
        assert_eq!(
            rows,
            [
                ("z".into(), Some(Change::Modified)),
                ("A".into(), None),
                ("b".into(), None),
                ("Gone".into(), Some(Change::Removed)),
            ]
        );
        let file = FileEntry {
            mode: 0o640,
            ..FileEntry::default()
        };
        assert_eq!(mode(&file), "-rw-r-----");
    }
}

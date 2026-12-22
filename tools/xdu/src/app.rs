//! The browser: its state, its keys, and the loop that draws it.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use x_term::theme::Palette;
use x_term::{Role, Theme, fmt};
use xx_du::{NodeId, ROOT, ScanOptions, SizeMode, Tree, flags, verify};
use xx_ops::{ErasePlan, UndoHistory};

use crate::actions::{self, Done, Job};
use crate::status::Scanned;
use crate::ui;
use crate::view::{Lister, Page, Sort, View, printable};

/// What to browse.
pub enum Source {
    /// Scan this folder, and show it while that runs.
    Scan(PathBuf, ScanOptions),
    /// Another machine's scan or a file: nothing in it can be changed from here.
    Finished(Box<Tree>),
}

pub struct Settings {
    pub theme: Theme,
    pub mode: SizeMode,
    /// Before each path: `apollo:`, or nothing.
    pub host: String,
    /// Why nothing can be trashed or deleted, if that is so.
    pub read_only: Option<&'static str>,
}

enum Phase {
    Scanning {
        /// What the scan's thread should list, answered by a page.
        wanted: Arc<Mutex<View>>,
        updates: mpsc::Receiver<Update>,
        since: Instant,
    },
    Ready(Box<Tree>),
}

enum Update {
    Page(Box<Page>, Scanned),
    Finished(Box<Tree>),
}

pub enum Dialog {
    Help,
    Info(Vec<(&'static str, String)>),
    Problems {
        lines: Vec<String>,
        top: usize,
    },
    Delete {
        id: NodeId,
        plan: Box<ErasePlan>,
        lines: Vec<String>,
    },
}

pub struct App {
    pub settings: Settings,
    options: Option<ScanOptions>,
    phase: Phase,
    pub view: View,
    pub page: Page,
    lister: Lister,
    /// Counts the changes to the tree.
    version: u64,
    pub treemap: bool,
    pub scanned: Scanned,
    pub job: Option<Job>,
    pub dialog: Option<Dialog>,
    pub notice: Option<(Role, String)>,
    /// The folder a removal is from was as scanned when it started.
    fresh: bool,
    /// The folders that things were trashed from, the last one first to be undone.
    trashed: Vec<PathBuf>,
    undo: Option<tempfile::TempDir>,
    quit: bool,
}

/// Show the browser until the user leaves it. False if a signal ended it.
pub fn browse(source: Source, settings: Settings) -> io::Result<bool> {
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
        signal_hook::consts::SIGINT,
    ] {
        signal_hook::flag::register(signal, stop.clone())?;
    }
    let mut app = App::new(source, settings);
    let mut terminal = ratatui::try_init()?;
    let result = app.run(&mut terminal, &stop);
    ratatui::try_restore()?;
    result.map(|()| !stop.load(Ordering::Relaxed))
}

impl App {
    pub fn new(source: Source, settings: Settings) -> App {
        let view = View {
            mode: settings.mode,
            dark: settings.theme.palette == Palette::Dark,
            ..View::default()
        };
        let (phase, options) = match source {
            Source::Finished(tree) => (Phase::Ready(tree), None),
            Source::Scan(path, options) => (scan(path, &options, &view), Some(options)),
        };
        App {
            settings,
            options,
            phase,
            view,
            page: Page::default(),
            lister: Lister::default(),
            version: 0,
            treemap: false,
            scanned: Scanned::default(),
            job: None,
            dialog: None,
            notice: None,
            fresh: false,
            trashed: Vec::new(),
            undo: None,
            quit: false,
        }
    }

    fn run(
        &mut self,
        terminal: &mut ratatui::DefaultTerminal,
        stop: &AtomicBool,
    ) -> io::Result<()> {
        let mut dirty = true;
        while !self.quit && !stop.load(Ordering::Relaxed) {
            if dirty {
                let size = terminal.size()?;
                let height = usize::from(ui::list_height(size.height));
                let map = self.treemap.then_some((size.width, height as u16));
                if (self.view.height, self.view.map) != (height, map) {
                    self.view.height = height;
                    self.view.map = map;
                    self.view.change += 1;
                }
                self.refresh();
                terminal.draw(|frame| ui::draw(frame, self))?;
            }
            let busy = self.scanning() || self.job.is_some();
            let wait = Duration::from_millis(if busy { 50 } else { 500 });
            dirty = busy;
            let mut ready = event::poll(wait)?;
            // Everything typed so far, then one frame.
            while ready && !self.quit {
                dirty = true;
                if let Event::Key(key) = event::read()? {
                    self.key(key);
                }
                ready = event::poll(Duration::ZERO)?;
            }
            self.receive();
        }
        Ok(())
    }

    pub fn scanning(&self) -> bool {
        matches!(self.phase, Phase::Scanning { .. })
    }

    /// How long the scan has been running.
    pub fn elapsed(&self) -> Option<Duration> {
        match &self.phase {
            Phase::Scanning { since, .. } => Some(since.elapsed()),
            Phase::Ready(_) => None,
        }
    }

    /// Bring the page up to what `view` asks for.
    fn refresh(&mut self) {
        if let Phase::Scanning {
            wanted, updates, ..
        } = &self.phase
        {
            // The list is still being sorted: stay on the item the user moved to.
            if self.page.change == self.view.change {
                self.view.follow = self.followed();
            }
            wanted.lock().unwrap().clone_from(&self.view);
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut finished = None;
            while self.page.change != self.view.change {
                let left = deadline.saturating_duration_since(Instant::now());
                match updates.recv_timeout(left) {
                    Ok(Update::Page(page, scanned)) => {
                        self.scanned = scanned;
                        self.page = *page;
                    }
                    Ok(Update::Finished(tree)) => {
                        finished = Some(tree);
                        break;
                    }
                    Err(_) => break,
                }
            }
            if let Some(tree) = finished {
                self.phase = Phase::Ready(tree);
            }
        }
        if let Phase::Ready(tree) = &self.phase {
            self.page = self.lister.page(tree, &self.view, Some(self.version));
        }
        if self.page.change == self.view.change {
            self.view.cursor = self.page.cursor;
            self.view.top = self.page.top;
            self.view.follow = None;
        }
    }

    /// Take in what the scan or the job has to say.
    fn receive(&mut self) {
        let mut finished = None;
        if let Phase::Scanning { updates, .. } = &self.phase {
            for update in updates.try_iter() {
                match update {
                    Update::Page(page, scanned) => {
                        self.scanned = scanned;
                        self.page = *page;
                    }
                    Update::Finished(tree) => finished = Some(tree),
                }
            }
        }
        if let Some(tree) = finished {
            self.view.follow = self.followed();
            self.phase = Phase::Ready(tree);
        }
        if let Some(job) = &self.job {
            match job.result.try_recv() {
                Ok(done) => {
                    self.job = None;
                    self.done(done);
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.job = None;
                    self.fail("that stopped unexpectedly; press r to see what is there");
                }
            }
        }
    }

    /// The selected item, if the user moved to it. At the top, the largest stays selected.
    fn followed(&self) -> Option<NodeId> {
        let row = self.page.selected().filter(|_| self.page.cursor > 0);
        row.map(|row| row.id)
    }

    fn say(&mut self, role: Role, text: impl Into<String>) {
        self.notice = Some((role, text.into()));
    }

    fn fail(&mut self, text: impl Into<String>) {
        self.say(Role::Error, text);
    }

    fn key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('c') => self.quit = true,
                KeyCode::Char('d') if self.dialog.is_none() => self.move_by(self.half(), true),
                KeyCode::Char('u') if self.dialog.is_none() => self.move_by(self.half(), false),
                _ => {}
            }
            return;
        }
        if self.dialog.is_some() {
            return self.dialog_key(key.code);
        }
        self.notice = None;
        let page = self.view.height.max(1);
        match key.code {
            KeyCode::Char('q') => {
                if self.job.as_ref().is_some_and(|job| job.changing) {
                    self.say(
                        Role::Warning,
                        "Still changing the disk. Ctrl-C leaves it half done.",
                    );
                } else {
                    self.quit = true;
                }
            }
            KeyCode::Down | KeyCode::Char('j') => self.move_by(1, true),
            KeyCode::Up | KeyCode::Char('k') => self.move_by(1, false),
            KeyCode::PageDown | KeyCode::Char(' ') => self.move_by(page, true),
            KeyCode::PageUp => self.move_by(page, false),
            KeyCode::Home | KeyCode::Char('g') => self.move_by(usize::MAX, false),
            KeyCode::End | KeyCode::Char('G') => self.move_by(usize::MAX, true),
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => self.open(),
            KeyCode::Left | KeyCode::Char('h') | KeyCode::Backspace => self.up(),
            KeyCode::Char('s') => self.sort(Sort::Size),
            KeyCode::Char('n') => self.sort(Sort::Name),
            KeyCode::Char('C') => self.sort(Sort::Items),
            KeyCode::Char('M') => self.sort(Sort::Modified),
            KeyCode::Char('a') => {
                let (mode, name) = match self.view.mode {
                    SizeMode::Allocated => (SizeMode::Apparent, "file lengths"),
                    SizeMode::Apparent => (SizeMode::Allocated, "space used on disk"),
                };
                self.change(|view| view.mode = mode);
                self.say(Role::Muted, format!("Sizes are {name}"));
            }
            KeyCode::Char('e') => self.change(|view| view.hidden = !view.hidden),
            KeyCode::Char('t') => {
                self.treemap = !self.treemap;
                self.change(|_| {});
            }
            KeyCode::Char('i') => self.info(),
            KeyCode::Char('!') => self.problems(),
            KeyCode::Char('?') => self.dialog = Some(Dialog::Help),
            KeyCode::Char('r') => self.rescan(),
            KeyCode::Char('d') | KeyCode::Delete => self.remove(true),
            KeyCode::Char('D') => self.remove(false),
            KeyCode::Char('u') => self.put_back(),
            _ => {}
        }
    }

    fn dialog_key(&mut self, key: KeyCode) {
        if let Some(Dialog::Problems { lines, top }) = &mut self.dialog {
            let last = lines.len().saturating_sub(1);
            let page = self.view.height.max(1);
            let to = match key {
                KeyCode::Down | KeyCode::Char('j') => *top + 1,
                KeyCode::Up | KeyCode::Char('k') => top.saturating_sub(1),
                KeyCode::PageDown | KeyCode::Char(' ') => *top + page,
                KeyCode::PageUp => top.saturating_sub(page),
                _ => {
                    self.dialog = None;
                    return;
                }
            };
            *top = to.min(last);
            return;
        }
        // Only `y` deletes; every other key closes what is open.
        if let Some(Dialog::Delete { id, plan, .. }) = self.dialog.take() {
            if key == KeyCode::Char('y') {
                self.erase(id, *plan);
            } else {
                self.say(Role::Muted, "Nothing was deleted");
            }
        }
    }

    fn half(&self) -> usize {
        (self.view.height / 2).max(1)
    }

    fn change(&mut self, change: impl FnOnce(&mut View)) {
        self.view.follow = self.followed();
        change(&mut self.view);
        self.view.change += 1;
        self.refresh();
    }

    fn move_by(&mut self, rows: usize, down: bool) {
        let to = match down {
            true => self.view.cursor.saturating_add(rows),
            false => self.view.cursor.saturating_sub(rows),
        };
        self.view.cursor = to.min(self.page.count.saturating_sub(1));
        self.view.change += 1;
        self.refresh();
    }

    fn go(&mut self, dir: NodeId, select: Option<NodeId>) {
        self.view.dir = dir;
        self.view.cursor = 0;
        self.view.top = 0;
        self.view.follow = select;
        self.view.change += 1;
        self.refresh();
    }

    fn open(&mut self) {
        if let Some(row) = self.page.selected().filter(|row| row.is_dir) {
            self.go(row.id, None);
        }
    }

    fn up(&mut self) {
        if let Some(parent) = self.page.parent {
            self.go(parent, Some(self.page.dir));
        }
    }

    fn sort(&mut self, sort: Sort) {
        self.change(|view| {
            view.reverse = view.sort == sort && !view.reverse;
            view.sort = sort;
        });
    }

    fn info(&mut self) {
        let (Some(row), Phase::Ready(tree)) = (self.page.selected(), &self.phase) else {
            return self.say(Role::Muted, "Details are there once the scan is done");
        };
        let id = row.id;
        let mut lines = vec![
            ("Name", row.name.clone()),
            ("In", format!("{}{}", self.settings.host, self.page.path)),
            ("On disk", exact(tree.size(id, SizeMode::Allocated))),
            ("Length", exact(tree.size(id, SizeMode::Apparent))),
        ];
        if row.is_dir {
            lines.push(("Items", fmt::count(row.items)));
        } else {
            lines.push(("Type", tree.class(id).label().to_owned()));
        }
        if let Some(time) = row.modified {
            let what = if row.is_dir { "Newest" } else { "Modified" };
            lines.push((what, ui::date(time)));
        }
        if let Some((inode, links)) = tree.hardlink(id) {
            let text = format!("{links} names for one file (inode {inode}); it is counted once");
            lines.push(("Links", text));
        }
        if let Some(note) = ui::note(row.flags) {
            lines.push(("Note", note.to_owned()));
        }
        self.dialog = Some(Dialog::Info(lines));
    }

    fn problems(&mut self) {
        let Phase::Ready(tree) = &self.phase else {
            return self.say(Role::Muted, "The problems are there once the scan is done");
        };
        if tree.info.errors == 0 {
            let text = match tree.info.imported {
                true => "The list has no messages; folders that were not read are marked !",
                false => "Everything could be read",
            };
            return self.say(Role::Done, text);
        }
        let mut lines: Vec<String> = tree
            .errors
            .iter()
            .map(|error| {
                let path = printable(error.path.as_os_str().as_encoded_bytes());
                format!("{path}: {}", error.message)
            })
            .collect();
        let more = tree.info.errors - lines.len() as u64;
        if more > 0 {
            lines.push(format!("and {} more", fmt::count(more)));
        }
        self.dialog = Some(Dialog::Problems { lines, top: 0 });
    }

    /// Whether something can be started now; says so if not.
    fn idle(&mut self) -> bool {
        if self.scanning() {
            self.say(Role::Muted, "Wait for the scan to finish");
        } else if self.job.is_some() {
            self.say(Role::Muted, "One thing at a time: wait for it to finish");
        }
        self.notice.is_none()
    }

    fn rescan(&mut self) {
        if !self.idle() {
            return;
        }
        let (Some(options), Phase::Ready(tree)) = (&self.options, &self.phase) else {
            return self.say(
                Role::Muted,
                "This is a saved list: there is nothing to scan",
            );
        };
        self.job = Some(Job::rescan(tree.path(self.page.dir), options));
    }

    /// `d` and `D`.
    fn remove(&mut self, to_trash: bool) {
        if let Some(why) = self.settings.read_only {
            return self.say(Role::Muted, why);
        }
        if !self.idle() {
            return;
        }
        let (Some(row), Phase::Ready(tree)) = (self.page.selected(), &self.phase) else {
            return;
        };
        let (id, name) = (row.id, row.name.clone());
        if let Err(error) = actions::check(tree, id) {
            return self.fail(format!("{name} was left alone: {}", causes(&error)));
        }
        self.fresh = as_scanned(tree, id);
        let path = tree.path(id);
        self.job = match to_trash {
            false => Some(Job::plan(id, path)),
            true => match self.history() {
                Ok(history) => Some(Job::trash(id, path, history)),
                Err(error) => return self.fail(format!("Undo cannot be kept: {error}")),
            },
        };
    }

    fn erase(&mut self, id: NodeId, plan: ErasePlan) {
        let Phase::Ready(tree) = &self.phase else {
            return;
        };
        // Time passed while the question was open.
        match actions::check(tree, id) {
            Ok(()) => {
                self.fresh = as_scanned(tree, id);
                self.job = Some(Job::erase(id, plan));
            }
            Err(error) => self.fail(format!("Nothing was deleted: {}", causes(&error))),
        }
    }

    fn put_back(&mut self) {
        if !self.idle() {
            return;
        }
        let Some(parent) = self.trashed.last().cloned() else {
            return self.say(Role::Muted, "Nothing was moved to the Trash from here");
        };
        match self.history() {
            Ok(history) => self.job = Some(Job::undo(parent, history)),
            Err(error) => self.fail(format!("{error}")),
        }
    }

    /// This run's own undo journal: another xdu's, or xxplorer's, is not ours to undo.
    fn history(&mut self) -> io::Result<UndoHistory> {
        if self.undo.is_none() {
            self.undo = Some(tempfile::Builder::new().prefix("xdu-undo-").tempdir()?);
        }
        Ok(UndoHistory::new(
            self.undo.as_ref().expect("made above").path(),
        ))
    }

    fn done(&mut self, done: Done) {
        let Phase::Ready(tree) = &mut self.phase else {
            return;
        };
        match done {
            Done::Rescanned { dir, tree: new } => {
                let shown = tree.path(self.view.dir);
                let selected = self.page.selected().map(|row| tree.path(row.id));
                match tree.find(&dir) {
                    Some(ROOT) => *tree = new,
                    Some(id) => tree.graft(id, &new),
                    None => return,
                }
                self.version += 1;
                // Everything below the folder is new: find the place again by its path.
                let here = nearest(tree, &shown);
                self.view.follow = selected.and_then(|path| tree.find(&path));
                self.view.dir = here;
            }
            Done::Trashed { id, result } => {
                let (name, size) = (printable(tree.name(id)), tree.size(id, self.view.mode));
                match result {
                    Ok(()) => {
                        let parent = tree.parent(id).map(|parent| tree.path(parent));
                        self.trashed.extend(parent);
                        take_out(tree, id, self.fresh);
                        self.version += 1;
                        let text = format!(
                            "{name} ({}) is in the Trash. u puts it back; emptying the Trash frees the space.",
                            fmt::size(size)
                        );
                        self.say(Role::Done, text);
                    }
                    Err(error) if error.is::<xx_ops::NoTrash>() => {
                        self.fail(format!(
                            "This disk has no Trash. D deletes {name} for good."
                        ));
                    }
                    Err(error) => self.fail(format!("{name} was not moved: {}", causes(&error))),
                }
            }
            Done::Planned { id, plan } => match plan {
                Ok(plan) => {
                    let lines = question(tree, id, &plan);
                    self.dialog = Some(Dialog::Delete { id, plan, lines });
                }
                Err(error) => self.fail(format!("It cannot be deleted: {}", causes(&error))),
            },
            Done::Erased { id, result } => {
                let (name, size) = (printable(tree.name(id)), tree.size(id, self.view.mode));
                let path = tree.path(id);
                match result {
                    Ok(()) => {
                        take_out(tree, id, self.fresh);
                        self.version += 1;
                        self.say(Role::Done, format!("Deleted {name} ({})", fmt::size(size)));
                    }
                    Err(error) => {
                        // Part of it may be gone.
                        if let (true, Some(options)) = (tree.is_dir(id), &self.options) {
                            self.job = Some(Job::rescan(path, options));
                        }
                        self.fail(format!(
                            "{name} was not deleted completely: {}",
                            causes(&error)
                        ));
                    }
                }
            }
            Done::Undone { parent, result } => match result {
                Ok(()) => {
                    self.trashed.pop();
                    let dir = tree.path(nearest(tree, &parent));
                    if let Some(options) = &self.options {
                        self.job = Some(Job::rescan(dir, options));
                    }
                    self.say(Role::Done, "It is back where it was");
                }
                Err(error) => self.fail(format!("It was not put back: {}", causes(&error))),
            },
        }
        self.view.change += 1;
    }
}

/// Whether the folder `id` is in has not changed since the scan.
fn as_scanned(tree: &Tree, id: NodeId) -> bool {
    tree.parent(id)
        .is_some_and(|parent| verify::check(tree, parent).is_ok())
}

/// Remove `id` from the list after it left the disk. That changed the folder it was in: if the
/// folder was `fresh` before, its new time counts as scanned, so that it can be removed too.
fn take_out(tree: &mut Tree, id: NodeId, fresh: bool) {
    let Some(parent) = tree.parent(id) else {
        return;
    };
    tree.remove(id);
    if fresh && let Some(time) = actions::modified(&tree.path(parent)) {
        tree.set_mtime(parent, time);
    }
}

/// The folder at `path`, or the closest one above it that is still listed.
fn nearest(tree: &Tree, path: &Path) -> NodeId {
    path.ancestors()
        .find_map(|path| tree.find(path).filter(|&id| tree.is_dir(id)))
        .unwrap_or(ROOT)
}

/// What to show before deleting.
fn question(tree: &Tree, id: NodeId, plan: &ErasePlan) -> Vec<String> {
    let path = tree.path(id);
    let mut lines = vec![
        printable(path.as_os_str().as_encoded_bytes()),
        match tree.is_dir(id) {
            true => format!(
                "{} in {}",
                fmt::size(tree.size(id, SizeMode::Allocated)),
                fmt::counted(tree.items(id), "item", "items")
            ),
            false => fmt::size(tree.size(id, SizeMode::Allocated)),
        },
    ];
    if let Some((_, links)) = tree.hardlink(id) {
        lines.push(format!(
            "It has {links} names: the space is freed when the last one goes."
        ));
    }
    if tree.flags(id) & (flags::READ_ERROR | flags::INCOMPLETE) != 0 {
        lines.push("It could not be read completely, so it may hold more.".into());
    }
    if plan.locked() > 0 {
        let items = fmt::counted(plan.locked() as u64, "locked item", "locked items");
        lines.push(format!("This includes {items}."));
    }
    lines
}

fn causes(error: &anyhow::Error) -> String {
    let mut causes: Vec<String> = error.chain().map(ToString::to_string).collect();
    // The reason first, then what to do about it.
    causes.reverse();
    causes.dedup();
    printable(causes.join("; ").as_bytes())
}

fn exact(bytes: u64) -> String {
    match bytes {
        0..1024 => fmt::size(bytes),
        _ => format!("{} ({} bytes)", fmt::size(bytes), fmt::count(bytes)),
    }
}

/// Scan on a thread that also lists what the browser wants to show.
fn scan(path: PathBuf, options: &ScanOptions, view: &View) -> Phase {
    let wanted = Arc::new(Mutex::new(view.clone()));
    let (send, updates) = mpsc::channel();
    let (asked, options) = (wanted.clone(), options.clone());
    thread::spawn(move || {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut lister = Lister::default();
        let mut last = (u64::MAX, Instant::now(), Duration::ZERO);
        let tree = xx_du::scan_path(&path, &options, &cancel, |tree, progress| {
            let view = asked.lock().unwrap().clone();
            let (change, at, cost) = last;
            // A huge folder takes long to list: spend at most a tenth of the time on that.
            if view.change == change && at.elapsed() < cost * 10 {
                return;
            }
            let started = Instant::now();
            let page = lister.page(tree, &view, None);
            last = (view.change, Instant::now(), started.elapsed());
            let scanned = Scanned {
                items: progress.items,
                bytes: progress.allocated,
                current: progress.current.to_string_lossy().into_owned(),
            };
            if send.send(Update::Page(Box::new(page), scanned)).is_err() {
                cancel.store(true, Ordering::Relaxed);
            }
        });
        let _ = send.send(Update::Finished(Box::new(tree)));
    });
    Phase::Scanning {
        wanted,
        updates,
        since: Instant::now(),
    }
}

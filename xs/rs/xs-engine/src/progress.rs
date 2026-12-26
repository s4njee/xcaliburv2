//! The progress display, `--stats` and the transfer summary: `src/progress.cpp` and
//! `print_summary` in `src/main.cpp`.
//!
//! Counters are the run's (`context`) and only the client draws them; a library run draws nothing. On a terminal a live region on
//! stderr shows up to four files in flight, a `small files` row and a bar for the whole
//! transfer, drawn like pip's but in Evangelion's NERV colors: red bars on a crimson track
//! that turn green when full, sizes amber, times purple, in 24-bit color where `COLORTERM`
//! says so and not at all under `NO_COLOR`. With `--progress` on a pipe a plain line a second;
//! `--info=progress2` on a pipe rsync's one-line form; `--progress=json` newline-delimited
//! JSON. Lines printed while the region is drawn go through `ui_write`, which erases it first.

use std::cell::Cell;
use std::io::{self, IsTerminal, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use xs_wire::OutputEvent;

use x_term::event::{Events, Kind, Value};
use x_term::text::width;
use x_term::{ColorChoice, Line, Live, Role, Theme};

use crate::api::{Message, Stream};
use crate::output::{fmt_count, fmt_num, fmt_size, human_base};
use crate::protocol::{EntryMeta, T_DIR, T_LNK, T_REG};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Display,
    Progress2,
    Json,
}

/// One transfer's counters, as this process sees them.
pub struct Stats {
    pub files_seen: AtomicU64,
    pub dirs_seen: AtomicU64,
    pub links_seen: AtomicU64,
    pub specials_seen: AtomicU64,
    pub bytes_seen: AtomicU64,
    /// Regular files (and their bytes) the receiver asked for.
    pub planned_files: AtomicU64,
    pub planned_bytes: AtomicU64,
    /// Completed here: written by this receiver, or read by this sender.
    pub done_files: AtomicU64,
    pub done_bytes: AtomicU64,
    /// A pushing client's latest acknowledgment from the receiver.
    pub acked_files: AtomicU64,
    pub acked_bytes: AtomicU64,
    pub created_files: AtomicU64,
    pub created_dirs: AtomicU64,
    pub created_links: AtomicU64,
    pub created_specials: AtomicU64,
    /// Bytes a delta took from the destination's own copy.
    pub matched_bytes: AtomicU64,
    pub wire_sent: AtomicU64,
    pub wire_recv: AtomicU64,
    pub scan_done: AtomicBool,
    /// The progress bar follows the receiver's acknowledgments (a push with PROGRESS_ACK).
    pub acknowledged: AtomicBool,
    pub deleting: AtomicBool,
    pub deleted: AtomicU64,
    /// What the receiver said of its disk ([`space`]).
    pub space: Mutex<Option<Space>>,
}

impl Stats {
    pub(crate) const fn new() -> Stats {
        Stats {
            files_seen: AtomicU64::new(0),
            dirs_seen: AtomicU64::new(0),
            links_seen: AtomicU64::new(0),
            specials_seen: AtomicU64::new(0),
            bytes_seen: AtomicU64::new(0),
            planned_files: AtomicU64::new(0),
            planned_bytes: AtomicU64::new(0),
            done_files: AtomicU64::new(0),
            done_bytes: AtomicU64::new(0),
            acked_files: AtomicU64::new(0),
            acked_bytes: AtomicU64::new(0),
            created_files: AtomicU64::new(0),
            created_dirs: AtomicU64::new(0),
            created_links: AtomicU64::new(0),
            created_specials: AtomicU64::new(0),
            matched_bytes: AtomicU64::new(0),
            wire_sent: AtomicU64::new(0),
            wire_recv: AtomicU64::new(0),
            scan_done: AtomicBool::new(false),
            acknowledged: AtomicBool::new(false),
            deleting: AtomicBool::new(false),
            deleted: AtomicU64::new(0),
            space: Mutex::new(None),
        }
    }
}

/// This run's counters (`context::Context::stats`), while the handle lives.
pub struct StatsRef(std::sync::Arc<crate::context::Context>);

impl std::ops::Deref for StatsRef {
    type Target = Stats;
    fn deref(&self) -> &Stats {
        &self.0.stats
    }
}

/// This run's counters.
pub fn stats() -> StatsRef {
    StatsRef(crate::context::current())
}

/// An entry of the source listing, counted for `Number of files` and `Total file size`.
pub fn seen(kind: u8, size: i64) {
    let stats = stats();
    let counter = match kind {
        T_REG => {
            stats.bytes_seen.fetch_add(size.max(0) as u64, Relaxed);
            &stats.files_seen
        }
        T_DIR => &stats.dirs_seen,
        // rsync's total size counts a symlink's target length too.
        T_LNK => {
            stats.bytes_seen.fetch_add(size.max(0) as u64, Relaxed);
            &stats.links_seen
        }
        _ => &stats.specials_seen,
    };
    counter.fetch_add(1, Relaxed);
}

/// A listed entry: a symlink counts its target's length, as rsync's total size does.
pub fn seen_entry(entry: &EntryMeta) {
    let size = if entry.kind == T_LNK { entry.link.len() as i64 } else { entry.size };
    seen(entry.kind, size);
}

/// A regular file the receiver asked for, less what it already has.
pub fn planned(bytes: u64) {
    stats().planned_files.fetch_add(1, Relaxed);
    stats().planned_bytes.fetch_add(bytes, Relaxed);
}

/// The bytes free where the receiver writes, and how many more than now the copy would take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Space {
    pub free: u64,
    pub needs: u64,
}

/// The receiver has counted its disk's room: kept for `done`, and said once if it is too little.
pub fn space(now: Space) {
    let before = stats().space.lock().unwrap().replace(now);
    let short = |space: &Space| space.needs > space.free;
    if short(&now) && !before.is_some_and(|before| short(&before)) && !json() {
        let line = format!(
            "xs: warning: this may not fit: it needs {} or more, and the destination has {} free",
            fmt_size(now.needs),
            fmt_size(now.free)
        );
        crate::logfile::line(&line);
        stderr_line(&line);
    }
}

/// The receiver's created counts, from DONE or its own.
pub fn created(files: u64, dirs: u64, links: u64, specials: u64) {
    stats().created_files.store(files, Relaxed);
    stats().created_dirs.store(dirs, Relaxed);
    stats().created_links.store(links, Relaxed);
    stats().created_specials.store(specials, Relaxed);
}

fn start_time() -> Instant {
    crate::context::with(|context| *context.progress.start.get_or_init(Instant::now))
}

fn now_ns() -> u64 {
    start_time().elapsed().as_nanos() as u64
}

/// The transfer starts now: elapsed times and rates count from here.
pub fn begin() {
    let _ = start_time();
}

// ---------------------------------------------------------------- files in flight

const SLOTS: usize = 64;
const ROW_DELAY: u64 = 200_000_000;
const MAX_ROWS: usize = 4;

struct SlotMeta {
    name: Vec<u8>,
    size: i64,
    started: u64,
}

struct Slot {
    active: AtomicBool,
    done: AtomicI64,
    meta: Mutex<SlotMeta>,
}

/// One run's progress display (`context::Context::progress`).
pub(crate) struct State {
    slots: [Slot; SLOTS],
    claim: Mutex<()>,
    small_completed: AtomicU64,
    on: AtomicBool,
    ui: Mutex<Option<Ui>>,
    stop: AtomicBool,
    thread: Mutex<Option<JoinHandle<()>>>,
    start: OnceLock<Instant>,
    /// The first remote's `--version` line, for the `start` event (XDO-05.2): `Some(None)`
    /// from a remote too old to send it, `None` for a local copy.
    remote_version: OnceLock<Option<String>>,
    /// `--progress=json` was asked for, and with `--dry-run`: a run that ends before its
    /// display starts still writes `start` and `done` (XDO-02).
    json_wanted: OnceLock<bool>,
    /// The `done` event is written: once, whichever way the run ends.
    done: AtomicBool,
}

impl State {
    pub(crate) fn new() -> State {
        State {
            slots: [const {
                Slot {
                    active: AtomicBool::new(false),
                    done: AtomicI64::new(0),
                    meta: Mutex::new(SlotMeta { name: Vec::new(), size: 0, started: 0 }),
                }
            }; SLOTS],
            claim: Mutex::new(()),
            small_completed: AtomicU64::new(0),
            on: AtomicBool::new(false),
            ui: Mutex::new(None),
            stop: AtomicBool::new(false),
            thread: Mutex::new(None),
            start: OnceLock::new(),
            remote_version: OnceLock::new(),
            json_wanted: OnceLock::new(),
            done: AtomicBool::new(false),
        }
    }
}

/// The first remote's `--version` line (or `None` from an older one), for `start`.
pub fn set_remote_version(line: Option<String>) {
    state(|state| {
        let _ = state.remote_version.set(line);
    });
}

/// `f` with this run's progress display.
fn state<R>(f: impl FnOnce(&State) -> R) -> R {
    crate::context::with(|context| f(&context.progress))
}

/// A file shown in flight while this lives; one that finished within 200 ms counts toward
/// the `small files` row instead.
pub struct FileSlot(Option<usize>);

impl FileSlot {
    pub fn claim(name: &[u8], size: i64) -> FileSlot {
        let context = crate::context::current();
        let state = &context.progress;
        if !state.on.load(Relaxed) {
            return FileSlot(None);
        }
        let _claim = state.claim.lock().unwrap();
        for (index, slot) in state.slots.iter().enumerate() {
            if slot.active.load(Relaxed) {
                continue;
            }
            let mut meta = slot.meta.lock().unwrap();
            meta.name.clear();
            meta.name.extend_from_slice(name);
            meta.size = size;
            meta.started = now_ns();
            slot.done.store(0, Relaxed);
            slot.active.store(true, Relaxed);
            return FileSlot(Some(index));
        }
        FileSlot(None)
    }

    pub fn add(&self, bytes: u64) {
        if let Some(index) = self.0 {
            state(|state| state.slots[index].done.fetch_add(bytes as i64, Relaxed));
        }
    }
}

impl Drop for FileSlot {
    fn drop(&mut self) {
        let Some(index) = self.0 else { return };
        let now = now_ns();
        state(|state| {
            let slot = &state.slots[index];
            let meta = slot.meta.lock().unwrap();
            if now.saturating_sub(meta.started) < ROW_DELAY {
                state.small_completed.fetch_add(1, Relaxed);
            }
            slot.active.store(false, Relaxed);
        });
    }
}

/// A file small enough to go whole, done at once.
pub fn small_file_done() {
    state(|state| {
        if state.on.load(Relaxed) {
            state.small_completed.fetch_add(1, Relaxed);
        }
    });
}

thread_local! {
    static SENDING: Cell<Option<usize>> = const { Cell::new(None) };
}

/// The file this sending thread reads: `sent` charges its row.
pub struct Sending {
    _row: FileSlot,
}

pub fn sending(name: &[u8], size: i64) -> Sending {
    let slot = FileSlot::claim(name, size);
    SENDING.with(|current| current.set(slot.0));
    Sending { _row: slot }
}

impl Drop for Sending {
    fn drop(&mut self) {
        SENDING.with(|current| current.set(None));
    }
}

/// Bytes of file data this sender has read and queued.
pub fn sent(bytes: u64) {
    crate::context::with(|context| {
        context.stats.done_bytes.fetch_add(bytes, Relaxed);
        if let Some(index) = SENDING.with(Cell::get) {
            context.progress.slots[index].done.fetch_add(bytes as i64, Relaxed);
        }
    });
}

// ---------------------------------------------------------------- wire counting

/// A pipe end whose bytes count toward `Total bytes sent` / `received`.
pub struct Counted<T>(pub T);

impl<T: Read> Read for Counted<T> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(buf)?;
        crate::context::with(|context| context.stats.wire_recv.fetch_add(n as u64, Relaxed));
        Ok(n)
    }
}

impl<T: std::os::unix::io::AsRawFd> std::os::unix::io::AsRawFd for Counted<T> {
    fn as_raw_fd(&self) -> std::os::unix::io::RawFd {
        self.0.as_raw_fd()
    }
}

impl<T: Write> Write for Counted<T> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.0.write(buf)?;
        crate::context::with(|context| context.stats.wire_sent.fetch_add(n as u64, Relaxed));
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

// ---------------------------------------------------------------- terminal text

fn terminal_size() -> (usize, usize) {
    crate::ffi::terminal_size(2).map(|(cols, rows)| (cols as usize, rows as usize)).unwrap_or((80, 24))
}

/// The tail of a path that fits `w` columns, padded to `w`.
fn fit_left(text: &str, w: usize, unicode: bool) -> String {
    if w == 0 {
        return String::new();
    }
    x_term::text::pad(&x_term::text::fit_left(text, w, if unicode { "…" } else { "~" }), w)
}

/// A path for a row: valid UTF-8 as it is, controls and other bytes as `\#ooo`.
pub(crate) fn display_name(name: &[u8], unicode: bool) -> String {
    let mut out = String::new();
    for chunk in name.utf8_chunks() {
        for c in chunk.valid().chars() {
            if c.is_control() || (!unicode && !c.is_ascii()) {
                let mut buffer = [0; 4];
                for byte in c.encode_utf8(&mut buffer).bytes() {
                    out.push_str(&format!("\\#{byte:03o}"));
                }
            } else {
                out.push(c);
            }
        }
        for byte in chunk.invalid() {
            out.push_str(&format!("\\#{byte:03o}"));
        }
    }
    out
}

fn fmt_eta(seconds: f64) -> String {
    let s = (seconds + 0.5) as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn rate_size(rate: f64) -> String {
    fmt_size(rate.max(0.0) as u64)
}

/// `done/total` with one unit when both share it, as pip shows `12.3/45.6 MB`.
fn size_pair(done: u64, total: u64) -> String {
    let (done, total) = (fmt_size(done), fmt_size(total));
    match (done.chars().last(), total.chars().last()) {
        (Some(a), Some(b)) if a == b && a.is_ascii_alphabetic() && a != 'B' => {
            format!("{}/{total}", &done[..done.len() - 1])
        }
        _ => format!("{done}/{total}"),
    }
}

// ---------------------------------------------------------------- color

/// What each piece of the display is. Its colour is the suite's (x-term, plan.md §5.2): a
/// crimson bar on a grey track that turns green when complete, sizes green, speeds in the
/// accent, times cyan; `XCAL_COLORS` and `XS_COLORS` change any of them.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ink {
    Plain,
    Dim,
    Finished,
    Size,
    Speed,
    Eta,
    Percent,
    Spinner,
    Ok,
    Failed,
}

impl From<Ink> for x_term::Ink {
    fn from(ink: Ink) -> x_term::Ink {
        use x_term::Ink as X;
        match ink {
            Ink::Plain => X::Plain,
            Ink::Dim => X::Dim,
            Ink::Finished => X::Role(Role::Done),
            Ink::Size => X::Role(Role::Size),
            Ink::Speed => X::Role(Role::Rate),
            Ink::Eta => X::Role(Role::Time),
            Ink::Percent | Ink::Spinner => X::Role(Role::Accent),
            Ink::Ok => X::Bold(Role::Done),
            Ink::Failed => X::Bold(Role::Error),
        }
    }
}

/// The bar for `frac` done, `w` columns: x-term's, `━━╸──` (`##>--` in ASCII), crimson then
/// green when full, on a grey track.
fn push_bar(line: &mut Line, frac: f64, w: usize, theme: &Theme) {
    line.bar(theme, frac, w);
}

/// While the size is unknown, a pulse runs along the track (x-term's).
fn push_pulse(line: &mut Line, w: usize, now: u64, theme: &Theme) {
    line.pulse(theme, w, Duration::from_nanos(now));
}

// ---------------------------------------------------------------- the display

#[derive(Clone, Copy, Default)]
struct FileRate {
    started: u64,
    time: u64,
    bytes: i64,
    rate: f64,
}

struct Snap {
    active: bool,
    size: i64,
    done: i64,
    started: u64,
    name: Vec<u8>,
}

fn sample(index: usize) -> Snap {
    state(|state| sample_slot(&state.slots[index]))
}

fn sample_slot(slot: &Slot) -> Snap {
    match slot.meta.try_lock() {
        Ok(meta) => Snap {
            active: slot.active.load(Relaxed),
            size: meta.size,
            done: slot.done.load(Relaxed),
            started: meta.started,
            name: meta.name.clone(),
        },
        Err(_) => Snap { active: false, size: 0, done: 0, started: 0, name: Vec::new() },
    }
}

struct Totals {
    files: u64,
    files_total: u64,
    bytes: u64,
    bytes_total: u64,
    seen: u64,
    scanning: bool,
    frac: f64,
}

fn totals(pushing: bool) -> Totals {
    let stats = stats();
    let acked = stats.acknowledged.load(Relaxed);
    let (files, bytes) = if acked {
        (stats.acked_files.load(Relaxed), stats.acked_bytes.load(Relaxed))
    } else {
        (stats.done_files.load(Relaxed), stats.done_bytes.load(Relaxed))
    };
    let files_total = stats.planned_files.load(Relaxed).max(files);
    let bytes_total = stats.planned_bytes.load(Relaxed).max(bytes);
    let scanning = !stats.scan_done.load(Relaxed);
    let mut frac = if bytes_total > 0 {
        bytes as f64 / bytes_total as f64
    } else if files_total > 0 {
        files as f64 / files_total as f64
    } else if scanning {
        0.0
    } else {
        1.0
    };
    if pushing && files < files_total {
        frac = frac.min(0.99);
    }
    Totals { files, files_total, bytes, bytes_total, seen: stats.files_seen.load(Relaxed), scanning, frac }
}

struct Ui {
    mode: Mode,
    tty: bool,
    live: bool,
    unicode: bool,
    theme: Theme,
    pushing: bool,
    compress: bool,
    dry_run: bool,
    region: Live,
    t_last: u64,
    t_plain: u64,
    last_bytes: u64,
    last_files: u64,
    last_wire: u64,
    last_small: u64,
    rate_b: f64,
    rate_f: f64,
    rate_wire: f64,
    rate_small: f64,
    spin: usize,
    rows: Vec<(Option<usize>, u64)>,
    small_shown: bool,
    file_rates: [FileRate; SLOTS],
    /// The suite's event envelope for `--progress=json` (plan.md §5.2, `docs/events.md`).
    events: Events<io::Sink>,
    /// Under xs's own name, not rsync's: the closing line says more, and repeated errors are
    /// grouped while the display is on a terminal.
    own_name: bool,
    errors: ErrorTally,
    /// The folder the transfer wrote into, for the closing line (UX-U1).
    into: Option<String>,
    /// `--tui`: the whole terminal is this display's.
    screen: Option<crate::tui::Screen>,
}

/// Errors printed at once of each kind; the rest are counted by folder (UX-U33).
const SHOWN_PER_CAUSE: u64 = 5;

/// Per-file errors while the display is on a terminal, by kind: the line with its path left
/// out. The first few of a kind are printed; the rest are summed up at the end, and the log
/// file, if any, has every line.
#[derive(Default)]
struct ErrorTally {
    total: u64,
    causes: Vec<Cause>,
}

struct Cause {
    key: String,
    count: u64,
    hidden: u64,
    folders: std::collections::BTreeMap<String, u64>,
}

/// A line's quoted path, and the line with `…` in its place.
fn split_path(line: &str) -> Option<(String, &str)> {
    let start = line.find('"')?;
    let end = start + 1 + line[start + 1..].find('"')?;
    let path = &line[start + 1..end];
    if path.is_empty() {
        return None;
    }
    Some((format!("{}…{}", &line[..start + 1], &line[end..]), path))
}

fn folder_of(path: &str) -> String {
    match path.trim_end_matches('/').rsplit_once('/') {
        Some(("", _)) => "/".into(),
        Some((folder, _)) => format!("{folder}/"),
        None => "./".into(),
    }
}

impl ErrorTally {
    /// Count a diagnostic line: whether to print it now (always, unless `group`).
    fn admit(&mut self, line: &str, group: bool) -> bool {
        let Some((key, path)) = split_path(line) else { return true };
        self.total += 1;
        let at = match self.causes.iter().position(|cause| cause.key == key) {
            Some(at) => at,
            None => {
                self.causes.push(Cause { key, count: 0, hidden: 0, folders: Default::default() });
                self.causes.len() - 1
            }
        };
        let cause = &mut self.causes[at];
        cause.count += 1;
        if !group || cause.count <= SHOWN_PER_CAUSE {
            return true;
        }
        cause.hidden += 1;
        *cause.folders.entry(folder_of(path)).or_default() += 1;
        false
    }

    /// One line for each kind with errors not printed, naming the folders most of them are in.
    fn closing(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for cause in self.causes.iter().filter(|cause| cause.hidden > 0) {
            let mut folders: Vec<_> = cause.folders.iter().collect();
            folders.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
            let named: Vec<String> =
                folders.iter().take(3).map(|(folder, count)| format!("{} under {folder}", fmt_num(**count))).collect();
            let rest: u64 = folders.iter().skip(3).map(|(_, count)| **count).sum();
            let mut line = format!("{} … and {} more like it: {}", cause.key, fmt_num(cause.hidden), named.join(", "));
            if rest > 0 {
                line.push_str(&format!(", {} elsewhere", fmt_num(rest)));
            }
            lines.push(line);
        }
        if !lines.is_empty() {
            lines.push(if crate::logfile::active() {
                "xs: the log file has every line".into()
            } else {
                "xs: --log-file=FILE keeps every line".into()
            });
        }
        lines
    }

    /// What went wrong, for the closing line: `3 errors: Permission denied (13)`.
    fn summary(&self) -> Option<String> {
        let first = self.causes.first()?;
        let noun = if self.total == 1 { "error" } else { "errors" };
        if self.causes.len() > 1 {
            return Some(format!("{} {noun} of {} kinds", fmt_num(self.total), self.causes.len()));
        }
        let key = first.key.strip_prefix("xs: ").unwrap_or(&first.key);
        // The words after the path, else the words before it.
        let short = match key.rsplit_once("\": ") {
            Some((_, after)) if !after.is_empty() => after,
            _ => key.split(" \"").next().unwrap_or(key).trim_end_matches(':'),
        };
        Some(format!("{} {noun}: {short}", fmt_num(self.total)))
    }
}

fn raw(text: &str) {
    if to_sink(Stream::Stderr, text.as_bytes(), None) {
        return;
    }
    let mut stderr = io::stderr().lock();
    let _ = stderr.write_all(text.as_bytes());
    let _ = stderr.flush();
}

impl Ui {
    fn separator(&self) -> &'static str {
        if self.unicode {
            " · "
        } else {
            " | "
        }
    }

    fn progress2_line(&self, t: &Totals, now: u64, complete: bool) {
        let elapsed = (now as f64 / 1e9).max(1e-9);
        let mut rate = if complete { t.bytes as f64 / elapsed } else { self.rate_b };
        let time =
            if !complete && rate > 0.0 && t.bytes < t.bytes_total { (t.bytes_total - t.bytes) as f64 / rate } else { elapsed };
        let seconds = time as u64;
        const UNITS: [&str; 5] = ["B/s", "kB/s", "MB/s", "GB/s", "TB/s"];
        let base = human_base();
        let mut unit = 0;
        while rate >= base && unit < 4 {
            rate /= base;
            unit += 1;
        }
        let bytes = fmt_num(t.bytes);
        raw(&format!(
            "{bytes:>15} {:3}% {rate:7.2}{} {:4}:{:02}:{:02} (xfr#{}, {}-chk={}/{})\n",
            (t.frac.clamp(0.0, 1.0) * 100.0) as u32,
            UNITS[unit],
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60,
            t.files,
            if t.scanning { "ir" } else { "to" },
            t.files_total - t.files,
            t.seen
        ));
    }

    /// A `progress` event, or with `complete` (whether it succeeded, its exit code) the `done` one.
    fn json_totals(&self, t: &Totals, now: u64, complete: Option<(bool, i32)>) {
        raw(&totals_line(&self.events, self.pushing, self.dry_run, t, now, complete));
    }

    fn spinner(&mut self) -> &'static str {
        const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
        const ASCII: [&str; 4] = ["|", "/", "-", "\\"];
        self.spin += 1;
        if self.unicode {
            FRAMES[self.spin % 10]
        } else {
            ASCII[self.spin % 4]
        }
    }

    fn draw(&mut self) {
        let now = now_ns();
        let t = totals(self.pushing);
        let dt = now.saturating_sub(self.t_last) as f64 / 1e9;
        if dt >= 0.05 {
            let alpha = if self.t_last == 0 { 1.0 } else { dt.min(1.0) };
            let ib = t.bytes.saturating_sub(self.last_bytes) as f64 / dt;
            let inf = t.files.saturating_sub(self.last_files) as f64 / dt;
            self.rate_b += (ib - self.rate_b) * alpha;
            self.rate_f += (inf - self.rate_f) * alpha;
            let wire = if self.pushing { stats().wire_sent.load(Relaxed) } else { stats().wire_recv.load(Relaxed) };
            self.rate_wire += (wire.saturating_sub(self.last_wire) as f64 / dt - self.rate_wire) * alpha;
            self.last_wire = wire;
            let small = state(|state| state.small_completed.load(Relaxed));
            self.rate_small += (small.saturating_sub(self.last_small) as f64 / dt - self.rate_small) * alpha;
            self.last_small = small;
            self.last_bytes = t.bytes;
            self.last_files = t.files;
            self.t_last = now;
        }
        if self.mode == Mode::Json {
            self.json_totals(&t, now, None);
            return;
        }
        if !self.tty && self.mode == Mode::Progress2 {
            if now.saturating_sub(self.t_plain) >= 1_000_000_000 {
                self.t_plain = now;
                self.progress2_line(&t, now, false);
            }
            return;
        }
        if self.screen.is_some() {
            self.draw_screen(&t, now);
            return;
        }
        let (term_cols, term_rows) = terminal_size();
        let columns = if self.tty { term_cols.saturating_sub(1) } else { 99 };
        let theme = self.theme;
        let sep = if !theme.colored() { self.separator() } else { "  " };
        let mut total = Line::default();
        if stats().deleting.load(Relaxed) {
            let spin = self.spinner();
            total.push(Ink::Plain, " ");
            total.push(Ink::Speed, spin);
            total.push(Ink::Plain, format!(" deleting  {}", fmt_num(stats().deleted.load(Relaxed))));
        } else if t.scanning && t.files == 0 && t.bytes == 0 {
            let spin = self.spinner();
            total.push(Ink::Plain, " ");
            total.push(Ink::Spinner, spin);
            total.push(Ink::Plain, " ");
            if theme.colored() && self.unicode && columns >= 60 {
                push_pulse(&mut total, 20, now, &theme);
                total.push(Ink::Plain, "  ");
            }
            total.push(Ink::Plain, format!("scanning  {} files", fmt_num(t.seen)));
            if t.files_total > 0 {
                total.push(Ink::Plain, format!("{sep}{} to transfer (", fmt_num(t.files_total)));
                total.push(Ink::Size, fmt_size(t.bytes_total));
                total.push(Ink::Plain, ")");
            }
        } else {
            let pct = (t.frac.clamp(0.0, 1.0) * 100.0) as u32;
            let done = t.frac >= 1.0 && !t.scanning;
            let mut fields = vec![
                (
                    if done { Ink::Finished } else { Ink::Percent },
                    if self.tty { format!("{pct:>3}%") } else { format!("{pct}%") },
                ),
                (Ink::Plain, format!("{}/{} files", fmt_num(t.files), fmt_num(t.files_total))),
                (
                    Ink::Size,
                    if !theme.colored() {
                        format!("{}/{}", fmt_size(t.bytes), fmt_size(t.bytes_total))
                    } else {
                        size_pair(t.bytes, t.bytes_total)
                    },
                ),
            ];
            if self.compress {
                fields.push((Ink::Dim, format!("wire {}/s", rate_size(self.rate_wire))));
            }
            if self.pushing {
                fields.push((Ink::Dim, format!("sent {} wire", fmt_size(stats().wire_sent.load(Relaxed)))));
            }
            fields.push((Ink::Speed, format!("{}/s", rate_size(self.rate_b))));
            fields.push((Ink::Speed, format!("{} files/s", fmt_count(self.rate_f))));
            if t.scanning {
                fields.push((Ink::Dim, if self.unicode { "scanning…" } else { "scanning..." }.to_string()));
            } else if self.rate_b > 1.0 && t.bytes_total > t.bytes {
                fields.push((Ink::Eta, format!("ETA {}", fmt_eta((t.bytes_total - t.bytes) as f64 / self.rate_b))));
            }
            let between = |i: usize| match i {
                0 => "",
                1 => "  ",
                _ => sep,
            };
            // The bar takes what the fields leave, 10 to 40 columns, as pip's is 40.
            let bar_width = if self.tty && columns >= 32 {
                let mut used = 0;
                for (i, (_, field)) in fields.iter().enumerate() {
                    let need = width(between(i)) + width(field);
                    if 2 + 10 + used + need > columns {
                        fields.truncate(i.max(1));
                        break;
                    }
                    used += need;
                }
                columns.saturating_sub(2 + used).clamp(10, 40)
            } else {
                0
            };
            if bar_width > 0 {
                total.push(Ink::Plain, " ");
                push_bar(&mut total, t.frac, bar_width, &theme);
                total.push(Ink::Plain, " ");
            }
            for (i, (ink, field)) in fields.iter().enumerate() {
                if i > 0 && total.width() + width(between(i)) + width(field) > columns {
                    break;
                }
                total.push(Ink::Plain, between(i));
                total.push(*ink, field.as_str());
            }
        }
        if !self.tty {
            if now.saturating_sub(self.t_plain) >= 1_000_000_000 {
                self.t_plain = now;
                raw(&format!("{}\n", total.render(&Theme::plain(self.unicode), columns).0));
            }
            return;
        }

        let mut frame: Vec<Line> = Vec::new();
        let mut rows = MAX_ROWS.min(term_rows.saturating_sub(2));
        let snaps: Vec<Snap> = (0..SLOTS).map(sample).collect();
        let (visible, small_active) = self.rate_files(&snaps, now);
        let small = state(|state| state.small_completed.load(Relaxed));
        let show_small = rows > 0 && (self.small_shown || small_active || small > 0);
        self.small_shown = show_small;
        if show_small {
            rows -= 1;
        }
        self.rows.truncate(rows);
        // A row keeps its file while it transfers; a finished file leaves it blank until the
        // next one takes it, so the lines below never shift.
        for row in &mut self.rows {
            if let Some(index) = row.0 {
                if snaps[index].started != row.1 || !visible.contains(&index) {
                    row.0 = None;
                }
            }
        }
        for &index in &visible {
            if self.rows.iter().any(|row| row.0 == Some(index)) {
                continue;
            }
            if let Some(blank) = self.rows.iter_mut().find(|row| row.0.is_none()) {
                *blank = (Some(index), snaps[index].started);
            } else if self.rows.len() < rows {
                self.rows.push((Some(index), snaps[index].started));
            }
        }
        for row in self.rows.clone() {
            let Some(index) = row.0 else {
                frame.push(Line::new());
                continue;
            };
            frame.push(self.file_line(&snaps[index], index, columns));
        }
        if show_small {
            let mut line = Line::default();
            line.push(Ink::Plain, format!("  small files  {}{sep}", fmt_num(small)));
            line.push(Ink::Speed, format!("{} files/s", fmt_count(self.rate_small)));
            frame.push(line);
        }
        frame.push(total);
        let _ = self.region.draw(&frame);
    }

    /// Bring the speeds of the files in flight up to date: those to show, the oldest first, and
    /// whether there are others, too new for that.
    fn rate_files(&mut self, snaps: &[Snap], now: u64) -> (Vec<usize>, bool) {
        let mut visible = Vec::new();
        let mut small_active = false;
        for (index, snap) in snaps.iter().enumerate() {
            if !snap.active {
                continue;
            }
            if now <= snap.started || now - snap.started < ROW_DELAY {
                small_active = true;
                continue;
            }
            visible.push(index);
            let rate = &mut self.file_rates[index];
            if rate.started != snap.started {
                let seconds = (now - snap.started) as f64 / 1e9;
                *rate = FileRate { started: snap.started, time: now, bytes: snap.done, rate: snap.done as f64 / seconds };
            } else if now > rate.time {
                let elapsed = (now - rate.time) as f64 / 1e9;
                let current = (snap.done - rate.bytes).max(0) as f64 / elapsed;
                rate.rate += (current - rate.rate) * elapsed.min(1.0);
                rate.time = now;
                rate.bytes = snap.done;
            }
        }
        visible.sort_by_key(|&index| snaps[index].started);
        (visible, small_active)
    }

    /// The row of a file in flight.
    fn file_line(&self, snap: &Snap, index: usize, columns: usize) -> Line {
        let frac = if snap.size > 0 { snap.done as f64 / snap.size as f64 } else { 1.0 };
        let pct = format!("{:>3}%", (frac.clamp(0.0, 1.0) * 100.0) as u32);
        // Fields keep their widths, so the bar holds still while the numbers change.
        let mut tail = Line::default();
        if columns >= 95 {
            tail.push(Ink::Plain, " ");
            push_bar(&mut tail, frac, (columns / 6).clamp(16, 30), &self.theme);
            tail.push(Ink::Plain, " ");
            tail.push(Ink::Percent, pct);
            let size = snap.size.max(0) as u64;
            let sizes =
                if !self.theme.colored() { fmt_size(size) } else { size_pair(snap.done.clamp(0, snap.size.max(0)) as u64, size) };
            tail.push(Ink::Plain, "  ");
            tail.push(Ink::Size, format!("{sizes:>12}"));
        } else {
            tail.push(Ink::Plain, " ");
            tail.push(Ink::Percent, pct);
        }
        if columns >= 55 {
            let rate = self.file_rates[index].rate;
            tail.push(Ink::Plain, "  ");
            tail.push(Ink::Speed, format!("{:>8}", format!("{}/s", rate_size(rate))));
            let eta = if rate > 1.0 && snap.size > snap.done {
                format!("ETA {}", fmt_eta((snap.size - snap.done) as f64 / rate))
            } else {
                String::new()
            };
            tail.push(Ink::Plain, "  ");
            tail.push(Ink::Eta, format!("{eta:<11}"));
        }
        let name_width = columns.saturating_sub(2 + tail.width());
        let mut line = Line::default();
        line.push(Ink::Plain, format!("  {}", fit_left(&display_name(&snap.name, self.unicode), name_width, self.unicode)));
        line.0.extend(tail.0);
        line
    }

    /// One frame of `--tui`, after what its keys ask for.
    fn draw_screen(&mut self, t: &Totals, now: u64) {
        let context = crate::context::current();
        let live = &context.live;
        let Some(mut screen) = self.screen.take() else { return };
        screen.sample(t.bytes, now);
        if screen.keys(live, self.rate_b, now) {
            // Back to the usual display, which the next call draws.
            crate::tui::close();
            return;
        }
        let snaps: Vec<Snap> = (0..SLOTS).map(sample).collect();
        let (visible, _) = self.rate_files(&snaps, now);
        let (columns, rows) = terminal_size();
        let deleting = stats().deleting.load(Relaxed).then(|| stats().deleted.load(Relaxed));
        let left = t.bytes_total.saturating_sub(t.bytes);
        let going = !t.scanning && !live.paused() && left > 0 && self.rate_b > 1.0;
        let frame = crate::tui::Frame {
            columns,
            rows,
            elapsed: fmt_eta(now as f64 / 1e9),
            fraction: t.frac,
            files: (t.files, t.files_total),
            bytes: (t.bytes, t.bytes_total),
            seen: t.seen,
            scanning: t.scanning,
            deleting,
            speed: self.rate_b,
            files_speed: self.rate_f,
            wire_speed: self.rate_wire,
            eta: going.then(|| fmt_eta(left as f64 / self.rate_b)),
            errors: self.errors.summary(),
            flight: visible.iter().map(|&index| self.file_line(&snaps[index], index, columns.saturating_sub(1))).collect(),
            small: state(|state| state.small_completed.load(Relaxed)),
        };
        screen.draw(&frame, live, &self.theme, now);
        self.screen = Some(screen);
    }

    fn completion(&self, failed: bool) -> Line {
        if self.own_name {
            return self.closing_line(failed);
        }
        let t = totals(self.pushing);
        let elapsed = (now_ns() as f64 / 1e9).max(1e-9);
        let seconds = format!("{elapsed:.2}s");
        let sep = self.separator();
        let mut line = Line::default();
        line.push(Ink::Plain, " ");
        line.push(if failed { Ink::Failed } else { Ink::Ok }, if self.unicode { "✓" } else { "OK" });
        line.push(Ink::Plain, " ");
        if t.files == 0 {
            let result = if failed {
                if self.pushing {
                    "no files acknowledged"
                } else {
                    "no files completed"
                }
            } else {
                "up to date"
            };
            line.push(Ink::Plain, format!("{result}{sep}{} files checked in ", fmt_num(t.seen)));
            line.push(Ink::Eta, seconds);
        } else {
            line.push(Ink::Plain, format!("{} {}{sep}", fmt_num(t.files), if t.files == 1 { "file" } else { "files" }));
            if self.compress {
                let wire = if self.pushing { stats().wire_sent.load(Relaxed) } else { stats().wire_recv.load(Relaxed) };
                line.push(Ink::Plain, "wire ");
                line.push(Ink::Speed, format!("{}/s", rate_size(wire as f64 / elapsed)));
                line.push(Ink::Plain, sep);
            }
            line.push(Ink::Size, fmt_size(t.bytes));
            line.push(Ink::Plain, " in ");
            line.push(Ink::Eta, seconds);
            line.push(Ink::Plain, sep);
            line.push(Ink::Speed, format!("{}/s", rate_size(t.bytes as f64 / elapsed)));
            line.push(Ink::Plain, sep);
            line.push(Ink::Speed, format!("{} files/s", fmt_count(t.files as f64 / elapsed)));
        }
        if self.dry_run {
            line.push(Ink::Dim, "  (dry run)");
        }
        line
    }
}

impl Ui {
    /// The closing line under xs's own name (UX-U4): what was copied, where to, how fast, what
    /// was left alone or deleted, and what failed.
    fn closing_line(&self, failed: bool) -> Line {
        let t = totals(self.pushing);
        let stats = stats();
        let elapsed = (now_ns() as f64 / 1e9).max(1e-9);
        let seconds = format!("{elapsed:.2}s");
        let sep = self.separator();
        let deleted = stats.deleted.load(Relaxed);
        let unchanged = t.seen.saturating_sub(stats.planned_files.load(Relaxed).max(t.files));
        let mut line = Line::default();
        line.push(Ink::Plain, " ");
        line.push(if failed { Ink::Failed } else { Ink::Ok }, if self.unicode { "✓" } else { "OK" });
        line.push(Ink::Plain, " ");
        let into = self.into.as_deref().map(|into| format!(" into {into}")).unwrap_or_default();
        if t.files == 0 {
            let result = match (failed, deleted > 0) {
                (true, _) if self.pushing => "No files acknowledged",
                (true, _) => "No files copied",
                (false, true) => "Nothing to copy",
                (false, false) => "Up to date",
            };
            line.push(Ink::Plain, format!("{result}{sep}{} files checked in ", fmt_num(t.seen)));
            line.push(Ink::Eta, seconds);
        } else {
            let verb = if self.dry_run { "Would copy" } else { "Copied" };
            let noun = if t.files == 1 { "file" } else { "files" };
            line.push(Ink::Plain, format!("{verb} {} {noun}{into}{sep}", fmt_num(t.files)));
            line.push(Ink::Size, fmt_size(t.bytes));
            line.push(Ink::Plain, " in ");
            line.push(Ink::Eta, seconds);
            line.push(Ink::Plain, sep);
            line.push(Ink::Speed, format!("{}/s", rate_size(t.bytes as f64 / elapsed)));
            line.push(Ink::Plain, sep);
            line.push(Ink::Speed, format!("{} files/s", fmt_count(t.files as f64 / elapsed)));
            if self.compress {
                let wire = if self.pushing { stats.wire_sent.load(Relaxed) } else { stats.wire_recv.load(Relaxed) };
                line.push(Ink::Plain, format!("{sep}wire "));
                line.push(Ink::Speed, format!("{}/s", rate_size(wire as f64 / elapsed)));
            }
            if unchanged > 0 {
                line.push(Ink::Plain, format!("{sep}{} unchanged", fmt_num(unchanged)));
            }
        }
        if deleted > 0 {
            line.push(Ink::Plain, format!("{sep}{} deleted", fmt_num(deleted)));
        }
        if let Some(errors) = self.errors.summary() {
            line.push(Ink::Plain, sep);
            line.push(Ink::Failed, errors);
        }
        if self.dry_run {
            line.push(Ink::Dim, "  (dry run)");
        }
        line
    }
}

/// Name the folder the transfer wrote into, for the closing line.
pub fn written_into(folder: String) {
    state(|state| {
        if let Some(ui) = state.ui.lock().unwrap().as_mut() {
            ui.into = Some(folder);
        }
    });
}

/// What the display needs from the command line.
pub struct Settings {
    pub mode: Mode,
    pub pushing: bool,
    pub compress: bool,
    pub dry_run: bool,
    /// `--tui`, and what the copy is called there.
    pub full_screen: Option<Vec<u8>>,
}

/// Whether progress is on: asked for, else on when stderr is a terminal unless
/// `XSYNC_PROGRESS=0`.
pub fn wanted(explicit: Option<bool>) -> bool {
    explicit.unwrap_or_else(|| io::stderr().is_terminal() && std::env::var_os("XSYNC_PROGRESS").is_none_or(|value| value != "0"))
}

/// Start drawing; the caller has decided progress is wanted.
pub fn start(settings: Settings) {
    let term = std::env::var("TERM").unwrap_or_default();
    let dumb = term == "dumb";
    let tty = io::stderr().is_terminal() && !term.is_empty() && !dumb && settings.mode != Mode::Json;
    let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
        .unwrap_or_default()
        .to_ascii_lowercase();
    let unicode = !dumb && (locale.contains("utf-8") || locale.contains("utf8"));
    // The suite's colours, where standard error is a terminal; XS_COLORS changes them.
    let mut theme = Theme::detect(tty, ColorChoice::Auto, Some("XS_COLORS"));
    theme.unicode = unicode;
    let screen = settings.full_screen.filter(|_| tty).and_then(|title| crate::tui::Screen::open(display_name(&title, unicode)));
    let ui = Ui {
        mode: settings.mode,
        tty,
        live: tty,
        unicode,
        theme,
        region: Live::stderr(theme),
        pushing: settings.pushing,
        compress: settings.compress,
        dry_run: settings.dry_run,
        t_last: 0,
        t_plain: 0,
        last_bytes: 0,
        last_files: 0,
        last_wire: 0,
        last_small: 0,
        rate_b: 0.0,
        rate_f: 0.0,
        rate_wire: 0.0,
        rate_small: 0.0,
        spin: 0,
        rows: Vec::new(),
        small_shown: false,
        file_rates: [FileRate::default(); SLOTS],
        events: Events::new(io::sink(), "xs", env!("CARGO_PKG_VERSION"), None),
        own_name: !crate::cli::as_rsync(),
        errors: ErrorTally::default(),
        into: None,
        screen,
    };
    if ui.mode == Mode::Json {
        let direction = if ui.pushing { "push" } else { "pull" };
        let transport = crate::transport::json();
        let remote_version = state(|state| state.remote_version.get().cloned());
        let mut fields = vec![
            ("direction", direction.into()),
            ("dry_run", ui.dry_run.into()),
            ("local_version", crate::version_line().into()),
            ("remote_version", remote_version.flatten().map_or(Value::Raw("null".into()), Value::from)),
            ("protocol", crate::VERSION.into()),
        ];
        if crate::transport::info().is_some_and(|info| info.kind == crate::TransportKind::Xsh) {
            fields.push(("transport", Value::Raw(transport.clone())));
        }
        raw(&ui.events.line(Kind::Start, &fields));
        if let Some(hops) = crate::transport::relay_hops() {
            for (role, info) in hops {
                let transport = Value::Raw(crate::transport::json_info(info.as_ref()));
                raw(&ui.events.line(Kind::Connection, &[("role", role.into()), ("transport", transport)]));
            }
        } else if transport != "null" {
            raw(&ui.events.line(Kind::Connection, &[("transport", Value::Raw(transport))]));
        }
        ui.json_totals(&totals(ui.pushing), now_ns(), None);
    }
    state(|state| {
        *state.ui.lock().unwrap() = Some(ui);
        state.on.store(true, Relaxed);
    });
    let thread = std::thread::Builder::new().name("progress".into()).spawn(crate::context::wrap(|| {
        while !state(|state| state.stop.load(Relaxed)) {
            std::thread::sleep(Duration::from_millis(60));
            if state(|state| state.stop.load(Relaxed)) {
                break;
            }
            state(|state| {
                if let Some(ui) = state.ui.lock().unwrap().as_mut() {
                    ui.draw();
                }
            });
        }
    }));
    state(|state| *state.thread.lock().unwrap() = thread.ok());
}

/// Stop drawing and print the completion line (`ok`: the transfer finished, perhaps with
/// per-file errors; `code` its exit code).
pub fn stop(ok: bool, code: i32) {
    state(|state| state.stop.store(true, Relaxed));
    if let Some(thread) = state(|state| state.thread.lock().unwrap().take()) {
        let _ = thread.join();
    }
    state(|state| state.on.store(false, Relaxed));
    let Some(mut ui) = state(|state| state.ui.lock().unwrap().take()) else { return };
    let now = now_ns();
    if ui.screen.take().is_some() {
        crate::tui::close();
    }
    if ui.mode == Mode::Json {
        if !state(|state| state.done.swap(true, Relaxed)) {
            ui.json_totals(&totals(ui.pushing), now, Some((ok && code == 0, code)));
        }
        return;
    }
    if !ui.tty && ui.mode == Mode::Progress2 {
        ui.progress2_line(&totals(ui.pushing), now, true);
        return;
    }
    let mut out = String::new();
    for line in ui.errors.closing() {
        crate::logfile::line(&line);
        out.push_str(&line);
        out.push('\n');
    }
    if ok {
        // xs's own closing line says more, and is the last thing printed: it wraps, not cut.
        let columns = if ui.tty && !ui.own_name { terminal_size().0.saturating_sub(1) } else { usize::MAX };
        out.push_str(&ui.completion(code != 0).render(&ui.theme, columns).0);
        out.push('\n');
    }
    if ui.live {
        let _ = ui.region.finish(&out);
    } else {
        raw(&out);
    }
}

/// A `progress` event's line, or with `complete` (whether it succeeded, its exit code) the `done` one's.
fn totals_line(
    events: &Events<io::Sink>,
    pushing: bool,
    dry_run: bool,
    t: &Totals,
    now: u64,
    complete: Option<(bool, i32)>,
) -> String {
    let wire = if pushing { stats().wire_sent.load(Relaxed) } else { stats().wire_recv.load(Relaxed) };
    let phase = match complete {
        Some(_) => "complete",
        None if stats().deleting.load(Relaxed) => "deleting",
        None if t.scanning => "scanning",
        None => "transferring",
    };
    let mut fields: Vec<(&str, Value)> = Vec::new();
    if let Some((success, code)) = complete {
        fields.extend([("exit_code", code.into()), ("success", success.into())]);
    }
    fields.extend([
        ("elapsed_ms", (now / 1_000_000).into()),
        ("files", t.files.into()),
        ("files_total", t.files_total.into()),
        ("bytes", t.bytes.into()),
        ("bytes_total", t.bytes_total.into()),
        ("files_seen", t.seen.into()),
        ("wire_bytes", wire.into()),
        ("phase", phase.into()),
        ("deleted", stats().deleted.load(Relaxed).into()),
        ("verified", 0u64.into()),
        ("scanning", t.scanning.into()),
        ("dry_run", dry_run.into()),
    ]);
    if complete.is_some() {
        if let Some(space) = *stats().space.lock().unwrap() {
            fields.extend([("bytes_needed", space.needs.into()), ("bytes_free", space.free.into())]);
        }
        if let Some([(_, source), (_, destination)]) = crate::transport::relay_hops() {
            let source = crate::transport::json_info(source.as_ref());
            let destination = crate::transport::json_info(destination.as_ref());
            fields.push(("transports", Value::Raw(format!("{{\"source\":{source},\"destination\":{destination}}}"))));
        } else {
            fields.push(("transport", Value::Raw(crate::transport::json())));
        }
    }
    events.line(if complete.is_some() { Kind::Done } else { Kind::Progress }, &fields)
}

/// What `--metrics` shows: name, Prometheus type, what it is, and the value now.
pub(crate) fn metrics() -> Vec<(&'static str, &'static str, &'static str, f64)> {
    let context = crate::context::current();
    let stats = &context.stats;
    let t = totals(false);
    let (workers, allowed) = context.live.workers();
    let flag = |on: bool| f64::from(u8::from(on));
    vec![
        ("elapsed_seconds", "gauge", "Time since the run began.", now_ns() as f64 / 1e9),
        ("copied_files", "gauge", "Files copied so far.", t.files as f64),
        ("copied_bytes", "gauge", "Bytes of files copied so far.", t.bytes as f64),
        ("planned_files", "gauge", "Files to copy, as far as known.", t.files_total as f64),
        ("planned_bytes", "gauge", "Bytes to copy, as far as known.", t.bytes_total as f64),
        ("checked_files", "gauge", "Files looked at so far.", t.seen as f64),
        ("deleted_entries", "gauge", "Entries deleted so far.", stats.deleted.load(Relaxed) as f64),
        ("sent_bytes", "gauge", "Bytes sent to the other end.", stats.wire_sent.load(Relaxed) as f64),
        ("received_bytes", "gauge", "Bytes received from the other end.", stats.wire_recv.load(Relaxed) as f64),
        ("scanning", "gauge", "1 while folders are still being listed.", flag(t.scanning)),
        ("paused", "gauge", "1 while the copy is held.", flag(context.live.paused())),
        ("limit_bytes_per_second", "gauge", "The rate it may use; 0 for no limit.", context.live.rate() as f64),
        ("workers", "gauge", "Worker threads of this end.", workers as f64),
        ("workers_allowed", "gauge", "Worker threads that may work now.", allowed as f64),
        ("exit_code", "gauge", "The worst per-file error so far, as an exit code.", f64::from(context.code.load(Relaxed))),
    ]
}

/// The start of a `--progress=json` run that may end before its display starts (XDO-02):
/// what `complete` needs to write `start` and `done` then.
pub fn want_json(dry_run: bool) {
    state(|state| {
        state.json_wanted.get_or_init(|| dry_run);
    });
}

/// The run ends with `code`, however it ends: a `--progress=json` run writes its `done` event
/// now if it has not. Before the display started (no connection), `start` comes first; on a
/// signal, the display is stopped where it is.
pub fn complete(code: i32) {
    let Some(dry_run) = state(|state| state.json_wanted.get().copied()) else { return };
    if state(|state| state.done.swap(true, Relaxed)) {
        return;
    }
    state(|state| state.stop.store(true, Relaxed));
    // The signal thread must not wait long on a display that is writing: it tries for a while.
    let mut ui = None;
    for _ in 0..50 {
        match state(|state| state.ui.try_lock().map(|mut ui| ui.take()).map_err(drop)) {
            Ok(taken) => {
                ui = Some(taken);
                break;
            }
            Err(_) => std::thread::sleep(Duration::from_millis(4)),
        }
    }
    let now = now_ns();
    match ui {
        Some(Some(ui)) => ui.json_totals(&totals(ui.pushing), now, Some((code == 0, code))),
        Some(None) => {
            let events = Events::new(io::sink(), "xs", env!("CARGO_PKG_VERSION"), None);
            let fields = [
                ("direction", Value::Raw("null".into())),
                ("dry_run", dry_run.into()),
                ("local_version", crate::version_line().into()),
                ("remote_version", Value::Raw("null".into())),
                ("protocol", crate::VERSION.into()),
            ];
            raw(&events.line(Kind::Start, &fields));
            raw(&totals_line(&events, false, dry_run, &totals(false), now, Some((code == 0, code))));
        }
        None => {}
    }
}

/// Put the cursor back if the display hid it: for exits that skip `stop`.
pub fn restore_cursor() {
    crate::tui::close();
    x_term::live::restore_cursor();
}

/// `--stderr=all`, on the client: nothing goes to stdout.
pub fn all_to_stderr() -> bool {
    crate::context::with(|context| context.all_to_stderr.load(Relaxed))
}

/// Print `text` on stdout or stderr above the live region.
pub fn ui_write(to_stderr: bool, text: &[u8]) {
    let to_stderr = to_stderr || all_to_stderr();
    if to_sink(if to_stderr { Stream::Stderr } else { Stream::Stdout }, text, None) {
        return;
    }
    let context = crate::context::current();
    let mut guard = context.progress.ui.lock().unwrap();
    if let Some(ui) = guard.as_mut().filter(|ui| ui.live && ui.region.is_drawn()) {
        let _ = ui.region.clear();
    }
    // While the whole terminal is the display's, what would go there waits.
    let to_terminal = if to_stderr { io::stderr().is_terminal() } else { io::stdout().is_terminal() };
    if let Some(screen) = guard.as_mut().and_then(|ui| ui.screen.as_mut()).filter(|_| to_terminal) {
        if crate::tui::keep(to_stderr, text) {
            screen.say(text);
            return;
        }
    }
    if to_stderr {
        let mut stderr = io::stderr().lock();
        let _ = stderr.write_all(text);
        let _ = stderr.flush();
    } else {
        let mut stdout = io::stdout().lock();
        let _ = stdout.write_all(text);
        let _ = stdout.flush();
    }
}

/// A library run's output goes to its sink, a line at a time: whether it had one.
fn to_sink(stream: Stream, text: &[u8], code: Option<i32>) -> bool {
    crate::context::with(|context| {
        if context.sink.is_none() {
            return false;
        }
        for line in text.split(|&byte| byte == b'\n').filter(|line| !line.is_empty()) {
            context.say(Message { stream, text: String::from_utf8_lossy(line).into_owned(), code });
        }
        true
    })
}

/// A line for stderr as it is (`eprintln!` in this crate): a library run's sink gets it.
pub fn stderr_line(line: &str) {
    if !to_sink(Stream::Stderr, line.as_bytes(), None) {
        std::eprintln!("{line}");
    }
}

/// A diagnostic line on stderr, above the live region; while `--progress=json` runs, an `error`
/// event instead.
pub fn eprint(line: &str) {
    eprint_as(None, line);
}

/// As [`eprint`], for a failure that leads to rsync's exit `code`: its event says which.
pub fn eprint_code(code: i32, line: &str) {
    eprint_as(Some(code), line);
}

/// As [`eprint_code`], naming the file, side and errno in the `error` event (XDO-02).
pub fn eprint_detail(code: i32, line: &str, detail: &crate::errors::Detail) {
    crate::hints::note(line, detail);
    eprint_full(Some(code), line, Some(detail));
}

fn eprint_as(code: Option<i32>, line: &str) {
    eprint_full(code, line, None);
}

fn eprint_full(code: Option<i32>, line: &str, detail: Option<&crate::errors::Detail>) {
    crate::logfile::line(line);
    if to_sink(Stream::Stderr, format!("{line}\n").as_bytes(), code) {
        return;
    }
    let context = crate::context::current();
    let mut guard = context.progress.ui.lock().unwrap();
    if let Some(ui) = guard.as_ref().filter(|ui| ui.mode == Mode::Json) {
        let message = line.strip_prefix("xs: ").unwrap_or(line);
        let mut fields = vec![("code", Value::from(code_name(code))), ("message", message.into())];
        if let Some(code) = code {
            fields.push(("exit_code", code.into()));
        }
        let null = || Value::Raw("null".into());
        let path = detail.and_then(|detail| detail.path.as_deref());
        fields.push(("path", path.map_or_else(null, |path| Value::Raw(json_string(path)))));
        fields.push(("path_bytes_hex", path.map_or_else(null, |path| hex(path).into())));
        let side = detail.map(|detail| if detail.side == crate::errors::Side::Sender { "sender" } else { "receiver" });
        fields.push(("side", side.map_or_else(null, Value::from)));
        fields.push(("errno", detail.and_then(|detail| detail.errno).map_or_else(null, Value::from)));
        raw(&ui.events.line(Kind::Error, &fields));
        return;
    }
    // Under xs's own name errors are counted for the closing line; on a terminal only the first
    // few of a kind are printed, and a count of the rest at the end.
    let print = match guard.as_mut() {
        Some(ui) if ui.own_name => {
            let group = ui.tty;
            ui.errors.admit(line, group)
        }
        _ => true,
    };
    drop(guard);
    if print {
        ui_write(true, format!("{line}\n").as_bytes());
    }
}

/// The `code` of an error event: what rsync's exit code `code` means, in a word.
fn code_name(code: Option<i32>) -> &'static str {
    match code {
        Some(1) => "usage",
        Some(2) => "protocol",
        Some(3) => "file-selection",
        Some(4) => "unsupported",
        Some(5) => "startup",
        Some(10) => "socket",
        Some(11) => "io",
        Some(12) => "stream",
        Some(13) => "diagnostics",
        Some(14) => "ipc",
        Some(20) => "interrupted",
        Some(21) => "waitpid",
        Some(22) => "memory",
        Some(23) => "partial",
        Some(24) => "vanished",
        Some(25) => "max-delete",
        Some(30 | 35) => "timeout",
        _ => "error",
    }
}

/// Bytes sent and received on the wire, and the total size of the files seen: rsync's
/// closing log line.
pub fn wire_totals() -> (u64, u64, u64) {
    let s = stats();
    (s.wire_sent.load(Relaxed), s.wire_recv.load(Relaxed), s.bytes_seen.load(Relaxed))
}

/// Whether this run writes the suite's JSON events.
pub fn json() -> bool {
    crate::context::current().progress.ui.lock().unwrap().as_ref().is_some_and(|ui| ui.mode == Mode::Json)
}

/// An `item` event for each regular file sent (or that would be) in JSON mode.
pub fn file_event(event: &OutputEvent) {
    let context = crate::context::current();
    if !context.progress.on.load(Relaxed) || event.kind != T_REG || !matches!(event.code.first(), Some(b'>' | b'<' | b'h')) {
        return;
    }
    let guard = context.progress.ui.lock().unwrap();
    let Some(ui) = guard.as_ref().filter(|ui| ui.mode == Mode::Json) else { return };
    let path_hex = hex(&event.path);
    raw(&ui.events.line(
        Kind::Item,
        &[
            ("path", Value::Raw(json_string(&event.path))),
            ("path_bytes_hex", path_hex.into()),
            ("code", Value::Raw(json_string(&event.code))),
            ("size", event.size.into()),
            ("bytes", event.bytes.into()),
            ("dry_run", ui.dry_run.into()),
            ("xxh3_128", event.digest.map_or(Value::Raw("null".into()), |digest| hex(&digest).into())),
        ],
    ));
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn json_string(value: &[u8]) -> String {
    let mut out = String::from("\"");
    for chunk in value.utf8_chunks() {
        for c in chunk.valid().chars() {
            match c {
                '"' | '\\' => {
                    out.push('\\');
                    out.push(c);
                }
                c if (c as u32) < 32 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        for byte in chunk.invalid() {
            out.push_str(&format!("\\u{:04x}", byte));
        }
    }
    out.push('"');
    out
}

// ---------------------------------------------------------------- the summary

/// `--stats`, the `-v` summary and the dry-run plan, as `print_summary` prints them.
pub fn summary((stats, verbose): (bool, i64), dry_run: bool, human: bool) -> String {
    let s = self::stats();
    let load = |counter: &AtomicU64| counter.load(Relaxed);
    let elapsed = start_time().elapsed().as_secs_f64().max(1e-6);
    let (sent, recv) = (load(&s.wire_sent), load(&s.wire_recv));
    let total = load(&s.bytes_seen);
    let t = totals(false);
    let (xfer_files, xfer_bytes) =
        if s.acknowledged.load(Relaxed) { (load(&s.acked_files), load(&s.acked_bytes)) } else { (t.files, t.bytes) };
    let mut out = String::new();
    if stats {
        let (reg, dir, lnk, spec) = (load(&s.files_seen), load(&s.dirs_seen), load(&s.links_seen), load(&s.specials_seen));
        let (c_reg, c_dir, c_lnk, c_spec) =
            (load(&s.created_files), load(&s.created_dirs), load(&s.created_links), load(&s.created_specials));
        let extra = |count: u64, name: &str| if count > 0 { format!(", {name}: {}", fmt_num(count)) } else { String::new() };
        let matched = load(&s.matched_bytes).min(xfer_bytes);
        out.push_str(&format!(
            "\nNumber of files: {} (reg: {}, dir: {}{}{})\n",
            fmt_num(reg + dir + lnk + spec),
            fmt_num(reg),
            fmt_num(dir),
            extra(lnk, "link"),
            extra(spec, "special")
        ));
        out.push_str(&format!(
            "Number of created files: {} (reg: {}, dir: {}{}{})\n",
            fmt_num(c_reg + c_dir + c_lnk + c_spec),
            fmt_num(c_reg),
            fmt_num(c_dir),
            extra(c_lnk, "link"),
            extra(c_spec, "special")
        ));
        out.push_str(&format!("Number of deleted files: {}\n", fmt_num(load(&s.deleted))));
        out.push_str(&format!("Number of regular files transferred: {}\n", fmt_num(xfer_files)));
        out.push_str(&format!("Total file size: {} bytes\n", fmt_num(total)));
        out.push_str(&format!("Total transferred file size: {} bytes\n", fmt_num(xfer_bytes)));
        out.push_str(&format!("Literal data: {} bytes\n", fmt_num(xfer_bytes - matched)));
        out.push_str(&format!("Matched data: {} bytes\n", fmt_num(matched)));
        out.push_str(&format!("Total bytes sent: {}\n", fmt_num(sent)));
        out.push_str(&format!("Total bytes received: {}\n", fmt_num(recv)));
    }
    if verbose > 0 || stats {
        let rate = (sent + recv) as f64 / elapsed;
        let rate = if human {
            let text = fmt_size(rate as u64);
            text.strip_suffix('B').map(str::to_string).unwrap_or(text)
        } else {
            let text = format!("{rate:.2}");
            let (whole, fraction) = text.split_once('.').unwrap_or((&text, "00"));
            format!("{}.{fraction}", fmt_num(whole.parse().unwrap_or(0)))
        };
        let speedup = if sent + recv > 0 { total as f64 / (sent + recv) as f64 } else { 0.0 };
        out.push_str(&format!(
            "\nsent {} bytes  received {} bytes  {rate} bytes/sec\ntotal size is {}  speedup is {speedup:.2}{}\n",
            fmt_num(sent),
            fmt_num(recv),
            fmt_num(total),
            if dry_run { " (DRY RUN)" } else { "" }
        ));
        if let Some(hops) = crate::transport::relay_hops() {
            for (role, info) in hops {
                let description = info.as_ref().map_or_else(|| "unreported".into(), crate::transport::describe_relay_hop);
                out.push_str(&format!("{role} transport is {description}\n"));
            }
        } else if let Some(transport) = crate::transport::describe() {
            out.push_str(&format!("transport is {transport}\n"));
        }
    }
    if dry_run && verbose >= 0 {
        out.push_str(&format!(
            "would transfer {} files ({}), delete {}\n",
            fmt_num(xfer_files),
            fmt_size(xfer_bytes),
            fmt_num(load(&s.deleted))
        ));
        if let Some(Space { free, needs }) = *s.space.lock().unwrap() {
            let short = if needs > free { TOO_LITTLE } else { "" };
            out.push_str(&format!("{ROOM}{} more, and {} is free{short}\n", fmt_size(needs), fmt_size(free)));
        }
    }
    out
}

/// The dry run's line on the destination's disk, and its end when the copy would not fit.
pub(crate) const ROOM: &str = "the destination needs ";
pub(crate) const TOO_LITTLE: &str = ": too little";

/// What a server's receiver counted, as TOTALS carries it to a client that sees neither end's files.
pub(crate) fn encoded_totals() -> Vec<u8> {
    let stats = stats();
    let mut totals = xs_wire::Encoder::new();
    for counter in [
        &stats.files_seen,
        &stats.dirs_seen,
        &stats.links_seen,
        &stats.specials_seen,
        &stats.bytes_seen,
        &stats.done_files,
        &stats.done_bytes,
        &stats.matched_bytes,
    ] {
        totals.var(counter.load(Relaxed));
    }
    totals.bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_errors_are_counted_by_folder() {
        let mut tally = ErrorTally::default();
        let open = |path: &str| format!("xs: send_files failed to open \"{path}\": Permission denied (13)");
        let shown: Vec<bool> = (0..8).map(|n| tally.admit(&open(&format!("photos/2019/{n}.jpg")), true)).collect();
        assert_eq!(shown, [true, true, true, true, true, false, false, false]);
        assert!(!tally.admit(&open("photos/2020/a.jpg"), true));
        assert!(tally.admit("xs: a line with no path", true));
        assert!(tally.admit("xs: file has vanished: \"x/gone\"", true));
        assert!(ErrorTally::default().admit(&open("p/q"), false));
        let closing = tally.closing();
        assert_eq!(closing[0], "xs: send_files failed to open \"…\": Permission denied (13) … and 4 more like it: 3 under photos/2019/, 1 under photos/2020/");
        assert!(closing[1].contains("--log-file"));
        assert_eq!(closing.len(), 2);
        assert_eq!(tally.summary().as_deref(), Some("10 errors of 2 kinds"));
        let mut one = ErrorTally::default();
        one.admit(&open("a"), true);
        assert_eq!(one.summary().as_deref(), Some("1 error: Permission denied (13)"));
        let mut vanished = ErrorTally::default();
        vanished.admit("xs: file has vanished: \"x/gone\"", true);
        assert_eq!(vanished.summary().as_deref(), Some("1 error: file has vanished"));
        assert_eq!(folder_of("/a"), "/");
        assert_eq!(folder_of("a"), "./");
    }

    #[test]
    fn bars_paths_and_times_fit_their_columns() {
        assert_eq!(fit_left("a/b/c.txt", 6, false), "~c.txt");
        assert_eq!(fit_left("ab", 4, true), "ab  ");
        assert_eq!(fmt_eta(65.0), "1:05");
        assert_eq!(fmt_eta(3725.0), "1:02:05");
        assert_eq!(display_name(b"a\tb\xff", true), "a\\#011b\\#377");
        assert_eq!(json_string(b"q\"\n\xfe"), "\"q\\\"\\u000a\\u00fe\"");
    }

    fn runs(line: &Line) -> Vec<(x_term::Ink, &str)> {
        line.0.iter().map(|(ink, text)| (*ink, text.as_str())).collect()
    }

    #[test]
    fn colored_bars_are_crimson_on_grey_then_green() {
        let theme = Theme::new(x_term::Depth::TrueColor, true, x_term::Palette::Dark);
        let mut line = Line::default();
        push_bar(&mut line, 0.5, 4, &theme);
        assert_eq!(runs(&line), [(Role::Bar.into(), "━━"), (Role::Track.into(), "──")]);
        let mut line = Line::default();
        push_bar(&mut line, 0.375, 4, &theme);
        assert_eq!(runs(&line), [(Role::Bar.into(), "━╸"), (Role::Track.into(), "──")]);
        let mut line = Line::default();
        push_bar(&mut line, 1.0, 3, &theme);
        assert_eq!(runs(&line), [(Ink::Finished.into(), "━━━")]);
        // Without color the track must show by its characters.
        assert_eq!(line.render(&Theme::plain(true), 80).0, "━━━");
        let mut line = Line::default();
        push_bar(&mut line, 0.625, 4, &Theme::plain(false));
        assert_eq!(line.text(), "##>-");

        let mut pulse = Line::default();
        push_pulse(&mut pulse, 30, 0, &theme);
        assert_eq!(pulse.width(), 30);
        assert!(pulse.0.iter().all(|(ink, _)| matches!(ink, x_term::Ink::Blend(..))));

        let sgr = |ink: Ink, theme: &Theme| x_term::Ink::from(ink).sgr(theme);
        assert_eq!(x_term::Ink::Role(Role::Bar).sgr(&theme).unwrap(), "38;2;220;20;60");
        let basic = Theme::new(x_term::Depth::Basic, true, x_term::Palette::Dark);
        assert_eq!(sgr(Ink::Ok, &basic).unwrap(), "1;92");
        assert_eq!(sgr(Ink::Size, &Theme::plain(true)), None);
    }

    #[test]
    fn styled_lines_measure_and_clip_by_their_text() {
        let mut line = Line::default();
        line.push(Ink::Plain, "ab");
        line.push(Ink::Speed, "cdef");
        assert_eq!(line.width(), 6);
        assert_eq!(line.render(&Theme::plain(true), 4), ("abcd".to_string(), 4));
        let basic = Theme::new(x_term::Depth::Basic, true, x_term::Palette::Dark);
        assert_eq!(line.render(&basic, 3), ("ab\x1b[91mc\x1b[0m".to_string(), 3));
        assert_eq!(size_pair(1_500_000, 4_000_000), "1.50/4.00M");
        assert_eq!(size_pair(10, 4_000_000), "10B/4.00M");
    }
}

//! The progress display, `--stats` and the transfer summary: `src/progress.cpp` and
//! `print_summary` in `src/main.cpp`.
//!
//! Counters are process-wide and only the client draws them. On a terminal a live region on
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
}

impl Stats {
    const fn new() -> Stats {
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
        }
    }
}

pub static STATS: Stats = Stats::new();

/// An entry of the source listing, counted for `Number of files` and `Total file size`.
pub fn seen(kind: u8, size: i64) {
    let counter = match kind {
        T_REG => {
            STATS.bytes_seen.fetch_add(size.max(0) as u64, Relaxed);
            &STATS.files_seen
        }
        T_DIR => &STATS.dirs_seen,
        // rsync's total size counts a symlink's target length too.
        T_LNK => {
            STATS.bytes_seen.fetch_add(size.max(0) as u64, Relaxed);
            &STATS.links_seen
        }
        _ => &STATS.specials_seen,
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
    STATS.planned_files.fetch_add(1, Relaxed);
    STATS.planned_bytes.fetch_add(bytes, Relaxed);
}

/// The receiver's created counts, from DONE or its own.
pub fn created(files: u64, dirs: u64, links: u64, specials: u64) {
    STATS.created_files.store(files, Relaxed);
    STATS.created_dirs.store(dirs, Relaxed);
    STATS.created_links.store(links, Relaxed);
    STATS.created_specials.store(specials, Relaxed);
}

fn start_time() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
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

static SLOT_TABLE: [Slot; SLOTS] = [const {
    Slot { active: AtomicBool::new(false), done: AtomicI64::new(0), meta: Mutex::new(SlotMeta { name: Vec::new(), size: 0, started: 0 }) }
}; SLOTS];
static CLAIM: Mutex<()> = Mutex::new(());
static SMALL_COMPLETED: AtomicU64 = AtomicU64::new(0);
static ON: AtomicBool = AtomicBool::new(false);

/// A file shown in flight while this lives; one that finished within 200 ms counts toward
/// the `small files` row instead.
pub struct FileSlot(Option<usize>);

impl FileSlot {
    pub fn claim(name: &[u8], size: i64) -> FileSlot {
        if !ON.load(Relaxed) {
            return FileSlot(None);
        }
        let _claim = CLAIM.lock().unwrap();
        for (index, slot) in SLOT_TABLE.iter().enumerate() {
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
            SLOT_TABLE[index].done.fetch_add(bytes as i64, Relaxed);
        }
    }
}

impl Drop for FileSlot {
    fn drop(&mut self) {
        let Some(index) = self.0 else { return };
        let slot = &SLOT_TABLE[index];
        let meta = slot.meta.lock().unwrap();
        if now_ns().saturating_sub(meta.started) < ROW_DELAY {
            SMALL_COMPLETED.fetch_add(1, Relaxed);
        }
        slot.active.store(false, Relaxed);
    }
}

/// A file small enough to go whole, done at once.
pub fn small_file_done() {
    if ON.load(Relaxed) {
        SMALL_COMPLETED.fetch_add(1, Relaxed);
    }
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
    STATS.done_bytes.fetch_add(bytes, Relaxed);
    if let Some(index) = SENDING.with(Cell::get) {
        SLOT_TABLE[index].done.fetch_add(bytes as i64, Relaxed);
    }
}

// ---------------------------------------------------------------- wire counting

/// A pipe end whose bytes count toward `Total bytes sent` / `received`.
pub struct Counted<T>(pub T);

impl<T: Read> Read for Counted<T> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(buf)?;
        STATS.wire_recv.fetch_add(n as u64, Relaxed);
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
        STATS.wire_sent.fetch_add(n as u64, Relaxed);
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

/// Columns a character takes: 0 for controls and combining marks, 2 for wide CJK and emoji.
fn char_width(c: char) -> usize {
    let code = c as u32;
    if code < 0x20 || (0x7f..0xa0).contains(&code) || (0x300..0x370).contains(&code) || (0x200b..0x2010).contains(&code) {
        return 0;
    }
    let wide = (0x1100..=0x115f).contains(&code)
        || (0x2e80..=0xa4cf).contains(&code)
        || (0xac00..=0xd7a3).contains(&code)
        || (0xf900..=0xfaff).contains(&code)
        || (0xfe30..=0xfe4f).contains(&code)
        || (0xff00..=0xff60).contains(&code)
        || (0xffe0..=0xffe6).contains(&code)
        || (0x1f300..=0x1f64f).contains(&code)
        || (0x1f900..=0x1f9ff).contains(&code)
        || (0x20000..=0x3fffd).contains(&code);
    if wide {
        2
    } else {
        1
    }
}

fn width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

fn clip(text: &str, columns: usize) -> String {
    let mut used = 0;
    let mut out = String::new();
    for c in text.chars() {
        let w = char_width(c);
        if used + w > columns {
            break;
        }
        used += w;
        out.push(c);
    }
    out
}

/// The tail of a path that fits `w` columns, padded to `w`.
fn fit_left(text: &str, w: usize, unicode: bool) -> String {
    if w == 0 {
        return String::new();
    }
    let have = width(text);
    if have <= w {
        return format!("{text}{}", " ".repeat(w - have));
    }
    let mut used = 1;
    let mut tail: Vec<char> = Vec::new();
    for c in text.chars().rev() {
        let cw = char_width(c);
        if used + cw > w {
            break;
        }
        used += cw;
        tail.push(c);
    }
    tail.reverse();
    let tail: String = tail.into_iter().collect();
    format!("{}{tail}{}", if unicode { "…" } else { "~" }, " ".repeat(w - used))
}

/// A path for a row: valid UTF-8 as it is, controls and other bytes as `\#ooo`.
fn display_name(name: &[u8], unicode: bool) -> String {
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

fn bar(frac: f64, w: usize, unicode: bool) -> String {
    let frac = frac.clamp(0.0, 1.0);
    let full = (frac * w as f64) as usize;
    let mut out = String::new();
    for _ in 0..full {
        out.push_str(if unicode { "━" } else { "#" });
    }
    if full < w {
        out.push_str(if !unicode {
            ">"
        } else if frac * w as f64 - full as f64 >= 0.5 {
            "╸"
        } else {
            "─"
        });
        for _ in full + 1..w {
            out.push_str(if unicode { "─" } else { "-" });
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

/// The colors a terminal takes: none (`NO_COLOR`, a pipe, `TERM=dumb`), the 16 basic ones,
/// the 256 of xterm-256color, or 24-bit (`COLORTERM=truecolor`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Palette {
    None,
    Basic,
    Ansi256,
    TrueColor,
}

impl Palette {
    fn detect(tty: bool, term: &str) -> Palette {
        if !tty || std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty()) {
            return Palette::None;
        }
        let colorterm = std::env::var("COLORTERM").unwrap_or_default().to_ascii_lowercase();
        if colorterm == "truecolor" || colorterm == "24bit" {
            Palette::TrueColor
        } else if term.contains("256") || term.contains("direct") {
            Palette::Ansi256
        } else {
            Palette::Basic
        }
    }
}

/// The colors, after NERV's screens in Evangelion: a hot red bar on a dark crimson track
/// that turns EVA-01 green when complete, sizes in warning amber, speeds red, times in
/// Unit-01 purple.
const NERV_RED: (u8, u8, u8) = (255, 28, 52);
const EVA_GREEN: (u8, u8, u8) = (140, 255, 46);
const CRIMSON: (u8, u8, u8) = (72, 10, 24);
const AMBER: (u8, u8, u8) = (255, 140, 0);
const ALERT_RED: (u8, u8, u8) = (255, 82, 82);
const UNIT01_PURPLE: (u8, u8, u8) = (176, 112, 255);
const BAR_COMPLETE: (u8, u8, u8) = NERV_RED;
const BAR_FINISHED: (u8, u8, u8) = EVA_GREEN;
const BAR_BACK: (u8, u8, u8) = CRIMSON;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Ink {
    Plain,
    Dim,
    Complete,
    Finished,
    Back,
    Size,
    Speed,
    Eta,
    Percent,
    Spinner,
    Ok,
    Failed,
    /// A step of the pulse that runs along the bar while the total is unknown: 0 is the
    /// track's color, 1 the bar's.
    Pulse(f32),
}

fn rgb_sgr(palette: Palette, (r, g, b): (u8, u8, u8)) -> String {
    match palette {
        Palette::TrueColor => format!("38;2;{r};{g};{b}"),
        _ => format!("38;5;{}", nearest_256(r, g, b)),
    }
}

/// The xterm-256 color nearest `r g b`: from the 6x6x6 cube or the grey ramp.
fn nearest_256(r: u8, g: u8, b: u8) -> u8 {
    const LEVELS: [i32; 6] = [0, 95, 135, 175, 215, 255];
    let level = |v: u8| (0..6).min_by_key(|&i| (LEVELS[i] - v as i32).abs()).unwrap();
    let (ri, gi, bi) = (level(r), level(g), level(b));
    let cube = (LEVELS[ri], LEVELS[gi], LEVELS[bi]);
    let average = (r as i32 + g as i32 + b as i32) / 3;
    let grey_index = ((average - 8).max(0) / 10).min(23);
    let grey = 8 + grey_index * 10;
    let distance = |(cr, cg, cb): (i32, i32, i32)| {
        (cr - r as i32).pow(2) + (cg - g as i32).pow(2) + (cb - b as i32).pow(2)
    };
    if distance((grey, grey, grey)) < distance(cube) {
        232 + grey_index as u8
    } else {
        16 + 36 * ri as u8 + 6 * gi as u8 + bi as u8
    }
}

fn blend(from: (u8, u8, u8), to: (u8, u8, u8), amount: f32) -> (u8, u8, u8) {
    let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * amount).round() as u8;
    (mix(from.0, to.0), mix(from.1, to.1), mix(from.2, to.2))
}

impl Ink {
    fn sgr(self, palette: Palette) -> Option<String> {
        if palette == Palette::None {
            return None;
        }
        // Each ink's 24-bit color, and its nearest of the 16 basic ones.
        let (rgb, basic, bold) = match self {
            Ink::Plain => return None,
            Ink::Dim => return Some("2".into()),
            Ink::Complete | Ink::Percent => (BAR_COMPLETE, "91", false),
            Ink::Finished => (BAR_FINISHED, "92", false),
            Ink::Back => (BAR_BACK, "31", false),
            Ink::Size => (AMBER, "33", false),
            Ink::Speed => (ALERT_RED, "31", false),
            Ink::Eta => (UNIT01_PURPLE, "35", false),
            Ink::Spinner => (NERV_RED, "91", false),
            Ink::Ok => (EVA_GREEN, "92", true),
            Ink::Failed => (NERV_RED, "91", true),
            Ink::Pulse(amount) => (blend(BAR_BACK, BAR_COMPLETE, amount), if amount >= 0.5 { "91" } else { "31" }, false),
        };
        let color = if palette == Palette::Basic { basic.to_string() } else { rgb_sgr(palette, rgb) };
        Some(if bold { format!("1;{color}") } else { color })
    }
}

/// A line of the display as colored runs, measured and clipped by its text alone.
#[derive(Default)]
struct Line(Vec<(Ink, String)>);

impl Line {
    fn push(&mut self, ink: Ink, text: impl Into<String>) {
        let text = text.into();
        if text.is_empty() {
            return;
        }
        match self.0.last_mut() {
            Some((last, run)) if *last == ink => run.push_str(&text),
            _ => self.0.push((ink, text)),
        }
    }

    fn width(&self) -> usize {
        self.0.iter().map(|(_, text)| width(text)).sum()
    }

    /// The line in `palette`, cut to `columns`, and the columns it takes.
    fn render(&self, palette: Palette, columns: usize) -> (String, usize) {
        let mut out = String::new();
        let mut used = 0;
        for (ink, text) in &self.0 {
            let room = columns - used;
            let text = if width(text) > room { clip(text, room) } else { text.clone() };
            if text.is_empty() {
                break;
            }
            used += width(&text);
            match ink.sgr(palette) {
                Some(sgr) => out.push_str(&format!("\x1b[{sgr}m{text}\x1b[0m")),
                None => out.push_str(&text),
            }
            if used >= columns {
                break;
            }
        }
        (out, used)
    }
}

/// The bar for `frac` done, `w` columns. In color it is rich's: `━` runs, pink then green
/// when full, on a grey track, with a half cell (`╸` / `╺`) at the edge. Without color the
/// track needs other characters to show: `━━╸───`, or `##>--` in ASCII.
fn push_bar(line: &mut Line, frac: f64, w: usize, unicode: bool, palette: Palette) {
    if palette == Palette::None || !unicode {
        line.push(Ink::Plain, bar(frac, w, unicode));
        return;
    }
    let frac = frac.clamp(0.0, 1.0);
    let halves = (frac * w as f64 * 2.0) as usize;
    let (full, half) = (halves / 2, halves % 2);
    let ink = if frac >= 1.0 { Ink::Finished } else { Ink::Complete };
    line.push(ink, "━".repeat(full));
    if half == 1 {
        line.push(ink, "╸");
    }
    let mut rest = w.saturating_sub(full + half);
    if rest > 0 && half == 0 && full > 0 {
        line.push(Ink::Back, "╺");
        rest -= 1;
    }
    line.push(Ink::Back, "━".repeat(rest));
}

/// While the size is unknown, a soft pink pulse runs along the track (rich's pulse: a
/// cosine fade 20 cells long, moving 15 cells a second).
fn push_pulse(line: &mut Line, w: usize, now: u64) {
    const SIZE: usize = 20;
    let offset = ((now as f64 / 1e9) * 15.0) as usize % SIZE;
    for i in 0..w {
        let position = ((i + SIZE - offset) % SIZE) as f32 / SIZE as f32;
        let amount = 0.5 - (position * std::f32::consts::TAU).cos() / 2.0;
        // Quantized, so neighbouring cells share a run and the frame stays small.
        line.push(Ink::Pulse((amount * 8.0).round() / 8.0), "━");
    }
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
    let slot = &SLOT_TABLE[index];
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
    let acked = STATS.acknowledged.load(Relaxed);
    let (files, bytes) = if acked {
        (STATS.acked_files.load(Relaxed), STATS.acked_bytes.load(Relaxed))
    } else {
        (STATS.done_files.load(Relaxed), STATS.done_bytes.load(Relaxed))
    };
    let files_total = STATS.planned_files.load(Relaxed).max(files);
    let bytes_total = STATS.planned_bytes.load(Relaxed).max(bytes);
    let scanning = !STATS.scan_done.load(Relaxed);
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
    Totals { files, files_total, bytes, bytes_total, seen: STATS.files_seen.load(Relaxed), scanning, frac }
}

struct Ui {
    mode: Mode,
    tty: bool,
    live: bool,
    unicode: bool,
    palette: Palette,
    pushing: bool,
    compress: bool,
    dry_run: bool,
    drawn_widths: Vec<usize>,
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
}

static UI: Mutex<Option<Ui>> = Mutex::new(None);
static STOP: AtomicBool = AtomicBool::new(false);
static THREAD: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);
static CURSOR_HIDDEN: AtomicBool = AtomicBool::new(false);

fn raw(text: &str) {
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

    fn erase(&mut self, out: &mut String) {
        if self.drawn_widths.is_empty() {
            return;
        }
        let (cols, term_rows) = terminal_size();
        let rows: usize = self.drawn_widths.iter().map(|&w| w.div_ceil(cols.max(1)).max(1)).sum();
        let rows = rows.min(term_rows.saturating_sub(1).max(1));
        out.push('\r');
        if rows > 1 {
            out.push_str(&format!("\x1b[{}A", rows - 1));
        }
        out.push_str("\x1b[J");
        self.drawn_widths.clear();
    }

    fn progress2_line(&self, t: &Totals, now: u64, complete: bool) {
        let elapsed = (now as f64 / 1e9).max(1e-9);
        let mut rate = if complete { t.bytes as f64 / elapsed } else { self.rate_b };
        let time = if !complete && rate > 0.0 && t.bytes < t.bytes_total {
            (t.bytes_total - t.bytes) as f64 / rate
        } else {
            elapsed
        };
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

    fn json_totals(&self, t: &Totals, now: u64, complete: Option<(bool, Option<i32>)>) {
        let wire = if self.pushing { STATS.wire_sent.load(Relaxed) } else { STATS.wire_recv.load(Relaxed) };
        let phase = match complete {
            Some(_) => "complete",
            None if STATS.deleting.load(Relaxed) => "deleting",
            None if t.scanning => "scanning",
            None => "transferring",
        };
        let mut out = format!(
            "{{\"type\":\"{}\",\"elapsed_ms\":{},\"files\":{},\"files_total\":{},\"bytes\":{},\"bytes_total\":{},\"files_seen\":{},\"wire_bytes\":{},\"phase\":\"{phase}\",\"deleted\":{},\"verified\":0,\"scanning\":{},\"dry_run\":{}",
            if complete.is_some() { "complete" } else { "progress" },
            now / 1_000_000,
            t.files,
            t.files_total,
            t.bytes,
            t.bytes_total,
            t.seen,
            wire,
            STATS.deleted.load(Relaxed),
            t.scanning,
            self.dry_run
        );
        if let Some((success, code)) = complete {
            out.push_str(&format!(
                ",\"success\":{success},\"exit_code\":{},\"transport\":{}",
                code.map_or_else(|| "null".to_string(), |code| code.to_string()),
                crate::transport::json()
            ));
        }
        out.push_str("}\n");
        raw(&out);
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
            let wire = if self.pushing { STATS.wire_sent.load(Relaxed) } else { STATS.wire_recv.load(Relaxed) };
            self.rate_wire += (wire.saturating_sub(self.last_wire) as f64 / dt - self.rate_wire) * alpha;
            self.last_wire = wire;
            let small = SMALL_COMPLETED.load(Relaxed);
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
        let (term_cols, term_rows) = terminal_size();
        let columns = if self.tty { term_cols.saturating_sub(1) } else { 99 };
        let palette = self.palette;
        let sep = if palette == Palette::None { self.separator() } else { "  " };
        let mut total = Line::default();
        if STATS.deleting.load(Relaxed) {
            let spin = self.spinner();
            total.push(Ink::Plain, " ");
            total.push(Ink::Speed, spin);
            total.push(Ink::Plain, format!(" deleting  {}", fmt_num(STATS.deleted.load(Relaxed))));
        } else if t.scanning && t.files == 0 && t.bytes == 0 {
            let spin = self.spinner();
            total.push(Ink::Plain, " ");
            total.push(Ink::Spinner, spin);
            total.push(Ink::Plain, " ");
            if palette != Palette::None && self.unicode && columns >= 60 {
                push_pulse(&mut total, 20, now);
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
                (if done { Ink::Finished } else { Ink::Percent }, if self.tty { format!("{pct:>3}%") } else { format!("{pct}%") }),
                (Ink::Plain, format!("{}/{} files", fmt_num(t.files), fmt_num(t.files_total))),
                (
                    Ink::Size,
                    if palette == Palette::None {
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
                fields.push((Ink::Dim, format!("sent {} wire", fmt_size(STATS.wire_sent.load(Relaxed)))));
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
                push_bar(&mut total, t.frac, bar_width, self.unicode, palette);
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
                raw(&format!("{}\n", total.render(Palette::None, columns).0));
            }
            return;
        }

        let mut out = String::from("\x1b[?2026h");
        self.erase(&mut out);
        let mut rows = MAX_ROWS.min(term_rows.saturating_sub(2));
        let snaps: Vec<Snap> = (0..SLOTS).map(sample).collect();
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
        let small = SMALL_COMPLETED.load(Relaxed);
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
                out.push('\n');
                self.drawn_widths.push(0);
                continue;
            };
            let snap = &snaps[index];
            let frac = if snap.size > 0 { snap.done as f64 / snap.size as f64 } else { 1.0 };
            let pct = format!("{:>3}%", (frac.clamp(0.0, 1.0) * 100.0) as u32);
            // Fields keep their widths, so the bar holds still while the numbers change.
            let mut tail = Line::default();
            if columns >= 95 {
                tail.push(Ink::Plain, " ");
                push_bar(&mut tail, frac, (columns / 6).clamp(16, 30), self.unicode, palette);
                tail.push(Ink::Plain, " ");
                tail.push(Ink::Percent, pct);
                let size = snap.size.max(0) as u64;
                let sizes = if palette == Palette::None {
                    fmt_size(size)
                } else {
                    size_pair(snap.done.clamp(0, snap.size.max(0)) as u64, size)
                };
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
            let (text, used) = line.render(palette, columns);
            self.drawn_widths.push(used);
            out.push_str(&text);
            out.push('\n');
        }
        if show_small {
            let mut line = Line::default();
            line.push(Ink::Plain, format!("  small files  {}{sep}", fmt_num(small)));
            line.push(Ink::Speed, format!("{} files/s", fmt_count(self.rate_small)));
            let (text, used) = line.render(palette, columns);
            self.drawn_widths.push(used);
            out.push_str(&text);
            out.push('\n');
        }
        let (text, used) = total.render(palette, columns);
        out.push_str(&text);
        self.drawn_widths.push(used);
        out.push_str("\x1b[?2026l");
        raw(&out);
    }

    fn completion(&self, failed: bool) -> Line {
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
                let wire = if self.pushing { STATS.wire_sent.load(Relaxed) } else { STATS.wire_recv.load(Relaxed) };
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

/// What the display needs from the command line.
pub struct Settings {
    pub mode: Mode,
    pub pushing: bool,
    pub compress: bool,
    pub dry_run: bool,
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
    let ui = Ui {
        mode: settings.mode,
        tty,
        live: tty,
        unicode,
        palette: Palette::detect(tty, &term),
        pushing: settings.pushing,
        compress: settings.compress,
        dry_run: settings.dry_run,
        drawn_widths: Vec::new(),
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
    };
    if ui.mode == Mode::Json {
        ui.json_totals(&totals(ui.pushing), now_ns(), None);
    }
    if tty {
        CURSOR_HIDDEN.store(true, Relaxed);
        raw("\x1b[?25l");
    }
    *UI.lock().unwrap() = Some(ui);
    ON.store(true, Relaxed);
    let thread = std::thread::Builder::new().name("progress".into()).spawn(|| {
        while !STOP.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(60));
            if STOP.load(Relaxed) {
                break;
            }
            if let Some(ui) = UI.lock().unwrap().as_mut() {
                ui.draw();
            }
        }
    });
    *THREAD.lock().unwrap() = thread.ok();
}

/// Stop drawing and print the completion line (`ok`: the transfer finished, perhaps with
/// per-file errors; `code` its exit code).
pub fn stop(ok: bool, code: i32) {
    STOP.store(true, Relaxed);
    if let Some(thread) = THREAD.lock().unwrap().take() {
        let _ = thread.join();
    }
    ON.store(false, Relaxed);
    let Some(mut ui) = UI.lock().unwrap().take() else { return };
    let now = now_ns();
    if ui.mode == Mode::Json {
        ui.json_totals(&totals(ui.pushing), now, Some((ok && code == 0, (ok || code != 0).then_some(code))));
        return;
    }
    if !ui.tty && ui.mode == Mode::Progress2 {
        ui.progress2_line(&totals(ui.pushing), now, true);
        return;
    }
    let mut out = String::new();
    if ui.live {
        ui.erase(&mut out);
        out.push_str("\x1b[?25h");
        CURSOR_HIDDEN.store(false, Relaxed);
    }
    if ok {
        let columns = if ui.tty { terminal_size().0.saturating_sub(1) } else { usize::MAX };
        out.push_str(&ui.completion(code != 0).render(ui.palette, columns).0);
        out.push('\n');
    }
    raw(&out);
}

/// Put the cursor back if the display hid it: for exits that skip `stop`.
pub fn restore_cursor() {
    if CURSOR_HIDDEN.swap(false, Relaxed) {
        raw("\x1b[?25h\n");
    }
}

/// Print `text` on stdout or stderr above the live region.
pub fn ui_write(to_stderr: bool, text: &[u8]) {
    let mut guard = UI.lock().unwrap();
    if let Some(ui) = guard.as_mut().filter(|ui| ui.live && !ui.drawn_widths.is_empty()) {
        let mut out = String::new();
        ui.erase(&mut out);
        raw(&out);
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

/// A diagnostic line on stderr, above the live region.
pub fn eprint(line: &str) {
    ui_write(true, format!("{line}\n").as_bytes());
    crate::logfile::line(line);
}

/// Bytes sent and received on the wire, and the total size of the files seen: rsync's
/// closing log line.
pub fn wire_totals() -> (u64, u64, u64) {
    let s = &STATS;
    (s.wire_sent.load(Relaxed), s.wire_recv.load(Relaxed), s.bytes_seen.load(Relaxed))
}

/// A `file` record for each regular file sent (or that would be) in JSON mode.
pub fn file_event(event: &OutputEvent) {
    if !ON.load(Relaxed) || event.kind != T_REG || !matches!(event.code.first(), Some(b'>' | b'<' | b'h')) {
        return;
    }
    let guard = UI.lock().unwrap();
    let Some(ui) = guard.as_ref().filter(|ui| ui.mode == Mode::Json) else { return };
    let hex: String = event.path.iter().map(|byte| format!("{byte:02x}")).collect();
    raw(&format!(
        "{{\"type\":\"file\",\"path\":{},\"path_bytes_hex\":\"{hex}\",\"code\":{},\"size\":{},\"bytes\":{},\"dry_run\":{}}}\n",
        json_string(&event.path),
        json_string(&event.code),
        event.size,
        event.bytes,
        ui.dry_run
    ));
}

fn json_string(value: &[u8]) -> String {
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
pub fn summary(stats: bool, verbose: i64, dry_run: bool, human: bool) -> String {
    let s = &STATS;
    let load = |counter: &AtomicU64| counter.load(Relaxed);
    let elapsed = start_time().elapsed().as_secs_f64().max(1e-6);
    let (sent, recv) = (load(&s.wire_sent), load(&s.wire_recv));
    let total = load(&s.bytes_seen);
    let t = totals(false);
    let (xfer_files, xfer_bytes) = if s.acknowledged.load(Relaxed) {
        (load(&s.acked_files), load(&s.acked_bytes))
    } else {
        (t.files, t.bytes)
    };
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
        if let Some(transport) = crate::transport::describe() {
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
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bars_paths_and_times_fit_their_columns() {
        assert_eq!(bar(0.5, 4, false), "##>-");
        assert_eq!(bar(1.0, 3, true), "━━━");
        assert_eq!(bar(0.0, 3, true), "───");
        assert_eq!(fit_left("a/b/c.txt", 6, false), "~c.txt");
        assert_eq!(fit_left("ab", 4, true), "ab  ");
        assert_eq!(fmt_eta(65.0), "1:05");
        assert_eq!(fmt_eta(3725.0), "1:02:05");
        assert_eq!(clip("日本語", 5), "日本");
        assert_eq!(display_name(b"a\tb\xff", true), "a\\#011b\\#377");
        assert_eq!(json_string(b"q\"\n\xfe"), "\"q\\\"\\u000a\\u00fe\"");
    }

    fn runs(line: &Line) -> Vec<(Ink, &str)> {
        line.0.iter().map(|(ink, text)| (*ink, text.as_str())).collect()
    }

    #[test]
    fn colored_bars_are_red_on_crimson_then_green() {
        let mut line = Line::default();
        push_bar(&mut line, 0.5, 4, true, Palette::TrueColor);
        assert_eq!(runs(&line), [(Ink::Complete, "━━"), (Ink::Back, "╺━")]);
        let mut line = Line::default();
        push_bar(&mut line, 0.375, 4, true, Palette::Ansi256);
        assert_eq!(runs(&line), [(Ink::Complete, "━╸"), (Ink::Back, "━━")]);
        let mut line = Line::default();
        push_bar(&mut line, 1.0, 3, true, Palette::Basic);
        assert_eq!(runs(&line), [(Ink::Finished, "━━━")]);
        // Without color the track must show by its characters.
        let mut line = Line::default();
        push_bar(&mut line, 0.5, 4, true, Palette::None);
        assert_eq!(runs(&line), [(Ink::Plain, "━━──")]);

        let mut pulse = Line::default();
        push_pulse(&mut pulse, 30, 0);
        assert_eq!(pulse.width(), 30);
        assert!(pulse.0.iter().all(|(ink, _)| matches!(ink, Ink::Pulse(_))));

        assert_eq!(Ink::Complete.sgr(Palette::TrueColor).unwrap(), "38;2;255;28;52");
        assert_eq!(Ink::Complete.sgr(Palette::Ansi256).unwrap(), "38;5;197");
        assert_eq!(Ink::Back.sgr(Palette::Ansi256).unwrap(), "38;5;52");
        assert_eq!(Ink::Finished.sgr(Palette::Ansi256).unwrap(), "38;5;118");
        assert_eq!(Ink::Ok.sgr(Palette::Basic).unwrap(), "1;92");
        assert_eq!(Ink::Size.sgr(Palette::None), None);
    }

    #[test]
    fn styled_lines_measure_and_clip_by_their_text() {
        let mut line = Line::default();
        line.push(Ink::Plain, "ab");
        line.push(Ink::Speed, "cdef");
        assert_eq!(line.width(), 6);
        assert_eq!(line.render(Palette::None, 4), ("abcd".to_string(), 4));
        assert_eq!(line.render(Palette::Basic, 3), ("ab\x1b[31mc\x1b[0m".to_string(), 3));
        assert_eq!(size_pair(1_500_000, 4_000_000), "1.50/4.00M");
        assert_eq!(size_pair(10, 4_000_000), "10B/4.00M");
    }
}

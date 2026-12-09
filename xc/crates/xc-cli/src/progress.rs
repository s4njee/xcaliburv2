//! Terminal rendering of the engine's progress reports, in the manner of
//! later pip: a header naming the job, a spinner row for the current
//! entry, and a heavy-line bar for the total, crimson while it runs. When
//! the job ends, the bar stays, filled and green, above a summary. Not on
//! a terminal, it prints a pair of log lines now and then instead.

use crate::theme::{Role, Theme};
use console::{Term, measure_text_width, truncate_str};
use indicatif::{MultiProgress, ProgressBar, ProgressDrawTarget, ProgressStyle};
use std::cell::RefCell;
use std::io::{self, IsTerminal, Write};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};
use xc_core::progress::{EntryOutcome, Event, Meter, Observer, Phase, Progress};

static VERBOSITY: OnceLock<(bool, u8)> = OnceLock::new();

pub fn configure(quiet: bool, verbose: u8) {
    let _ = VERBOSITY.set((quiet, verbose));
}

pub fn quiet() -> bool {
    VERBOSITY.get().is_some_and(|&(quiet, _)| quiet)
}

pub fn verbose() -> u8 {
    VERBOSITY.get().map_or(0, |&(_, verbose)| verbose)
}

const FRAME: Duration = Duration::from_millis(80);
const LOG_INTERVAL: Duration = Duration::from_millis(750);
const PLAIN_INTERVAL: Duration = Duration::from_secs(3);
const CI_PROGRESS_LIMIT: u8 = 84;
/// The bar's widest and narrowest; pip's is 40.
const MAX_BAR: usize = 40;
const MIN_BAR: usize = 10;
/// The total row starts under the entry's name.
const INDENT: &str = "    ";
/// Columns that a log line's entry and total rows may use.
const LOG_WIDTH: usize = 100;

#[derive(Clone, Copy, Debug, Default, clap::ValueEnum)]
pub enum Mode {
    /// Show a live display when stderr is a terminal.
    #[default]
    Auto,
    /// Also log progress when stderr is redirected.
    Always,
    /// Print periodic, screen-reader-friendly sentences without redraws.
    Plain,
    /// Do not show progress.
    Never,
    #[value(skip)]
    Summary,
}

fn env_flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|s| !s.is_empty() && s != "0" && !s.eq_ignore_ascii_case("false"))
}

pub fn enabled(mode: Mode) -> bool {
    !quiet()
        && !matches!(mode, Mode::Never)
        && (io::stderr().is_terminal()
            || matches!(mode, Mode::Always | Mode::Plain)
            || env_flag("CI")
            || env_flag("GITHUB_ACTIONS"))
}

/// Avoid redraws while page or member data is going to the terminal.
pub fn only_summary(mode: Mode) -> Mode {
    if enabled(mode) {
        Mode::Summary
    } else {
        Mode::Never
    }
}

/// The counters that make sense for this job. Archive scanners and readers
/// count archive input, not the decompressed bytes of each entry.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Compression,
    Decompression,
    Archive,
    Extraction,
    Inspection,
    Members,
}

impl Kind {
    fn counts_archive(self) -> bool {
        matches!(self, Self::Archive | Self::Extraction | Self::Inspection)
    }

    fn count(self, count: u64) -> Option<String> {
        let unit = match (self, count) {
            (Self::Archive | Self::Extraction | Self::Inspection, 1) => "entry",
            (Self::Archive | Self::Extraction | Self::Inspection, _) => "entries",
            (Self::Members, 1) => "member",
            (Self::Members, _) => "members",
            _ => return None,
        };
        Some(format!("{count} {unit}"))
    }
}

/// What the job is, for its header and summary.
pub struct Job {
    /// Shown while it runs, such as "Creating".
    pub doing: &'static str,
    /// Shown when it is done, such as "Created".
    pub done: &'static str,
    /// The path the job primarily operates on.
    pub target: String,
    /// An additional path, with its preposition (for example, "into out/").
    pub context: Option<(&'static str, String)>,
    pub kind: Kind,
}

/// Renders progress on standard error. Dropping the last handle clears the
/// live rows.
struct Terminal(Mutex<State>);

thread_local! {
    static CURRENT: RefCell<Option<Weak<Terminal>>> = const { RefCell::new(None) };
}

pub fn warning_line(message: String) {
    if let Some(terminal) = CURRENT.with(|slot| slot.borrow().as_ref().and_then(Weak::upgrade)) {
        terminal.with(|state| state.line(message));
    } else {
        let _ = writeln!(io::stderr().lock(), "{message}");
    }
}

/// One command's display. The command, not an intermediate engine phase,
/// decides when it has succeeded and can print its summary.
pub struct Display {
    progress: Progress,
    terminal: Option<Arc<Terminal>>,
    started: Instant,
    previous: Option<Weak<Terminal>>,
}

impl Display {
    pub fn progress(&self) -> &Progress {
        &self.progress
    }

    pub fn decision(&self, message: impl FnOnce() -> String) {
        if verbose() >= 2 {
            if let Some(terminal) = &self.terminal {
                terminal.with(|s| s.verbose_line(message()));
            }
        }
    }

    pub fn clear_live_rows(&self) {
        if let Some(terminal) = &self.terminal {
            terminal.with(State::clear);
        }
    }

    pub fn with_prompt<T>(&self, ask: impl FnOnce() -> T) -> T {
        let Some(terminal) = &self.terminal else {
            return ask();
        };
        let live = terminal.with(|state| {
            let live = state.bars.is_some();
            state.paused = true;
            state.clear();
            live
        });
        let answer = ask();
        terminal.with(|state| {
            state.paused = false;
            if live {
                state.bars = Some(Bars::new(Term::stderr()));
            }
        });
        answer
    }

    pub fn finish(self, entries: Option<u64>) {
        if let Some(terminal) = &self.terminal {
            terminal.with(|state| state.summary(entries, None));
        }
    }

    /// Use an operation-specific message as the heading of the summary.
    pub fn finish_named(self, message: &str) {
        if let Some(terminal) = &self.terminal {
            terminal.with(|state| state.summary(None, Some(message)));
        }
    }

    pub fn finish_exact(self, message: &str, details: &[String]) {
        if let Some(terminal) = &self.terminal {
            terminal.with(|state| {
                state.close_group();
                state.clear();
                if state.visible {
                    state.visible = false;
                    let mut stderr = io::stderr().lock();
                    let mark = if state.plain {
                        format!("{} ", state.theme.check())
                    } else {
                        String::new()
                    };
                    let _ = writeln!(stderr, "{mark}{}", state.theme.bold(Role::Done, message));
                    for detail in details {
                        let _ = writeln!(stderr, "  {detail}");
                    }
                }
            });
        }
    }

    pub fn elapsed(&self) -> String {
        seconds(self.started.elapsed())
    }

    pub fn restored(&self) -> (u64, Option<u64>) {
        self.terminal.as_ref().map_or((0, None), |terminal| {
            terminal.with(|state| (state.succeeded, state.meter.expected_entries))
        })
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        // The ticker may temporarily hold a reference. Clear the display
        // before an error message or the next stdout output can be printed.
        if let Some(terminal) = &self.terminal {
            terminal.with(|state| {
                state.close_group();
                state.clear();
                state.visible = false;
            });
            CURRENT.with(|slot| slot.replace(self.previous.take()));
        }
    }
}

struct Bars {
    terminal: Term,
    multi: MultiProgress,
    entry: ProgressBar,
    total: ProgressBar,
}

impl Bars {
    fn new(terminal: Term) -> Self {
        let multi = MultiProgress::with_draw_target(ProgressDrawTarget::stderr_with_hz(15));
        let entry = multi.add(ProgressBar::new_spinner());
        let total = multi.add(ProgressBar::new_spinner());
        // Each row is one pre-sized message, so a redraw never shows half
        // of an update, even on a narrow terminal.
        for bar in [&entry, &total] {
            bar.set_style(ProgressStyle::with_template("{msg}").expect("static progress style"));
        }
        Self {
            terminal,
            multi,
            entry,
            total,
        }
    }

    fn draw(&self, entry: String, total: String, force: bool) {
        self.entry.set_message(entry);
        self.total.set_message(total);
        if force {
            self.total.force_draw();
        }
    }

    fn clear(self) {
        let _ = self.multi.clear();
        self.multi.set_draw_target(ProgressDrawTarget::hidden());
    }
}

struct State {
    bars: Option<Bars>,
    meter: Meter,
    drawn_at: Instant,
    theme: Theme,
    job: Job,
    paused: bool,
    visible: bool,
    plain: bool,
    ci: bool,
    github: bool,
    group_open: bool,
    plain_lines: u8,
    succeeded: u64,
}

impl Drop for State {
    fn drop(&mut self) {
        self.clear();
    }
}

/// Start rendering progress for `job` on standard error, as `mode` and the
/// terminal allow. Returns an inactive display when nothing should be shown.
pub fn terminal(mode: Mode, job: Job) -> Display {
    let tty = io::stderr().is_terminal();
    let github = env_flag("GITHUB_ACTIONS");
    let ci = github || env_flag("CI");
    let summary_only = matches!(mode, Mode::Summary);
    let visible = summary_only || enabled(mode);
    let now = Instant::now();
    if !visible && verbose() == 0 && job.kind != Kind::Extraction {
        return Display {
            progress: Progress::default(),
            terminal: None,
            started: now,
            previous: None,
        };
    }
    let plain = matches!(mode, Mode::Plain)
        || ci
        || std::env::var_os("TERM").is_some_and(|term| term == "dumb");
    let live = visible && !summary_only && tty && !plain;
    let bars = live.then(|| Bars::new(Term::stderr()));
    let theme = if plain {
        Theme::plain()
    } else {
        Theme::detect(tty)
    };
    if visible && !summary_only && !plain {
        let _ = writeln!(io::stderr().lock(), "{}", header(&job, &theme));
    }
    let tick_when_quiet =
        visible && !summary_only && (plain || live && job.kind != Kind::Compression);
    let mut state = State {
        bars,
        meter: Meter::new(now),
        drawn_at: now,
        theme,
        job,
        paused: summary_only,
        visible,
        plain,
        ci,
        github,
        group_open: false,
        plain_lines: 0,
        succeeded: 0,
    };
    state.draw(true);
    let terminal = Arc::new(Terminal(Mutex::new(state)));
    let previous = CURRENT.with(|slot| slot.replace(Some(Arc::downgrade(&terminal))));
    if tick_when_quiet {
        // A blocked read or a seek inside a decoder may not emit events for
        // a while. Keep the spinner alive without owning the command's display.
        let weak = Arc::downgrade(&terminal);
        let _ = std::thread::Builder::new()
            .name("xc-progress".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(if plain { LOG_INTERVAL } else { FRAME });
                    let Some(terminal) = weak.upgrade() else {
                        break;
                    };
                    if !terminal.with(|state| {
                        let live = state.bars.is_some() || state.plain && state.visible;
                        if live {
                            state.draw(false);
                        }
                        live || state.paused
                    }) {
                        break;
                    }
                }
            });
    }
    Display {
        progress: Progress::new(terminal.clone()),
        terminal: Some(terminal),
        started: now,
        previous,
    }
}

/// "Creating backup.tar.zst from project/".
fn header(job: &Job, theme: &Theme) -> String {
    let context = job_context(job, theme);
    format!(
        "{} {}{context}",
        theme.bold(Role::Accent, job.doing),
        job.target
    )
}

fn job_context(job: &Job, theme: &Theme) -> String {
    job.context
        .as_ref()
        .map_or_else(String::new, |(word, path)| {
            format!(" {} {path}", theme.paint(Role::Muted, word))
        })
}

impl Terminal {
    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        // A panic while drawing must not silence later progress.
        f(&mut self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()))
    }
}

impl Observer for Terminal {
    fn event(&self, event: Event) {
        self.with(|s| {
            let first_entry = s.meter.entry.is_none();
            let input = s.meter.input;
            s.meter.apply(&event, Instant::now());
            match event {
                Event::EntryStarted { .. } => s.draw(first_entry),
                Event::Scan { .. } => s.draw(false),
                Event::EntryFinished { id, outcome, .. } => {
                    if outcome == EntryOutcome::Done {
                        s.succeeded += 1;
                    }
                    if outcome == EntryOutcome::Done && verbose() > 0 {
                        if let Some(entry) = s.meter.entry.as_ref().filter(|e| e.id == id) {
                            let path = crate::listing::safe(&entry.path.to_string_lossy());
                            s.verbose_line(format!("{} {path}", s.job.doing));
                        }
                    }
                    s.draw(false);
                }
                // Output alone and an external helper's final count wait for
                // the next frame.
                Event::Bytes { .. } if s.meter.input != input && !s.meter.external => {
                    s.draw(false);
                }
                // Reading starts right after the totals; the first entry draws.
                Event::Phase(Phase::Compressing) => {}
                Event::Phase(_) => s.draw(true),
                _ => {}
            }
        });
    }
}

impl State {
    fn line(&self, message: String) {
        if let Some(bars) = &self.bars {
            let _ = bars.multi.println(message);
        } else {
            let _ = writeln!(io::stderr().lock(), "{message}");
        }
    }

    fn verbose_line(&mut self, message: String) {
        if self.github && !self.group_open {
            self.line("::group::xc verbose output".to_owned());
            self.group_open = true;
        }
        self.line(message);
    }

    fn close_group(&mut self) {
        if self.group_open {
            self.line("::endgroup::".to_owned());
            self.group_open = false;
        }
    }

    fn summary(&mut self, count: Option<u64>, message: Option<&str>) {
        self.close_group();
        if !self.visible {
            return;
        }
        self.visible = false;
        let now = Instant::now();
        let meter = &self.meter;
        let theme = self.theme;
        let rate = meter.average_rate(now);
        let elapsed = now.duration_since(meter.started);
        let (input, output) = (meter.input, meter.output);
        let entries = count.unwrap_or(meter.entries_done);
        let kind = self.job.kind;
        let completed_bar = kind == Kind::Compression || meter.expected.is_some();
        let width = self.bars.as_ref().map(|bars| columns(&bars.terminal));
        self.clear();
        let mut stderr = io::stderr().lock();

        if let Some(width) = width.filter(|_| completed_bar) {
            // The bar stays, finished, as pip leaves it.
            let tail = format!(
                "{} {}",
                theme.paint(Role::Size, &amount(input)),
                theme.paint(Role::Time, &format!("in {}", seconds(elapsed)))
            );
            let room = width.saturating_sub(INDENT.len() + 1 + measure_text_width(&tail));
            if room >= MIN_BAR {
                let bar = theme.bar(1.0, room.min(MAX_BAR), Role::Done);
                let _ = writeln!(stderr, "{INDENT}{bar} {tail}");
            }
        }

        let context = if kind == Kind::Compression {
            String::new()
        } else {
            job_context(&self.job, &theme)
        };
        let mut fields = vec![message.map_or_else(
            || {
                format!(
                    "{} {}{context}",
                    theme.bold(Role::Done, self.job.done),
                    self.job.target,
                )
            },
            |message| theme.bold(Role::Done, message),
        )];
        if matches!(kind, Kind::Compression | Kind::Decompression) {
            fields.push(format!(
                "{} {} {}",
                theme.paint(Role::Size, &amount(input)),
                theme.paint(Role::Muted, theme.arrow()),
                theme.paint(Role::Size, &amount(output))
            ));
            fields.push(theme.paint(Role::Accent, &rate_text(rate, false)));
        } else {
            if message.is_none() {
                fields.extend(kind.count(entries));
            }
            if input > 0 {
                let label = if kind == Kind::Inspection {
                    "archive"
                } else {
                    "read"
                };
                fields.push(theme.paint(Role::Size, &format!("{} {label}", amount(input))));
            }
        }
        if kind == Kind::Compression {
            fields.push(theme.paint(Role::Muted, &format!("ratio {}", ratio(input, output))));
        } else {
            fields.push(theme.paint(Role::Time, &format!("in {}", seconds(elapsed))));
        }
        // Never cut the final numbers: start a new line instead.
        let width = width.filter(|&width| width >= 16).unwrap_or(usize::MAX);
        let separator = if self.plain {
            ", ".to_owned()
        } else {
            theme.separator()
        };
        let mut line = String::new();
        for field in fields {
            if !line.is_empty()
                && measure_text_width(&line)
                    + measure_text_width(&separator)
                    + measure_text_width(&field)
                    > width
            {
                let _ = writeln!(stderr, "{line}");
                line.clear();
            }
            if !line.is_empty() {
                line.push_str(&separator);
            }
            line.push_str(&field);
        }
        if self.plain {
            let _ = writeln!(stderr, "{} {line}.", theme.check());
        } else {
            let _ = writeln!(stderr, "{line}");
        }
    }

    fn clear(&mut self) {
        if let Some(bars) = self.bars.take() {
            bars.clear();
        }
    }

    fn draw(&mut self, force: bool) {
        if self.paused || !self.visible {
            return;
        }
        let now = Instant::now();
        let interval = if self.plain {
            PLAIN_INTERVAL
        } else if self.bars.is_some() {
            FRAME
        } else {
            LOG_INTERVAL
        };
        if (!force || self.plain && self.plain_lines > 0)
            && now.duration_since(self.drawn_at) < interval
        {
            return;
        }
        self.drawn_at = now;
        self.meter.sample(now);
        let frame =
            (now.duration_since(self.meter.started).as_millis() / FRAME.as_millis()) as usize;
        let kind = self.job.kind;

        if self.plain {
            if !self.ci || self.plain_lines < CI_PROGRESS_LIMIT {
                self.plain_lines = self.plain_lines.saturating_add(1);
                self.line(plain_sentence(&self.job, &self.meter));
            }
        } else if let Some(bars) = &self.bars {
            let width = columns(&bars.terminal);
            let entry = entry_row(&self.meter, &self.theme, width, frame, kind);
            let total = total_row(&self.meter, &self.theme, width, true, kind);
            bars.draw(entry, total, force);
        } else {
            // A log has no spinner: "File name  size", as before.
            let entry = match &self.meter.entry {
                Some(file) if kind.counts_archive() => {
                    file.path.to_string_lossy().escape_debug().to_string()
                }
                Some(file) => format!(
                    "{}  {}",
                    file.path.to_string_lossy().escape_debug(),
                    size_progress(file.read, file.expected)
                ),
                None => phase_text(&self.meter, LOG_WIDTH),
            };
            let total = total_row(&self.meter, &self.theme, LOG_WIDTH, false, kind);
            let _ = writeln!(
                io::stderr().lock(),
                "File {}\nTotal {}  {}",
                theme_fit(&self.theme, &entry),
                self.meter.phase.label(),
                total.trim_start()
            );
        }
    }
}

fn plain_sentence(job: &Job, meter: &Meter) -> String {
    let mut fields = Vec::new();
    if meter.phase == Phase::Scanning {
        fields.push("scanning".to_owned());
        if let Some((files, bytes)) = meter.scanned {
            fields.push(format!("{} files found", grouped(files)));
            fields.push(amount(bytes));
        }
    } else {
        fields.push(meter.phase.label().to_ascii_lowercase());
        if let Some(percent) = meter.percent() {
            fields.push(format!("{percent}%"));
        }
        if let Some(total) = meter.expected {
            fields.push(format!("{} of {}", amount(meter.input), amount(total)));
        } else if meter.input > 0 && !meter.external {
            fields.push(format!("{} read", amount(meter.input)));
        }
        if let Some(count) = count_text(job.kind, meter) {
            fields.push(count);
        }
        if let Some(rate) = meter.rate.filter(|_| !meter.external) {
            fields.push(rate_text(Some(rate), false));
        }
        if let Some((short, long)) = eta_range(meter) {
            fields.push(format!(
                "about {} to {} left",
                seconds(short),
                seconds(long)
            ));
        }
    }
    format!("{} {}: {}.", job.doing, job.target, fields.join(", "))
}

/// A log line's entry, cut to [`LOG_WIDTH`] from the left.
fn theme_fit(theme: &Theme, entry: &str) -> String {
    theme.fit_left(entry, LOG_WIDTH)
}

fn columns(terminal: &Term) -> usize {
    // Avoid the terminal's right-margin autowrap when indicatif rewinds lines.
    usize::from(terminal.size().1).saturating_sub(1)
}

/// The current entry: a spinner, or a check once it is done, its path, and
/// its bytes at the right edge. Between entries, the phase.
fn entry_row(meter: &Meter, theme: &Theme, width: usize, frame: usize, kind: Kind) -> String {
    let spinner = theme.paint(Role::Accent, theme.spinner(frame));
    let Some(file) = &meter.entry else {
        let row = format!("  {spinner} {}", phase_text(meter, width.saturating_sub(4)));
        return truncate_str(&row, width, theme.ellipsis()).into_owned();
    };
    let mark = if file.done {
        theme.paint(Role::Done, theme.check())
    } else {
        spinner
    };
    let full = size_progress(file.read, file.expected);
    let compact = compact_progress(file.read, file.expected);
    let name: String = file
        .path
        .to_string_lossy()
        .chars()
        .flat_map(char::escape_debug)
        .collect();
    if kind.counts_archive() {
        let prefix = format!("  {mark} {} ", meter.phase.label());
        let room = width.saturating_sub(measure_text_width(&prefix));
        let row = format!("{prefix}{}", theme.fit_left(&name, room));
        return truncate_str(&row, width, theme.ellipsis()).into_owned();
    }
    // Indent, mark and a space before the name; two spaces after it.
    for size in [&full, &compact] {
        let fixed = 2 + 1 + 1 + 2 + measure_text_width(size);
        if fixed + 4 <= width {
            let name = theme.fit_left(&name, width - fixed);
            let pad = " ".repeat(width - fixed - measure_text_width(&name));
            return format!("  {mark} {name}{pad}  {}", theme.paint(Role::Size, size));
        }
    }
    let row = format!("  {mark} {}", theme.paint(Role::Size, &compact));
    truncate_str(&row, width, theme.ellipsis()).into_owned()
}

fn phase_text(meter: &Meter, width: usize) -> String {
    let phase = meter.phase.label();
    if meter.phase == Phase::Scanning {
        if let Some((files, bytes)) = meter.scanned {
            let count = format!("{phase} · {} files", grouped(files));
            let full = format!("{count} · {}", amount(bytes));
            return if measure_text_width(&full) <= width {
                full
            } else {
                count
            };
        }
    }
    phase.to_owned()
}

fn grouped(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i != 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn count_text(kind: Kind, meter: &Meter) -> Option<String> {
    match meter.expected_entries {
        Some(total) if kind.counts_archive() => Some(format!(
            "{}/{} entries",
            grouped(meter.entries_done),
            grouped(total)
        )),
        _ => kind.count(meter.entries_done),
    }
}

/// The total: a bar when it fits, then the percentage, bytes, rate, time
/// left and the live ratio, dropping the least needed first. The rate and
/// ratio stay longest.
fn total_row(meter: &Meter, theme: &Theme, width: usize, bar: bool, kind: Kind) -> String {
    if meter.external {
        let message = if width >= 36 {
            "live rate and ratio unavailable"
        } else {
            "rate —  ratio —"
        };
        let row = if meter.phase == Phase::StagingForRar {
            format!("{INDENT}{} staged", grouped(meter.entries_done))
        } else {
            format!("{INDENT}{}", theme.paint(Role::Muted, message))
        };
        return truncate_str(&row, width, theme.ellipsis()).into_owned();
    }
    if kind != Kind::Compression && meter.expected.is_none() && meter.input == 0 {
        let text = count_text(kind, meter).unwrap_or_else(|| meter.phase.label().to_owned());
        let row = format!("{INDENT}{}", theme.paint(Role::Muted, &text));
        return truncate_str(&row, width, theme.ellipsis()).into_owned();
    }

    let percent = meter.percent().map(|p| (Role::Strong, format!("{p}%")));
    let bytes = (Role::Size, size_progress(meter.input, meter.expected));
    let compact_bytes = (Role::Size, compact_progress(meter.input, meter.expected));
    let rate = (Role::Accent, rate_text(meter.rate, false));
    let compact_rate = (Role::Accent, rate_text(meter.rate, true));
    let eta = eta_range(meter)
        .map(|(short, long)| (Role::Time, format!("eta {}–{}", clock(short), clock(long))));
    let detail = if kind == Kind::Compression {
        Some((Role::Muted, format!("ratio {}", live_ratio(meter))))
    } else {
        count_text(kind, meter).map(|count| (Role::Muted, count))
    };
    let detail = detail.as_ref();

    let with = |fields: &[Option<&(Role, String)>]| -> Vec<(Role, String)> {
        fields
            .iter()
            .flatten()
            .map(|&field| field.clone())
            .collect()
    };
    let p = percent.as_ref();
    let candidates = [
        with(&[p, Some(&bytes), Some(&rate), eta.as_ref(), detail]),
        with(&[p, Some(&bytes), Some(&rate), detail]),
        with(&[p, Some(&compact_bytes), Some(&rate), detail]),
        with(&[p, Some(&rate), detail]),
        with(&[p, Some(&compact_rate), detail]),
        with(&[Some(&compact_rate), detail]),
    ];
    let text_width = |fields: &[(Role, String)]| {
        fields
            .iter()
            .map(|(_, text)| measure_text_width(text))
            .sum::<usize>()
            + fields.len().saturating_sub(1)
    };
    let paint = |fields: &[(Role, String)]| {
        fields
            .iter()
            .map(|(role, text)| theme.paint(*role, text))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let fraction = match (meter.expected, meter.percent()) {
        (Some(expected), _) if expected > 0 => meter.input as f64 / expected as f64,
        (_, Some(percent)) => percent as f64 / 100.0,
        _ => 0.0,
    };
    if bar && meter.expected.is_some() {
        for fields in &candidates {
            let room = width.saturating_sub(INDENT.len() + 1 + text_width(fields));
            if room >= MIN_BAR {
                let bar = theme.bar(fraction, room.min(MAX_BAR), Role::Accent);
                return format!("{INDENT}{bar} {}", paint(fields));
            }
        }
    }
    for fields in &candidates {
        if INDENT.len() + text_width(fields) <= width {
            return format!("{INDENT}{}", paint(fields));
        }
    }
    let essentials = &candidates[candidates.len() - 1];
    truncate_str(&paint(essentials), width, theme.ellipsis()).into_owned()
}

fn eta_range(meter: &Meter) -> Option<(Duration, Duration)> {
    meter.eta_range().filter(|_| {
        matches!(
            meter.phase,
            Phase::Compressing | Phase::Extracting | Phase::Decompressing
        )
    })
}

/// The unit for `bytes`: its divisor and name.
fn unit(bytes: u64) -> (f64, &'static str) {
    const UNITS: [&str; 7] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    let power = (bytes.max(1).ilog2() / 10) as usize;
    ((1u64 << (10 * power)) as f64, UNITS[power])
}

/// "42.1 MiB", or "512 B".
pub(crate) fn amount(bytes: u64) -> String {
    match unit(bytes) {
        (_, "B") => format!("{bytes} B"),
        (scale, name) => format!("{:.1} {name}", bytes as f64 / scale),
    }
}

/// "101.8/213.2 MiB", in the unit of the larger.
fn size_progress(bytes: u64, limit: Option<u64>) -> String {
    let Some(limit) = limit else {
        return amount(bytes);
    };
    match unit(bytes.max(limit)) {
        (_, "B") => format!("{bytes}/{limit} B"),
        (scale, name) => format!(
            "{:.1}/{:.1} {name}",
            bytes as f64 / scale,
            limit as f64 / scale
        ),
    }
}

/// "3/6M": the narrowest form.
fn compact_progress(bytes: u64, limit: Option<u64>) -> String {
    let largest = bytes.max(limit.unwrap_or(0));
    let units = ['B', 'K', 'M', 'G', 'T', 'P', 'E'];
    let unit = usize::try_from(largest.max(1).ilog2() / 10).unwrap();
    let scale = (1u64 << (10 * unit)) as f64;
    let number = |value: u64| {
        if unit == 0 {
            value.to_string()
        } else {
            let number = format!("{:.1}", value as f64 / scale);
            number.strip_suffix(".0").unwrap_or(&number).to_owned()
        }
    };
    let unit = units[unit];
    match limit {
        Some(limit) => format!("{}/{}{unit}", number(bytes), number(limit)),
        None => format!("{}{unit}", number(bytes)),
    }
}

fn rate_text(bytes: Option<f64>, compact: bool) -> String {
    let value = bytes.map_or_else(
        || "—".to_owned(),
        |bytes| format!("{:.1}", bytes / (1024.0 * 1024.0)),
    );
    if compact {
        format!("{value}MiB/s")
    } else {
        format!("{value} MiB/s")
    }
}

/// pip's clock: "0:00:03".
fn clock(time: Duration) -> String {
    let s = time.as_secs_f64().round() as u64;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// "0.42 s", "5.2 s" or "2:31".
fn seconds(time: Duration) -> String {
    let s = time.as_secs_f64();
    if s < 1.0 {
        format!("{s:.2} s")
    } else if s < 60.0 {
        format!("{s:.1} s")
    } else {
        let s = s.round() as u64;
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// The provisional ratio while encoders may still buffer output.
fn live_ratio(meter: &Meter) -> String {
    if meter.live_ratio().is_some() {
        format!("~{}", ratio(meter.input, meter.output))
    } else {
        "—".into()
    }
}

fn ratio(input: u64, output: u64) -> String {
    if input == 0 {
        "—".into()
    } else {
        format!("{:.1}%", 100.0 * output as f64 / input as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Depth, Palette};
    use std::path::PathBuf;
    use xc_core::progress::{EntryOutcome, SAMPLE};

    const PLAIN: Theme = Theme {
        depth: Depth::None,
        unicode: true,
        palette: Palette::Dark,
    };

    fn meter(events: &[Event]) -> Meter {
        let start = Instant::now();
        let mut meter = Meter::new(start);
        for event in events {
            meter.apply(event, start);
        }
        meter
    }

    fn entry(id: u64, path: &str, size: u64) -> Event {
        Event::EntryStarted {
            id,
            path: PathBuf::from(path),
            size: Some(size),
        }
    }

    #[test]
    fn percent_and_ratios_render_as_before() {
        let totals = Event::Totals {
            entries: None,
            bytes: Some(1_000),
        };
        let mut meter = meter(&[totals, entry(1, "empty", 0)]);
        assert!(total_row(&meter, &PLAIN, 100, true, Kind::Compression).contains("0%"));
        assert_eq!(live_ratio(&meter), "—");
        let now = meter.started;
        meter.apply(&entry(2, "last", 1_000), now);
        meter.apply(
            &Event::Bytes {
                input: 1_000,
                output: 55,
            },
            now,
        );
        meter.sample(now + SAMPLE);
        assert_eq!(live_ratio(&meter), "~5.5%");
        let row = total_row(&meter, &PLAIN, 100, true, Kind::Compression);
        assert!(row.contains("100%") && row.contains("MiB/s"), "{row}");
        assert!(row.contains("━━━━━━━━━━"), "{row}");
        meter.apply(
            &Event::EntryFinished {
                id: 2,
                outcome: EntryOutcome::Done,
                entries_done: 2,
            },
            now,
        );
        let row = entry_row(&meter, &PLAIN, 60, 0, Kind::Compression);
        assert!(row.starts_with("  ✓ last "), "{row}");
        assert!(row.ends_with("  1000/1000 B"), "{row}");
        assert_eq!(ratio(1_000, 60), "6.0%");
    }

    #[test]
    fn sizes_share_a_unit_like_pip() {
        assert_eq!(amount(512), "512 B");
        assert_eq!(amount(44_150_000), "42.1 MiB");
        assert_eq!(
            size_progress(106_745_036, Some(223_502_131)),
            "101.8/213.1 MiB"
        );
        assert_eq!(size_progress(900, Some(4096)), "0.9/4.0 KiB");
        assert_eq!(clock(Duration::from_secs(3)), "0:00:03");
        assert_eq!(clock(Duration::from_secs(3725)), "1:02:05");
        assert_eq!(seconds(Duration::from_millis(420)), "0.42 s");
        assert_eq!(seconds(Duration::from_secs(151)), "2:31");
    }

    #[test]
    fn narrow_frames_preserve_rate_and_ratio_without_wrapping() {
        let expected = 6 * 1024 * 1024;
        let mut meter = meter(&[
            Event::Totals {
                entries: None,
                bytes: Some(expected),
            },
            entry(1, "nesting/deep/nested/漢字-emoji-👋-payload", expected),
            Event::Bytes {
                input: 3 * 1024 * 1024,
                output: 2 * 1024 * 1024,
            },
        ]);
        meter.rate = Some(24.7 * 1024.0 * 1024.0);
        for theme in [
            PLAIN,
            Theme {
                depth: Depth::TrueColor,
                unicode: true,
                palette: Palette::Dark,
            },
            Theme {
                depth: Depth::None,
                unicode: false,
                palette: Palette::Dark,
            },
        ] {
            for columns in [24, 36, 50, 80, 104] {
                let width = columns - 1;
                let one = entry_row(&meter, &theme, width, 3, Kind::Compression);
                let two = total_row(&meter, &theme, width, true, Kind::Compression);
                assert!(measure_text_width(&one) <= width, "{columns}: {one}");
                assert!(measure_text_width(&two) <= width, "{columns}: {two}");
                let text = console::strip_ansi_codes(&two);
                assert!(
                    text.contains("MiB/s") && text.contains("~66.7%"),
                    "{columns}: {text}"
                );
                if columns >= 36 {
                    assert!(text.contains("50%"), "{columns}: {text}");
                }
                if columns >= 50 {
                    // The entry keeps the end of its path.
                    assert!(console::strip_ansi_codes(&one).contains("payload"), "{one}");
                }
                if columns >= 80 {
                    assert!(
                        text.contains(if theme.unicode { "━" } else { "#" }),
                        "{text}"
                    );
                    assert!(!text.contains("eta "), "an early estimate escaped: {text}");
                }
            }
        }
    }
}

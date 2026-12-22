//! Client-side itemized output: `render` and `output_event` from `src/output.cpp`.
//! Events are collected and sorted when stdout is not a terminal, as the C++ does,
//! and printed as they arrive on a terminal.

use std::ffi::{OsStr, OsString};
use std::io::{self, IsTerminal, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use xs_wire::output::file_type;
use xs_wire::OutputEvent;

use crate::protocol::Options;
use crate::rsync_options::Topic;

fn human() -> u8 {
    crate::context::with(|context| context.human.load(Ordering::Relaxed))
}

/// `-q` on the client: rsync's informational lines are left out too.
pub fn set_quiet(on: bool) {
    crate::context::with(|context| context.quiet.store(on, Ordering::Relaxed));
}

/// One of rsync's informational lines (`skipping directory NAME`), on stdout unless `-q`.
pub fn info(text: &str) {
    crate::logfile::line(text);
    if !crate::context::with(|context| context.quiet.load(Ordering::Relaxed)) {
        crate::progress::ui_write(false, format!("{text}\n").as_bytes());
    }
}

/// Leave a line about `path` for the end of the run's output.
pub fn note(path: &[u8], text: Vec<u8>) {
    crate::context::with(|context| context.notes.lock().unwrap().push((path.to_vec(), text)));
}

pub fn take_notes() -> Vec<(Vec<u8>, Vec<u8>)> {
    crate::context::with(|context| std::mem::take(&mut *context.notes.lock().unwrap()))
}

/// Leave a line of the sending side's; the sender passes them on as it goes.
pub fn from_sender(text: String) {
    crate::context::with(|context| context.sender_notes.lock().unwrap().push(text));
}

pub fn take_sender_notes() -> Vec<String> {
    crate::context::with(|context| std::mem::take(&mut *context.sender_notes.lock().unwrap()))
}

/// What `--info=remove` says of a source removed; the client keeps it for after the items.
pub const REMOVED: &str = "sender removed ";

/// A line from either side for the client to print: at once, or after the items.
pub fn sender_line(text: &str) {
    if text.starts_with(REMOVED) {
        note(b"", text.as_bytes().to_vec());
    } else {
        info(text);
    }
}

/// `--no-h`: digits, not even grouped.
pub const PLAIN: u8 = u8::MAX;

/// `-h` levels: 1 prints counts in units of 1000, 2 in units of 1024.
pub fn set_human(level: u8) {
    crate::context::with(|context| context.human.store(level, Ordering::Relaxed));
}

/// The size base: 1000, or 1024 with `-hh` (`human_base` in `src/util.cpp`).
pub fn human_base() -> f64 {
    base_at(human())
}

fn base_at(level: u8) -> f64 {
    if level > 1 && level != PLAIN {
        1024.0
    } else {
        1000.0
    }
}

/// A count with thousands separators, or with `-h` a scaled `1.23M`: `fmt_num` in
/// `src/util.cpp`.
pub fn fmt_num(value: u64) -> String {
    fmt_num_at(value, human())
}

fn fmt_num_at(value: u64, level: u8) -> String {
    if level == PLAIN {
        return value.to_string();
    }
    if level > 0 {
        const UNITS: [&str; 6] = ["", "K", "M", "G", "T", "P"];
        let base = base_at(level);
        let mut scaled = value as f64;
        if scaled < base {
            return value.to_string();
        }
        let mut unit = 0;
        while scaled >= base && unit < 5 {
            scaled /= base;
            unit += 1;
        }
        // rsync 3.5 tells the 1024s apart.
        return format!("{scaled:.2}{}{}", UNITS[unit], if level > 1 { "i" } else { "" });
    }
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// The same with two decimals (rsync's `human_dnum`): a rate, or with `scaling` false a ratio,
/// which `-h` leaves in digits.
pub fn fmt_dnum(value: f64, scaling: bool) -> String {
    let level = human();
    if scaling && level != PLAIN && level > 0 && value >= base_at(level) {
        return fmt_num_at(value as u64, level);
    }
    let text = format!("{value:.2}");
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, "00"));
    let whole = whole.parse().unwrap_or(0);
    format!("{}.{fraction}", if level == PLAIN { fmt_num_at(whole, PLAIN) } else { fmt_num_at(whole, 0) })
}

/// A compact size such as `12.3M`, in the `-h` base: `fmt_size` in `src/util.cpp`.
pub fn fmt_size(bytes: u64) -> String {
    fmt_size_at(bytes, human())
}

fn fmt_size_at(bytes: u64, level: u8) -> String {
    const UNITS: [&str; 6] = ["B", "K", "M", "G", "T", "P"];
    let base = base_at(level);
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= base && unit < 5 {
        value /= base;
        unit += 1;
    }
    if unit == 0 {
        format!("{value:.0}B")
    } else if value >= 100.0 {
        format!("{value:.0}{}", UNITS[unit])
    } else if value >= 10.0 {
        format!("{value:.1}{}", UNITS[unit])
    } else {
        format!("{value:.2}{}", UNITS[unit])
    }
}

/// A compact count such as `12.9k`: `fmt_count` in `src/util.cpp`.
pub fn fmt_count(value: f64) -> String {
    if value < 1000.0 {
        format!("{value:.0}")
    } else if value < 1e5 {
        format!("{:.1}k", value / 1e3)
    } else if value < 1e6 {
        format!("{:.0}k", value / 1e3)
    } else {
        format!("{:.2}M", value / 1e6)
    }
}

/// The code of an event that is a line to print as it is, in `target`: what `-vv` and
/// `--info` add to the items. Only a client that asked for them (`option_tag::INFO`) gets any.
pub const MESSAGE: &[u8] = b"#message   ";

/// Where a line stands in an ordered run's output, as rsync's processes interleave on a
/// small tree: what its generator says of a directory as it reaches it, deletions first, then
/// the items, then what comes at the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Phase {
    Compared,
    Items,
    End,
}

/// A [`MESSAGE`] event about `path`, whose place in the output is the path's.
pub fn message(phase: Phase, path: &[u8], is_dir: bool, text: Vec<u8>) -> OutputEvent {
    OutputEvent {
        code: MESSAGE.to_vec(),
        path: path.to_vec(),
        target: text,
        kind: if is_dir { file_type::DIR } else { file_type::NONE },
        bytes: phase as i64,
        ..OutputEvent::default()
    }
}

/// The bit of a message's `bytes` that puts it among a directory's deletions.
const AMONG_DELETIONS: i64 = 4;

/// A [`MESSAGE`] about what is, or is not, deleted from the directory `dir`.
pub fn among_deletions(dir: &[u8], text: Vec<u8>) -> OutputEvent {
    let mut event = message(Phase::Compared, dir, true, text);
    event.bytes |= AMONG_DELETIONS;
    event
}

/// A line's place: its phase, the path it sorts by, whether deletions of that directory's
/// extras follow the line about the directory itself, and when it came.
type Place = (Phase, Vec<u8>, bool, bool, usize);

fn by_place(a: &Place, b: &Place) -> std::cmp::Ordering {
    a.0.cmp(&b.0).then_with(|| crate::order::compare(&a.1, a.2, &b.1, b.2)).then_with(|| (a.3, a.4).cmp(&(b.3, b.4)))
}

pub struct Output {
    itemize: bool,
    /// Items are named: a format, `-i`, or `--info=name`.
    names: bool,
    /// Deletions are shown: with any of the items' formats, or `--info=del`.
    deletions: bool,
    /// Under `--delete-after` and `--delete-delay` they come last.
    late_deletions: bool,
    format: Vec<u8>,
    format_set: bool,
    pushing: bool,
    /// `--munge-links` on the receiving side: links are shown as they are made.
    munge_links: bool,
    raw_names: bool,
    /// `-R`: an absolute source's names are shown with their first slash.
    relative: bool,
    /// Items are printed on stdout.
    enabled: bool,
    /// `--log-file-format`, while a log file is open.
    log_format: Option<Vec<u8>>,
    /// rsync logs a deletion only when `-v` or `-i` shows it.
    log_deletions: bool,
    /// A server's own log (`-M--log-file`).
    server_log: bool,
    dry_run: bool,
    /// A pulling client's destination: where its copy of each item is.
    destination: Option<PathBuf>,
    chmod_rules: Vec<crate::perms::PermissionRule>,
    ordered: bool,
    lines: Vec<(Place, Vec<u8>)>,
    log_lines: Vec<(Place, Vec<u8>)>,
}

/// A number in a format: as it is, or with `human` apostrophes before its letter as `-h` shows
/// one at that level.
fn scaled(value: u64, human: u8) -> Vec<u8> {
    if human == 0 {
        value.to_string().into_bytes()
    } else {
        fmt_num_at(value, human - 1).into_bytes()
    }
}

/// Whether a format says that an item is deleted; rsync puts `deleting NAME` for one that
/// does not, whatever else the format holds.
fn says_what(format: &[u8]) -> bool {
    format.windows(2).any(|pair| pair == b"%i" || pair == b"%o")
}

impl Output {
    pub fn new(options: &Options, verbose: i64) -> Self {
        Self {
            itemize: options.itemize_level > 0,
            names: options.itemize_level > 0 || options.out_format_set || options.info.shows(Topic::Name, 1),
            deletions: options.itemize_level > 0 || options.out_format_set || options.info.shows(Topic::Name, 1),
            late_deletions: options.delete_after || options.delete_delay,
            format: options.out_format.clone(),
            format_set: options.out_format_set,
            pushing: options.pushing,
            munge_links: options.munge_links && !options.pushing,
            raw_names: options.raw_names,
            relative: options.relative && !options.files_from_set,
            enabled: verbose >= 0 && options.output_enabled(),
            log_format: options.log_format.clone().filter(|_| crate::logfile::active()),
            log_deletions: verbose > 0 || options.itemize_level > 0,
            server_log: false,
            dry_run: options.dry_run,
            destination: None,
            chmod_rules: options.chmod_rules.clone(),
            ordered: !io::stdout().is_terminal(),
            lines: Vec::new(),
            log_lines: Vec::new(),
        }
    }

    /// `-v` was given, whatever `-q` makes of it on the terminal: the log goes by it.
    pub fn log_verbose(&mut self, given: i64) {
        self.log_deletions |= given > 0;
    }

    /// A receiving server, whose log this is: `destination` as [`Self::set_destination`].
    pub fn serve_log(&mut self, destination: &Path) {
        self.set_destination(destination);
        self.server_log = true;
    }

    /// A pulling client: each item's own copy is under `destination`.
    pub fn set_destination(&mut self, destination: &Path) {
        self.destination = Some(destination.to_path_buf());
    }

    fn place(&self, event: &OutputEvent, count: usize) -> Place {
        if event.code == MESSAGE && event.bytes & AMONG_DELETIONS != 0 {
            let phase = if self.late_deletions { Phase::End } else { Phase::Compared };
            return (phase, event.path.clone(), true, true, count);
        }
        if event.code == MESSAGE {
            let phase = match event.bytes {
                0 => Phase::Compared,
                1 => Phase::Items,
                _ => Phase::End,
            };
            return (phase, event.path.clone(), event.kind == file_type::DIR, false, count);
        }
        if event.code.starts_with(b"*deleting") {
            // With the directory the deleted tree was in, whose name the receiver sends.
            let top = if event.source.is_empty() { &event.path } else { &event.source };
            let parent = top.iter().rposition(|&byte| byte == b'/').map_or(&b""[..], |slash| &top[..slash]);
            let phase = if self.late_deletions { Phase::End } else { Phase::Compared };
            return (phase, parent.to_vec(), true, true, count);
        }
        let phase = match event.code.first() {
            // -vv names a file whose attributes changed as it is compared, among those that
            // are right; a hard link is made once the file it links to is there.
            Some(b'.') if !self.itemize && !self.format_set && event.kind != file_type::DIR => Phase::Compared,
            Some(b'h') if event.hardlink_target => Phase::End,
            _ => Phase::Items,
        };
        (phase, event.path.clone(), event.kind == file_type::DIR, false, count)
    }

    /// Count what is new and what is deleted, for `--stats`.
    fn count(event: &OutputEvent) {
        let stats = crate::progress::stats();
        let kind = usize::from(event.kind).min(7);
        if event.code.starts_with(b"*deleting") {
            stats.deleted_by_type[kind].fetch_add(1, Ordering::Relaxed);
        } else if event.code.ends_with(b"+++++++++") {
            stats.new_by_type[kind].fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn push(&mut self, mut event: OutputEvent) {
        crate::progress::file_event(&event);
        Self::count(&event);
        if !self.enabled && self.log_format.is_none() {
            return;
        }
        if self.munge_links && event.kind == file_type::LNK && !event.hardlink_target && !event.target.is_empty() {
            event.target.splice(0..0, crate::transfer::MUNGE_PREFIX.iter().copied());
        }
        let place = self.place(&event, self.lines.len().max(self.log_lines.len()));
        let is_message = event.code == MESSAGE;
        if event.time == 0 {
            event.time = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs() as i64)
                .unwrap_or(0);
        }
        if let Some(format) = self.log_format.as_ref().filter(|_| is_message || self.logged(&event)) {
            let mut text = crate::logfile::stamp().into_bytes();
            if self.server_log {
                event.code.iter_mut().take(1).filter(|sign| **sign == b'<').for_each(|sign| *sign = b'>');
            }
            if is_message {
                text.extend(&event.target);
            } else if event.code.starts_with(b"*deleting") && !says_what(format) {
                text.extend(b"deleting ");
                text.extend(self.render(b"%n", &event));
            } else {
                text.extend(self.render(format, &event));
            }
            text.push(b'\n');
            if self.ordered {
                self.log_lines.push((place.clone(), text));
            } else {
                crate::logfile::raw(&text);
            }
        }
        let deleting = event.code.starts_with(b"*deleting");
        if !self.enabled || !(is_message || if deleting { self.deletions } else { self.names }) {
            return;
        }
        if self.format_set && self.format.is_empty() && !is_message && !deleting {
            return;
        }
        let format: &[u8] = if self.format_set {
            self.format.as_slice()
        } else if self.itemize {
            b"%i %n%L"
        } else if event.code.starts_with(b".") {
            // Its attributes alone changed (-vv).
            b"%n"
        } else {
            b"%n%L"
        };
        let mut text = if is_message {
            event.target
        } else if deleting && !says_what(format) {
            [&b"deleting "[..], &self.render(b"%n", &event)].concat()
        } else {
            self.render(format, &event)
        };
        text.push(b'\n');
        if self.ordered {
            self.lines.push((place, text));
        } else {
            crate::progress::ui_write(false, &text);
        }
    }

    /// Whether rsync would log this item: a dry run logs no regular file and no deletion,
    /// and a deletion on the far side is logged only when `-v` or `-i` shows it (a pulling
    /// client deletes itself, so it always logs them).
    fn logged(&self, event: &OutputEvent) -> bool {
        if event.code.starts_with(b"*deleting") {
            return (self.log_deletions || self.destination.is_some()) && !self.dry_run;
        }
        let itemized = self.log_format.as_ref().is_some_and(|format| format.windows(2).any(|pair| pair == b"%i"));
        if self.server_log && !itemized && !matches!(event.code.first(), Some(b'<' | b'>')) {
            return false;
        }
        !(self.dry_run && event.kind == file_type::REG && !event.code.starts_with(b"h"))
    }

    pub fn flush(&mut self) {
        let order = |left: &(Place, Vec<u8>), right: &(Place, Vec<u8>)| by_place(&left.0, &right.0);
        self.log_lines.sort_by(order);
        for (_, text) in self.log_lines.drain(..) {
            crate::logfile::raw(&text);
        }
        self.lines.sort_by(order);
        if crate::context::with(|context| context.sink.is_some()) {
            for (_, text) in self.lines.drain(..) {
                crate::progress::ui_write(false, &text);
            }
            return;
        }
        if crate::progress::all_to_stderr() {
            for (_, text) in self.lines.drain(..) {
                crate::progress::ui_write(false, &text);
            }
            return;
        }
        let mut stdout = io::stdout().lock();
        for (_, text) in self.lines.drain(..) {
            if stdout.write_all(&text).is_err() {
                break;
            }
        }
        let _ = stdout.flush();
    }

    /// This side's copy of an item: the source when it sends, the destination when it
    /// receives. `%M`, `%B`, `%U`, `%G` and `%C` read it.
    fn own_copy(&self, event: &OutputEvent) -> Option<PathBuf> {
        if event.code.starts_with(b"*deleting") {
            return None;
        }
        if self.pushing {
            (!event.source.is_empty()).then(|| PathBuf::from(OsString::from_vec(event.source.clone())))
        } else {
            let destination = self.destination.as_ref()?;
            Some(if event.path.is_empty() { destination.clone() } else { destination.join(OsStr::from_bytes(&event.path)) })
        }
    }

    /// One item in `format` (`log_formatted` in rsync's log.c), without the newline.
    fn render(&self, format: &[u8], event: &OutputEvent) -> Vec<u8> {
        let mut path = if event.path.is_empty() { b".".to_vec() } else { event.path.clone() };
        let source_dot = event.source.ends_with(b"/.");
        let mut source = if !self.pushing || event.source.is_empty() || event.code.starts_with(b"*deleting") {
            path.clone()
        } else {
            event.source.clone()
        };
        let cut = source.windows(3).any(|part| part == b"/./");
        let absolute = source.starts_with(b"/") && !event.source.is_empty();
        source = normalize(&source);
        if self.relative && self.pushing && absolute && !cut && source == path {
            path.insert(0, b'/');
        }
        if source_dot && source != b"." {
            source.extend_from_slice(b"/.");
        }
        if event.kind == file_type::DIR {
            path.push(b'/');
        }
        let copy = std::cell::OnceCell::new();
        let metadata = || copy.get_or_init(|| self.own_copy(event).and_then(|path| std::fs::symlink_metadata(path).ok())).as_ref();
        let transferred = event.kind == file_type::REG && matches!(event.code.first(), Some(b'<' | b'>'));
        let mut result = Vec::new();
        let mut index = 0;
        while index < format.len() {
            if format[index] != b'%' || index + 1 == format.len() {
                result.push(format[index]);
                index += 1;
                continue;
            }
            let start = index;
            index += 1;
            // `%'l`: grouped digits, then rsync's units.
            let mut human = 0;
            while format.get(index) == Some(&b'\'') {
                human += 1;
                index += 1;
            }
            if index == format.len() {
                break;
            }
            let left = format[index] == b'-';
            if left {
                index += 1;
            }
            let mut width = 0usize;
            while index < format.len() && format[index].is_ascii_digit() {
                width = (width * 10 + usize::from(format[index] - b'0')).min(4096);
                index += 1;
            }
            if index == format.len() {
                break;
            }
            let escape = format[index];
            index += 1;
            let mut prefix = Vec::new();
            let value = match escape {
                b'%' => b"%".to_vec(),
                b'i' => event.code.clone(),
                b'n' => escape_name(&path, self.raw_names),
                b'f' => escape_name(&source, self.raw_names),
                b'L' => match (event.target.is_empty(), width) {
                    (false, _) => {
                        prefix = if event.hardlink_target { b" => ".to_vec() } else { b" -> ".to_vec() };
                        escape_name(&event.target, self.raw_names)
                    }
                    (true, width) if width > 0 => {
                        prefix = b"    ".to_vec();
                        Vec::new()
                    }
                    _ => Vec::new(),
                },
                b'l' => scaled(event.size.max(0) as u64, human),
                b'b' => event.bytes.to_string().into_bytes(),
                b'o' => {
                    if event.code.starts_with(b"*deleting") {
                        b"del.".to_vec()
                    } else if self.pushing {
                        b"send".to_vec()
                    } else {
                        b"recv".to_vec()
                    }
                }
                b't' => crate::ffi::local_time(event.time).into_bytes(),
                b'p' => std::process::id().to_string().into_bytes(),
                b'm' => Vec::new(),
                b'M' => event
                    .mtime
                    .or_else(|| metadata().map(|m| m.mtime()))
                    .map(|time| crate::ffi::local_time(time).replacen(' ', "-", 1).into_bytes())
                    .unwrap_or_default(),
                b'B' => metadata()
                    .map(|m| {
                        let mode = if self.pushing { crate::perms::apply(&self.chmod_rules, m.mode(), event.kind) } else { m.mode() };
                        permission_string(mode).into_bytes()
                    })
                    .unwrap_or_default(),
                b'U' => metadata().map(|m| m.uid().to_string().into_bytes()).unwrap_or_default(),
                b'G' => metadata().map(|m| m.gid().to_string().into_bytes()).unwrap_or_default(),
                // Preserve the default whole-file checksum in the output format.
                b'C' => {
                    let digest = xs_wire::algorithms::ChecksumSuite::LEGACY.whole_file;
                    let sum = self.own_copy(event).filter(|_| transferred && !self.dry_run)
                        .and_then(|path| crate::scan::file_sum(&path, digest).ok());
                    sum.map_or_else(|| vec![b' '; 2 * digest.bytes()], |sum| sum_hex(sum).into_bytes())
                }
                // The file digest size, excluding delta block sums.
                b'c' if self.pushing && transferred => xs_wire::algorithms::ChecksumSuite::LEGACY.whole_file.bytes().to_string().into_bytes(),
                b'c' => b"0".to_vec(),
                // Daemon-only (`%a %h %P %u %g`) and unknown escapes stay as written, as rsync's.
                _ => {
                    result.extend_from_slice(&format[start..index]);
                    continue;
                }
            };
            let mut padded = value;
            if padded.len() < width {
                if left {
                    padded.resize(width, b' ');
                } else {
                    let mut filler = vec![b' '; width - padded.len()];
                    filler.extend_from_slice(&padded);
                    padded = filler;
                }
            }
            result.extend_from_slice(&prefix);
            result.extend_from_slice(&padded);
        }
        result
    }
}

/// `%B`: `rwxr-sr-x`, with the set-id and sticky bits as `ls` shows them.
/// An XXH3-128 sum as rsync's `%C` (and `xxh128sum`) print it: the high half first.
fn sum_hex([low, high]: [u64; 2]) -> String {
    format!("{high:016x}{low:016x}")
}

fn permission_string(mode: u32) -> String {
    let mut out = [b'-'; 9];
    for (i, slot) in out.iter_mut().enumerate() {
        if mode & (1 << (8 - i)) != 0 {
            *slot = b"rwx"[i % 3];
        }
    }
    if mode & 0o4000 != 0 {
        out[2] = if mode & 0o100 != 0 { b's' } else { b'S' };
    }
    if mode & 0o2000 != 0 {
        out[5] = if mode & 0o010 != 0 { b's' } else { b'S' };
    }
    if mode & 0o1000 != 0 {
        out[8] = if mode & 0o001 != 0 { b't' } else { b'T' };
    }
    String::from_utf8(out.to_vec()).unwrap()
}

/// `std::filesystem::path::lexically_normal`, then the sender strips a leading slash.
fn normalize(name: &[u8]) -> Vec<u8> {
    let mut parts: Vec<&[u8]> = Vec::new();
    for part in name.split(|&byte| byte == b'/') {
        match part {
            b"" | b"." => {}
            b".." if !parts.is_empty() && parts.last() != Some(&&b".."[..]) => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    let mut out = Vec::new();
    for part in parts {
        if !out.is_empty() {
            out.push(b'/');
        }
        out.extend_from_slice(part);
    }
    if out.is_empty() {
        out.push(b'.');
    }
    out
}

/// `escaped` in output.cpp: invalid bytes and control bytes become `\#ooo`.
/// Whether the locale's characters are UTF-8, as the environment names it: in the C locale (a
/// cron job's) rsync escapes every other byte.
fn utf8_locale() -> bool {
    static UTF8: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *UTF8.get_or_init(|| {
        let set = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
        cfg!(target_os = "macos")
            || set("LC_ALL").or_else(|| set("LC_CTYPE")).or_else(|| set("LANG")).is_some_and(|name| {
                let name = name.to_string_lossy().to_ascii_lowercase();
                name.contains("utf-8") || name.contains("utf8")
            })
    })
}

pub(crate) fn escape_name(name: &[u8], raw_names: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < name.len() {
        let c = name[i];
        let mut count = match c {
            0x00..=0x7f => 1,
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => 0,
        };
        let mut valid = count > 0 && i + count <= name.len();
        for k in 1..count {
            if !valid {
                break;
            }
            valid = i + k < name.len() && name[i + k] & 0xc0 == 0x80;
        }
        if valid && count >= 3 {
            let next = name[i + 1];
            valid = !(c == 0xe0 && next < 0xa0)
                && !(c == 0xed && next >= 0xa0)
                && !(c == 0xf0 && next < 0x90)
                && !(c == 0xf4 && next >= 0x90);
        }
        if raw_names && c >= 128 {
            valid = true;
            count = 1;
        } else if c >= 128 && !utf8_locale() {
            valid = false;
        }
        let octal_backslash = c == b'\\'
            && i + 4 < name.len()
            && name[i + 1] == b'#'
            && (b'0'..=b'7').contains(&name[i + 2])
            && (b'0'..=b'7').contains(&name[i + 3])
            && (b'0'..=b'7').contains(&name[i + 4]);
        if !valid || (c < 32 && c != b'\t') || c == 127 || octal_backslash {
            out.extend_from_slice(format!("\\#{c:03o}").as_bytes());
            i += 1;
        } else {
            out.extend_from_slice(&name[i..i + count]);
            i += count;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{fmt_count, fmt_num, fmt_num_at, fmt_size, fmt_size_at, permission_string, sum_hex, PLAIN};

    #[test]
    fn permissions_and_checksums_read_as_rsyncs_log_escapes() {
        assert_eq!(permission_string(0o644), "rw-r--r--");
        assert_eq!(permission_string(0o40755), "rwxr-xr-x");
        assert_eq!(permission_string(0o4755), "rwsr-xr-x");
        assert_eq!(permission_string(0o2644), "rw-r-Sr--");
        assert_eq!(permission_string(0o1777), "rwxrwxrwt");
        assert_eq!(permission_string(0o1776), "rwxrwxrwT");
        let path = std::env::temp_dir().join(format!("xs-rs-sum-{}", std::process::id()));
        std::fs::write(&path, b"hello").unwrap();
        // `printf hello | xxh128sum`
        let digest = xs_wire::algorithms::ChecksumSuite::LEGACY.whole_file;
        assert_eq!(sum_hex(crate::scan::file_sum(&path, digest).unwrap()), "b5e9c1ad071b3e7fc779cfaa5e523818");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn counts_and_sizes_read_as_the_cpp_summary_prints_them() {
        assert_eq!(fmt_num(0), "0");
        assert_eq!(fmt_num(999), "999");
        assert_eq!(fmt_num(1000), "1,000");
        assert_eq!(fmt_num(1_234_567), "1,234,567");
        assert_eq!(fmt_size(0), "0B");
        assert_eq!(fmt_size(999), "999B");
        assert_eq!(fmt_size(1000), "1.00K");
        assert_eq!(fmt_size(12_345), "12.3K");
        assert_eq!(fmt_size(123_456_789), "123M");
        assert_eq!(fmt_size(1_900_000_000), "1.90G");
    }

    #[test]
    fn h_scales_counts_and_hh_uses_binary_units() {
        assert_eq!(fmt_num_at(999, 1), "999");
        assert_eq!(fmt_num_at(1_048_576, 1), "1.05M");
        assert_eq!(fmt_num_at(1_048_576, 2), "1.00Mi");
        assert_eq!((fmt_num_at(1_048_576, 0), fmt_num_at(1_048_576, PLAIN)), ("1,048,576".into(), "1048576".into()));
        assert_eq!(fmt_size_at(1_048_576, 1), "1.05M");
        assert_eq!(fmt_size_at(1_048_576, 2), "1.00M");
        assert_eq!(fmt_size_at(1023, 2), "1023B");
        assert_eq!(fmt_count(12_900.0), "12.9k");
        assert_eq!(fmt_count(250_000.0), "250k");
    }
}

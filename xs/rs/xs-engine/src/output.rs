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

/// `-h` levels: 1 prints counts in units of 1000, 2 in units of 1024.
pub fn set_human(level: u8) {
    crate::context::with(|context| context.human.store(level, Ordering::Relaxed));
}

/// The size base: 1000, or 1024 with `-hh` (`human_base` in `src/util.cpp`).
pub fn human_base() -> f64 {
    base_at(human())
}

fn base_at(level: u8) -> f64 {
    if level > 1 {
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
        return format!("{scaled:.2}{}", UNITS[unit]);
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

pub struct Output {
    itemize: bool,
    format: Vec<u8>,
    format_set: bool,
    pushing: bool,
    raw_names: bool,
    /// Items are printed on stdout.
    enabled: bool,
    /// `--log-file-format`, while a log file is open.
    log_format: Option<Vec<u8>>,
    /// rsync logs a deletion only when `-v` or `-i` shows it.
    log_deletions: bool,
    dry_run: bool,
    /// A pulling client's destination: where its copy of each item is.
    destination: Option<PathBuf>,
    chmod_rules: Vec<crate::perms::PermissionRule>,
    ordered: bool,
    lines: Vec<(Vec<u8>, Vec<u8>)>,
    log_lines: Vec<(Vec<u8>, Vec<u8>)>,
}

impl Output {
    pub fn new(options: &Options, verbose: i64) -> Self {
        Self {
            itemize: options.itemize_level > 0,
            format: options.out_format.clone(),
            format_set: options.out_format_set,
            pushing: options.pushing,
            raw_names: options.raw_names,
            enabled: options.stdout_events(verbose) && !(options.out_format_set && options.out_format.is_empty()),
            log_format: options.log_format.clone().filter(|_| crate::logfile::active()),
            log_deletions: verbose > 0 || options.itemize_level > 0,
            dry_run: options.dry_run,
            destination: None,
            chmod_rules: options.chmod_rules.clone(),
            ordered: !io::stdout().is_terminal(),
            lines: Vec::new(),
            log_lines: Vec::new(),
        }
    }

    /// A pulling client: each item's own copy is under `destination`.
    pub fn set_destination(&mut self, destination: &Path) {
        self.destination = Some(destination.to_path_buf());
    }

    pub fn push(&mut self, mut event: OutputEvent) {
        crate::progress::file_event(&event);
        if !self.enabled && self.log_format.is_none() {
            return;
        }
        if event.time == 0 {
            event.time = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs() as i64)
                .unwrap_or(0);
        }
        if let Some(format) = self.log_format.as_ref().filter(|_| self.logged(&event)) {
            let mut text = crate::logfile::stamp().into_bytes();
            text.extend(self.render(format, &event));
            text.push(b'\n');
            if self.ordered {
                self.log_lines.push((event.path.clone(), text));
            } else {
                crate::logfile::raw(&text);
            }
        }
        if !self.enabled {
            return;
        }
        let format: &[u8] = if self.format_set {
            self.format.as_slice()
        } else if self.itemize {
            b"%i %n%L"
        } else {
            b"%n%L"
        };
        let mut text = self.render(format, &event);
        if !self.format_set && !self.itemize && event.code.starts_with(b"*deleting") {
            text.splice(0..0, b"deleting ".iter().copied());
        }
        text.push(b'\n');
        if self.ordered {
            self.lines.push((event.path, text));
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
        !(self.dry_run && event.kind == file_type::REG)
    }

    pub fn flush(&mut self) {
        let order = |left: &(Vec<u8>, Vec<u8>), right: &(Vec<u8>, Vec<u8>)| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1));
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
        let mut source = if !self.pushing || event.source.is_empty() { path.clone() } else { event.source.clone() };
        source = normalize(&source);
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
                b'l' => event.size.to_string().into_bytes(),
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
                b'M' => metadata().map(|m| crate::ffi::local_time(m.mtime()).replacen(' ', "-", 1).into_bytes()).unwrap_or_default(),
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
    use super::{fmt_count, fmt_num, fmt_num_at, fmt_size, fmt_size_at, permission_string, sum_hex};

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
        assert_eq!(fmt_num_at(1_048_576, 2), "1.00M");
        assert_eq!(fmt_size_at(1_048_576, 1), "1.05M");
        assert_eq!(fmt_size_at(1_048_576, 2), "1.00M");
        assert_eq!(fmt_size_at(1023, 2), "1023B");
        assert_eq!(fmt_count(12_900.0), "12.9k");
        assert_eq!(fmt_count(250_000.0), "250k");
    }
}

//! `--explain=PATH` (UX-U21): whether a copy would send a file, and why.
//!
//! It is a dry run that also lists what it would leave alone, and a look at the destination.

use std::ffi::OsString;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;

use crate::cli::{self, Cli};
use crate::plan::{self, Failure};

/// Entries to explain when several end in the path given.
const SHOWN: usize = 20;

/// Whether the entry `name` is what a person means by `path`: its name in the copy, the end of
/// it, or a longer path that ends in it.
fn is_meant(name: &[u8], path: &[u8]) -> bool {
    fn bare(path: &[u8]) -> &[u8] {
        let path = path.strip_prefix(b"./").unwrap_or(path);
        path.strip_suffix(b"/").unwrap_or(path)
    }
    let ends = |long: &[u8], short: &[u8]| long.strip_suffix(short).is_some_and(|rest| rest.is_empty() || rest.ends_with(b"/"));
    let (name, path) = (bare(name), bare(path));
    !path.is_empty() && !name.is_empty() && name != b"." && (ends(name, path) || ends(path, name))
}

/// Seconds since 1970 of `2026/12/23-10:42:13`, as if it were UTC: only for differences.
fn seconds(time: &str) -> Option<i64> {
    let numbers: Vec<i64> = time.split(['/', '-', ':', ' ']).map(|part| part.parse().ok()).collect::<Option<_>>()?;
    let [year, month, day, hour, minute, second] = numbers[..] else { return None };
    let days = crate::s3::days_from_civil(year, u32::try_from(month).ok()?, u32::try_from(day).ok()?);
    Some(days * 86_400 + hour * 3600 + minute * 60 + second)
}

#[derive(Debug, PartialEq, Eq)]
struct Entry {
    size: u64,
    time: String,
}

/// The source's side of a change.
fn source(change: &str) -> Option<Entry> {
    let mut fields = change.get(12..)?.split(' ');
    Some(Entry { size: fields.next()?.replace(',', "").parse().ok()?, time: fields.next()?.replace('-', " ") })
}

/// The destination's side, from a line of a listing.
fn destination(line: &str) -> Option<Entry> {
    let mut fields = line.split_whitespace().skip(1);
    Some(Entry { size: fields.next()?.replace(',', "").parse().ok()?, time: format!("{} {}", fields.next()?, fields.next()?) })
}

/// What another time may mean, by how far apart the two are.
fn about_time(seconds: i64) -> &'static str {
    match seconds.abs() {
        1 | 2 => ". FAT keeps times to two seconds only: --modify-window=1 allows for it",
        apart if apart % 900 == 0 && apart <= 14 * 3600 => {
            ". That is a whole time zone or summer time away, as FAT disks give: --modify-window=3601 allows for an hour"
        }
        _ => "",
    }
}

fn by_size(now: Option<&Entry>, there: Option<&Entry>) -> String {
    match (now, there) {
        (Some(now), Some(there)) if now.size != there.size => {
            let number = crate::output::fmt_num;
            format!("the size differs ({} there, {} in the source)", number(there.size), number(now.size))
        }
        _ => "the size differs".into(),
    }
}

fn by_time(now: Option<&Entry>, there: Option<&Entry>) -> String {
    let (Some(now), Some(there)) = (now, there) else { return "the time differs".into() };
    let apart = seconds(&now.time).zip(seconds(&there.time)).map(|(now, there)| now - there);
    let Some(apart) = apart.filter(|apart| *apart != 0) else { return "the time differs by less than a second".into() };
    let count = crate::output::fmt_num(apart.unsigned_abs());
    let unit = if apart.abs() == 1 { "second" } else { "seconds" };
    let order = if apart > 0 { "newer" } else { "older" };
    format!("the source is {count} {unit} {order} ({} there, {} in the source){}", there.time, now.time, about_time(apart))
}

/// A change in words. `there` is the line that lists the entry at the destination.
fn why(change: &str, there: Option<&str>, checksum: bool) -> String {
    if plan::deletes(change) {
        return "would be deleted: it is not in the source".into();
    }
    let code = plan::code(change);
    let bytes = code.as_bytes();
    let flag = |at: usize| bytes.get(at).copied().unwrap_or(b' ');
    let folder = flag(1) == b'd';
    if code.ends_with("+++++++++") {
        return if folder {
            "would be made: it is not at the destination".into()
        } else {
            "would be sent: it is not at the destination".into()
        };
    }
    let (now, there) = (source(change), there.and_then(destination));
    let (now, there) = (now.as_ref(), there.as_ref());
    let mut reasons: Vec<String> = Vec::new();
    if flag(3) == b's' {
        reasons.push(by_size(now, there));
    }
    if flag(2) == b'c' {
        reasons.push(if flag(1) == b'L' { "it points to something else there" } else { "the contents differ" }.into());
    }
    if matches!(flag(4), b't' | b'T') {
        reasons.push(by_time(now, there));
    }
    let kept: Vec<&str> = crate::diff::attributes(code).into_iter().filter(|what| *what != "time").collect();
    if !kept.is_empty() {
        reasons.push(format!("these differ: {}", kept.join(", ")));
    }
    if matches!(flag(0), b'<' | b'>') {
        if reasons.is_empty() {
            reasons.push("the options ask to look at every file".into());
        }
        return format!("would be sent: {}", reasons.join("; "));
    }
    match reasons.is_empty() {
        false => format!("contents would stay, and be brought up to date: {}", reasons.join("; ")),
        true if folder => "is up to date".into(),
        true if checksum => "would not be sent: the contents are the same".into(),
        true => "would not be sent: the size and the time are the same (-c compares the contents)".into(),
    }
}

fn explain(path: &OsString, args: &[OsString]) -> Result<i32, Failure> {
    let cli: Cli = plan::usable(args, "--explain")?;
    let path = path.as_bytes();
    if path.is_empty() {
        return Err((1, "--explain needs the name of a file in the copy".into()));
    }
    // Twice, `-i` names what stays as it is too.
    let (code, text) = plan::dry_run_with(args, &cli, &["-ii"])?;
    if !matches!(code, 0 | 23 | 24) {
        return Err((code, String::new()));
    }
    let meant: Vec<&str> =
        plan::changes(&text).into_iter().filter(|change| is_meant(&plan::unescape(plan::name(change)), path)).collect();
    if meant.is_empty() {
        let path = String::from_utf8_lossy(path);
        return Err((
            23,
            format!(
                "{path} is no part of this copy: it is not in the source, or an exclude rule or another option leaves it out"
            ),
        ));
    }
    let mut out = std::io::stdout().lock();
    for change in meant.iter().take(SHOWN) {
        let name = plan::unescape(plan::name(change));
        let is_there = !plan::deletes(change) && !plan::code(change).ends_with("+++++++++");
        let there = if is_there && name != b"./" {
            plan::look(&cli, std::slice::from_ref(&name), cli.paths.len() == 2 && lone(&cli))?
        } else {
            Default::default()
        };
        let line = there.iter().find(|line| plan::listed(line).is_some_and(|listed| is_meant(&listed, &name)));
        if writeln!(out, "{} {}", plan::escape(&name), why(change, line.map(String::as_str), cli.options.checksum)).is_err() {
            break;
        }
    }
    if meant.len() > SHOWN {
        let _ = writeln!(out, "and {} more", meant.len() - SHOWN);
    }
    Ok(0)
}

/// Whether the destination may be the file itself: a copy of one file here.
fn lone(cli: &Cli) -> bool {
    let source = &cli.paths[0];
    !cli::parse_remote(source).remote && std::path::Path::new(source).is_file()
}

/// `--explain` among `args`: do it, and return the exit code.
pub fn run(args: &[OsString]) -> Option<i32> {
    let mut args = args.to_vec();
    let result = match plan::take(&mut args, "--explain") {
        Ok(None) => return None,
        Ok(Some(path)) => explain(&path, &args),
        Err(failure) => Err(failure),
    };
    Some(crate::backup::finish(result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_names_an_entry_however_it_is_written() {
        for path in ["photos/a.jpg", "a.jpg", "./photos/a.jpg", "/home/me/photos/a.jpg"] {
            assert!(is_meant(b"photos/a.jpg", path.as_bytes()), "{path}");
        }
        for path in ["b/a.jpg", "ta.jpg", "photos", ""] {
            assert!(!is_meant(b"photos/a.jpg", path.as_bytes()), "{path}");
        }
        assert!(is_meant(b"photos/", b"photos") && !is_meant(b"./", b"."));
    }

    #[test]
    fn times_apart_are_counted_and_explained() {
        let change = ">f..t...... 1,204 2026/12/23-10:42:13 rw-r--r-- 501:0 a//";
        let words = why(change, Some("-rw-r--r--          1,204 2026/12/23 09:42:13 a"), false);
        assert!(words.contains("3,600 seconds newer") && words.contains("summer time"), "{words}");
        let words = why(change, Some("-rw-r--r--          1,204 2026/12/23 10:42:15 a"), false);
        assert!(words.contains("2 seconds older") && words.contains("FAT"), "{words}");
        let words = why(change, Some("-rw-r--r--          1,204 2025/12/23 10:42:15 a"), false);
        assert!(words.contains("31,535,998 seconds newer") && !words.contains("FAT"), "{words}");
    }
}

//! The search query grammar (plan §6.8, research.md Part 1 "Search").
//!
//! A query is a list of terms separated by spaces; every term must hold. A term is a word, a
//! `"quoted phrase"`, or a `key:value` filter, and `-` in front negates it.
//!
//! | Term | Matches |
//! |---|---|
//! | `report`, `"q3 report"` | the name contains it (case-insensitive) |
//! | `*.rs`, `IMG_????.jpg` | the name matches the glob (case-insensitive) |
//! | `ext:pdf`, `ext:jpg,png` | the extension is one of them |
//! | `kind:image` | `folder`, `file`, `link`, or a file class: `image`, `video`, `audio`, `document`, `archive`, `code`, `diskimage`, `program`, `database` |
//! | `size:>1GB`, `size:<=500KB`, `size:large` | size compared (`B`, `KB`, `MB`, `GB`, `TB` are decimal, `KiB`… binary; no operator means at least); Explorer's buckets `empty`, `tiny`, `small`, `medium`, `large`, `huge`, `gigantic` |
//! | `modified:today`, `modified:2026-11`, `modified:<7d`, `modified:>2025-01-01` | modification time: `today`, `yesterday`, `this-week`, `last-week`, `this-month`, `last-month`, `this-year`, `last-year`; a date or month or year (that period); `<`/`>` with a date; `<7d` within the last 7 days, `>7d` older (`d`, `w`, `m`, `y`) |
//! | `path:photos` | the full path contains it |
//! | `tag:invoice` | the file has that tag (`user.xdg.tags`) |
//! | `content:"total due"` | the file's text contains it (case-insensitive) |
//! | `hidden:yes` / `hidden:no` | dot names |

use std::ffi::OsStr;
use std::path::Path;
use std::time::SystemTime;

use anyhow::{Context, bail};
use globset::{GlobBuilder, GlobMatcher};
use jiff::{Span, Timestamp, Zoned, civil, tz::TimeZone};
use xx_du::classes::Class;

/// A parsed query. Every term must hold.
#[derive(Clone, Debug, Default)]
pub struct Query {
    pub terms: Vec<Term>,
}

#[derive(Clone, Debug)]
pub struct Term {
    pub negated: bool,
    pub test: Test,
}

#[derive(Clone, Debug)]
pub enum Test {
    /// The name contains this, lowercased.
    Name(String),
    /// The name matches this glob (case-insensitive).
    Glob(GlobMatcher),
    /// The extension (lowercase, without the dot) is one of these.
    Ext(Vec<String>),
    Kind(Kind),
    /// Size in bytes within `[min, max]`.
    Size {
        min: u64,
        max: u64,
    },
    /// Modified within `[from, to)`.
    Modified {
        from: Option<Timestamp>,
        to: Option<Timestamp>,
    },
    /// The full path contains this, lowercased.
    Path(String),
    /// The file carries this tag (compared case-insensitively).
    Tag(String),
    /// The file's text contains this (case-insensitive).
    Content(String),
    Hidden(bool),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Folder,
    File,
    Link,
    Class(Class),
}

/// What a test sees of one file without reading it.
pub struct Candidate<'a> {
    pub path: &'a Path,
    pub name: &'a OsStr,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

/// Reads what the cheap tests can't see: tags and content.
pub trait Probe {
    fn tags(&mut self, path: &Path) -> Vec<String>;
    fn contains(&mut self, path: &Path, needle: &str) -> bool;
}

impl Query {
    /// Parse `text`, with relative dates measured from `now`.
    pub fn parse(text: &str, now: &Zoned) -> anyhow::Result<Self> {
        let mut terms = Vec::new();
        for token in tokens(text)? {
            terms.push(term(&token, now)?);
        }
        Ok(Self { terms })
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    /// Whether any term reads file contents (the walk then skips folders for those tests).
    pub fn reads_content(&self) -> bool {
        self.terms
            .iter()
            .any(|term| matches!(term.test, Test::Content(_)))
    }

    /// Whether `candidate` matches. Cheap tests run first, so tags and content are read only
    /// for files every other term already accepts.
    pub fn matches(&self, candidate: &Candidate, probe: &mut dyn Probe) -> bool {
        let costly = |test: &Test| matches!(test, Test::Tag(_) | Test::Content(_));
        for pass in [false, true] {
            for term in self.terms.iter().filter(|term| costly(&term.test) == pass) {
                if term.test.holds(candidate, probe) == term.negated {
                    return false;
                }
            }
        }
        true
    }
}

impl Test {
    fn holds(&self, c: &Candidate, probe: &mut dyn Probe) -> bool {
        let name = || c.name.to_string_lossy().to_lowercase();
        match self {
            Test::Name(part) => name().contains(part.as_str()),
            Test::Glob(glob) => glob.is_match(c.name),
            Test::Ext(list) => extension(c.name).is_some_and(|ext| list.contains(&ext)),
            Test::Kind(Kind::Folder) => c.is_dir,
            Test::Kind(Kind::File) => !c.is_dir,
            Test::Kind(Kind::Link) => c.is_symlink,
            Test::Kind(Kind::Class(class)) => {
                !c.is_dir
                    && Class::of_file(std::os::unix::ffi::OsStrExt::as_bytes(c.name)) == *class
            }
            Test::Size { min, max } => !c.is_dir && (*min..=*max).contains(&c.size),
            Test::Modified { from, to } => c
                .modified
                .and_then(|time| Timestamp::try_from(time).ok())
                .is_some_and(|time| {
                    from.is_none_or(|from| time >= from) && to.is_none_or(|to| time < to)
                }),
            Test::Path(part) => c
                .path
                .to_string_lossy()
                .to_lowercase()
                .contains(part.as_str()),
            Test::Tag(tag) => probe
                .tags(c.path)
                .iter()
                .any(|have| have.to_lowercase() == *tag),
            Test::Content(needle) => !c.is_dir && probe.contains(c.path, needle),
            Test::Hidden(hidden) => {
                std::os::unix::ffi::OsStrExt::as_bytes(c.name).starts_with(b".") == *hidden
            }
        }
    }
}

fn extension(name: &OsStr) -> Option<String> {
    let name = name.to_string_lossy();
    let (stem, ext) = name.rsplit_once('.')?;
    (!stem.is_empty() && !ext.is_empty()).then(|| ext.to_lowercase())
}

/// Split on spaces outside double quotes. `key:"a b"` stays one token, quotes removed.
fn tokens(text: &str) -> anyhow::Result<Vec<String>> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut started = false;
    for ch in text.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    tokens.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            c => {
                current.push(c);
                started = true;
            }
        }
    }
    if quoted {
        bail!("A quote is missing its closing \"");
    }
    if started {
        tokens.push(current);
    }
    Ok(tokens)
}

fn term(token: &str, now: &Zoned) -> anyhow::Result<Term> {
    let (negated, body) = match token.strip_prefix('-') {
        Some(rest) if !rest.is_empty() => (true, rest),
        _ => (false, token),
    };
    let test = match body.split_once(':') {
        Some((key, value)) if is_key(key) => {
            let value = value.trim();
            if value.is_empty() {
                bail!("“{key}:” needs a value");
            }
            filter(&key.to_lowercase(), value, now)?
        }
        _ => name_test(body)?,
    };
    Ok(Term { negated, test })
}

const KEYS: [&str; 12] = [
    "name", "ext", "kind", "type", "size", "modified", "date", "path", "in", "tag", "content",
    "hidden",
];

fn is_key(key: &str) -> bool {
    KEYS.contains(&key.to_lowercase().as_str()) || key.eq_ignore_ascii_case("contains")
}

fn name_test(text: &str) -> anyhow::Result<Test> {
    if text.contains(['*', '?', '[']) {
        let glob = GlobBuilder::new(text)
            .case_insensitive(true)
            .literal_separator(true)
            .build()
            .with_context(|| format!("“{text}” isn't a valid pattern"))?;
        Ok(Test::Glob(glob.compile_matcher()))
    } else {
        Ok(Test::Name(text.to_lowercase()))
    }
}

fn filter(key: &str, value: &str, now: &Zoned) -> anyhow::Result<Test> {
    Ok(match key {
        "name" => name_test(value)?,
        "ext" => Test::Ext(
            value
                .split(',')
                .map(|ext| ext.trim().trim_start_matches('.').to_lowercase())
                .filter(|ext| !ext.is_empty())
                .collect(),
        ),
        "kind" | "type" => Test::Kind(kind(value)?),
        "size" => {
            let (min, max) = size(value)?;
            Test::Size { min, max }
        }
        "modified" | "date" => {
            let (from, to) = date(value, now)?;
            Test::Modified { from, to }
        }
        "path" | "in" => Test::Path(value.to_lowercase()),
        "tag" => Test::Tag(value.to_lowercase()),
        "content" | "contains" => Test::Content(value.to_owned()),
        "hidden" => Test::Hidden(match value.to_lowercase().as_str() {
            "yes" | "true" | "1" => true,
            "no" | "false" | "0" => false,
            _ => bail!("hidden: takes yes or no"),
        }),
        _ => unreachable!("is_key admitted {key}"),
    })
}

fn kind(value: &str) -> anyhow::Result<Kind> {
    Ok(match value.to_lowercase().as_str() {
        "folder" | "folders" | "dir" | "directory" => Kind::Folder,
        "file" | "files" => Kind::File,
        "link" | "symlink" => Kind::Link,
        "image" | "images" | "picture" | "pictures" | "photo" | "photos" => {
            Kind::Class(Class::Image)
        }
        "video" | "videos" | "movie" | "movies" => Kind::Class(Class::Video),
        "audio" | "music" | "sound" => Kind::Class(Class::Audio),
        "document" | "documents" | "doc" | "docs" => Kind::Class(Class::Document),
        "archive" | "archives" => Kind::Class(Class::Archive),
        "code" | "text" | "source" => Kind::Class(Class::Code),
        "diskimage" | "iso" => Kind::Class(Class::DiskImage),
        "program" | "programs" | "executable" => Kind::Class(Class::Executable),
        "database" | "databases" => Kind::Class(Class::Database),
        other => bail!(
            "kind:{other} isn't known; try folder, file, image, video, audio, document, archive or code"
        ),
    })
}

/// `>1GB`, `<=500KB`, `10MB` (at least), or a bucket name. Inclusive byte range.
fn size(value: &str) -> anyhow::Result<(u64, u64)> {
    const KB: u64 = 1000;
    let bucket = match value.to_lowercase().as_str() {
        "empty" => Some((0, 0)),
        "tiny" => Some((0, 16 * KB)),
        "small" => Some((16 * KB, KB * KB)),
        "medium" => Some((KB * KB, 128 * KB * KB)),
        "large" => Some((128 * KB * KB, KB * KB * KB)),
        "huge" => Some((KB * KB * KB, 4 * KB * KB * KB)),
        "gigantic" => Some((4 * KB * KB * KB, u64::MAX)),
        _ => None,
    };
    if let Some(range) = bucket {
        return Ok(range);
    }
    let (op, number) = operator(value);
    let bytes = bytes(number).with_context(|| {
        format!("size:{value} isn't a size; try size:>10MB, size:<1GB or size:large")
    })?;
    Ok(match op {
        Op::Lt => (0, bytes.saturating_sub(1)),
        Op::Le => (0, bytes),
        Op::Gt => (bytes.saturating_add(1), u64::MAX),
        Op::Ge | Op::None => (bytes, u64::MAX),
        Op::Eq => (bytes, bytes),
    })
}

fn bytes(text: &str) -> Option<u64> {
    let text = text.trim();
    let split = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: f64 = number.parse().ok()?;
    let scale: f64 = match unit.trim().to_lowercase().as_str() {
        "" | "b" => 1.,
        "k" | "kb" => 1e3,
        "m" | "mb" => 1e6,
        "g" | "gb" => 1e9,
        "t" | "tb" => 1e12,
        "kib" => 1024.,
        "mib" => 1024. * 1024.,
        "gib" => 1024. * 1024. * 1024.,
        "tib" => 1024f64.powi(4),
        _ => return None,
    };
    (number >= 0.).then(|| (number * scale).round() as u64)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Op {
    None,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
}

fn operator(value: &str) -> (Op, &str) {
    for (prefix, op) in [
        ("<=", Op::Le),
        (">=", Op::Ge),
        ("<", Op::Lt),
        (">", Op::Gt),
        ("=", Op::Eq),
    ] {
        if let Some(rest) = value.strip_prefix(prefix) {
            return (op, rest);
        }
    }
    (Op::None, value)
}

type Range = (Option<Timestamp>, Option<Timestamp>);

/// A modification time range `[from, to)`.
fn date(value: &str, now: &Zoned) -> anyhow::Result<Range> {
    let tz = now.time_zone().clone();
    let today = now.date();
    let at = |day: civil::Date| -> anyhow::Result<Timestamp> {
        Ok(day.to_zoned(tz.clone())?.timestamp())
    };
    let period = |from: civil::Date, to: civil::Date| -> anyhow::Result<Range> {
        Ok((Some(at(from)?), Some(at(to)?)))
    };
    let week_start =
        today.checked_sub(Span::new().days(i64::from(today.weekday().to_monday_zero_offset())))?;
    let month_start = today.first_of_month();
    let year_start = civil::date(today.year(), 1, 1);
    let keyword = match value.to_lowercase().as_str() {
        "today" => Some(period(today, today.tomorrow()?)?),
        "yesterday" => Some(period(today.yesterday()?, today)?),
        "this-week" | "thisweek" => Some(period(
            week_start,
            week_start.checked_add(Span::new().weeks(1))?,
        )?),
        "last-week" | "lastweek" => Some(period(
            week_start.checked_sub(Span::new().weeks(1))?,
            week_start,
        )?),
        "this-month" | "thismonth" => Some(period(
            month_start,
            month_start.checked_add(Span::new().months(1))?,
        )?),
        "last-month" | "lastmonth" => Some(period(
            month_start.checked_sub(Span::new().months(1))?,
            month_start,
        )?),
        "this-year" | "thisyear" => Some(period(
            year_start,
            year_start.checked_add(Span::new().years(1))?,
        )?),
        "last-year" | "lastyear" => Some(period(
            year_start.checked_sub(Span::new().years(1))?,
            year_start,
        )?),
        _ => None,
    };
    if let Some(range) = keyword {
        return Ok(range);
    }
    let (op, rest) = operator(value);
    // Relative: <7d is within the last 7 days, >7d older than that.
    if let Some(span) = relative(rest) {
        let edge = now.checked_sub(span)?.timestamp();
        return Ok(match op {
            Op::Lt | Op::Le | Op::None => (Some(edge), None),
            Op::Gt | Op::Ge => (None, Some(edge)),
            Op::Eq => bail!("modified:={rest} isn't a date; use < or >"),
        });
    }
    let (from, to) = calendar(rest).with_context(|| {
        format!("modified:{value} isn't a date; try today, this-week, 2026-11, <7d or >2025-01-01")
    })?;
    let (from, to) = (at(from)?, at(to)?);
    Ok(match op {
        Op::None | Op::Eq => (Some(from), Some(to)),
        Op::Lt => (None, Some(from)),
        Op::Le => (None, Some(to)),
        Op::Gt => (Some(to), None),
        Op::Ge => (Some(from), None),
    })
}

/// `7d`, `2w`, `3m`, `1y`.
fn relative(text: &str) -> Option<Span> {
    let (number, unit) = text.split_at(text.len().checked_sub(1)?);
    let n: i64 = number.parse().ok()?;
    Some(match unit {
        "d" => Span::new().days(n),
        "w" => Span::new().weeks(n),
        "m" => Span::new().months(n),
        "y" => Span::new().years(n),
        _ => return None,
    })
}

/// `2026`, `2026-11` or `2026-11-30`: the period `[start, end)`.
fn calendar(text: &str) -> Option<(civil::Date, civil::Date)> {
    let parts: Vec<_> = text.split('-').collect();
    let num = |s: &str| s.parse::<i16>().ok();
    match parts.as_slice() {
        [y] if y.len() == 4 => {
            let start = civil::Date::new(num(y)?, 1, 1).ok()?;
            Some((start, start.checked_add(Span::new().years(1)).ok()?))
        }
        [y, m] => {
            let start = civil::Date::new(num(y)?, num(m)?.try_into().ok()?, 1).ok()?;
            Some((start, start.checked_add(Span::new().months(1)).ok()?))
        }
        [y, m, d] => {
            let start =
                civil::Date::new(num(y)?, num(m)?.try_into().ok()?, num(d)?.try_into().ok()?)
                    .ok()?;
            Some((start, start.tomorrow().ok()?))
        }
        _ => None,
    }
}

/// The current time in the local time zone, for [`Query::parse`].
pub fn now() -> Zoned {
    Zoned::now().with_time_zone(TimeZone::system())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    struct NoIo;
    impl Probe for NoIo {
        fn tags(&mut self, _: &Path) -> Vec<String> {
            vec!["Invoice".into()]
        }
        fn contains(&mut self, _: &Path, needle: &str) -> bool {
            needle == "total"
        }
    }

    /// Wednesday 2026-12-02 10:00 UTC.
    fn now() -> Zoned {
        "2026-12-02T10:00:00+00:00[UTC]".parse().unwrap()
    }

    fn q(text: &str) -> Query {
        Query::parse(text, &now()).unwrap()
    }

    fn file(path: &str, size: u64, modified: &str) -> (PathBuf, u64, SystemTime) {
        let time: Timestamp = modified.parse().unwrap();
        (PathBuf::from(path), size, SystemTime::from(time))
    }

    fn hit(query: &Query, (path, size, modified): &(PathBuf, u64, SystemTime)) -> bool {
        let c = Candidate {
            path,
            name: path.file_name().unwrap(),
            is_dir: path.to_string_lossy().ends_with('/'),
            is_symlink: false,
            size: *size,
            modified: Some(*modified),
        };
        query.matches(&c, &mut NoIo)
    }

    #[test]
    fn words_are_case_insensitive_and_all_must_match() {
        let f = file("/home/u/Q3 Report.PDF", 10, "2026-11-30T12:00:00Z");
        assert!(hit(&q("report"), &f));
        assert!(hit(&q("q3 REPORT"), &f));
        assert!(hit(&q("\"q3 report\""), &f));
        assert!(!hit(&q("q4 report"), &f));
        assert!(!hit(&q("-report"), &f));
        assert!(hit(&q("-draft report"), &f));
    }

    #[test]
    fn globs_and_extensions() {
        let f = file("/p/IMG_0042.JPG", 10, "2026-11-30T12:00:00Z");
        assert!(hit(&q("*.jpg"), &f));
        assert!(hit(&q("img_????.jpg"), &f));
        assert!(!hit(&q("*.png"), &f));
        assert!(hit(&q("ext:jpg"), &f));
        assert!(hit(&q("ext:.png,jpg"), &f));
        assert!(!hit(&q("ext:png"), &f));
        assert!(hit(&q("kind:image"), &f));
        assert!(hit(&q("kind:file"), &f));
        assert!(!hit(&q("kind:folder"), &f));
        assert!(!hit(&q("kind:video"), &f));
    }

    #[test]
    fn sizes() {
        let f = file("/p/big.iso", 2_500_000_000, "2026-11-30T12:00:00Z");
        assert!(hit(&q("size:>1GB"), &f));
        assert!(hit(&q("size:1GB"), &f), "no operator means at least");
        assert!(!hit(&q("size:<1GB"), &f));
        assert!(hit(&q("size:<=2.5GB"), &f));
        assert!(!hit(&q("size:<2.5GB"), &f));
        assert!(hit(&q("size:huge"), &f));
        assert!(!hit(&q("size:large"), &f));
        assert!(hit(&q("size:>2GiB"), &f));
        assert!(Query::parse("size:lots", &now()).is_err());
    }

    #[test]
    fn dates_relative_to_now() {
        let today = file("/p/a", 1, "2026-12-02T08:00:00Z");
        let monday = file("/p/b", 1, "2026-11-30T08:00:00Z");
        let last_week = file("/p/c", 1, "2026-11-26T08:00:00Z");
        let last_year = file("/p/d", 1, "2025-06-01T08:00:00Z");
        assert!(hit(&q("modified:today"), &today));
        assert!(!hit(&q("modified:today"), &monday));
        assert!(
            hit(&q("modified:this-week"), &monday),
            "weeks start on Monday"
        );
        assert!(!hit(&q("modified:this-week"), &last_week));
        assert!(hit(&q("modified:last-week"), &last_week));
        assert!(hit(&q("modified:this-month"), &today));
        assert!(!hit(&q("modified:this-month"), &last_week));
        assert!(hit(&q("modified:last-year"), &last_year));
        assert!(hit(&q("modified:2026-11"), &last_week));
        assert!(hit(&q("modified:2025"), &last_year));
        assert!(hit(&q("modified:2026-11-26"), &last_week));
        assert!(
            hit(&q("modified:<7d"), &last_week),
            "within the last 7 days"
        );
        assert!(!hit(&q("modified:<7d"), &last_year));
        assert!(hit(&q("modified:>30d"), &last_year), "older than 30 days");
        assert!(hit(&q("modified:<2026-01-01"), &last_year));
        assert!(!hit(&q("modified:>2026-01-01"), &last_year));
        assert!(Query::parse("modified:someday", &now()).is_err());
    }

    #[test]
    fn path_tag_and_content_use_the_probe_only_when_needed() {
        let f = file("/home/u/Photos/a.txt", 1, "2026-12-02T08:00:00Z");
        assert!(hit(&q("path:photos"), &f));
        assert!(hit(&q("in:Photos"), &f));
        assert!(hit(&q("tag:invoice"), &f));
        assert!(!hit(&q("tag:receipt"), &f));
        assert!(hit(&q("content:total"), &f));
        assert!(hit(&q("contains:total"), &f));
        assert!(!hit(&q("content:missing"), &f));
        assert!(hit(&q("-content:missing"), &f));

        struct Counting(usize);
        impl Probe for Counting {
            fn tags(&mut self, _: &Path) -> Vec<String> {
                self.0 += 1;
                Vec::new()
            }
            fn contains(&mut self, _: &Path, _: &str) -> bool {
                self.0 += 1;
                true
            }
        }
        // The name test fails first, so the file is never read.
        let c = Candidate {
            path: &f.0,
            name: f.0.file_name().unwrap(),
            is_dir: false,
            is_symlink: false,
            size: 1,
            modified: Some(f.2),
        };
        let mut probe = Counting(0);
        assert!(!q("content:x zzz").matches(&c, &mut probe));
        assert_eq!(probe.0, 0);
        assert!(q("content:x").reads_content());
    }

    #[test]
    fn hidden_and_quoting_and_errors() {
        let dot = file("/p/.bashrc", 1, "2026-12-02T08:00:00Z");
        assert!(hit(&q("hidden:yes"), &dot));
        assert!(!hit(&q("hidden:no"), &dot));
        assert!(hit(&q("name:\".bash\""), &dot));
        assert!(Query::parse("\"unclosed", &now()).is_err());
        assert!(Query::parse("kind:spaceship", &now()).is_err());
        assert!(Query::parse("size:", &now()).is_err());
        // An unknown key is just part of a name.
        let colon = file("/p/a:b.txt", 1, "2026-12-02T08:00:00Z");
        assert!(hit(&q("a:b"), &colon));
        assert!(q("").is_empty());
        let _ = Duration::ZERO;
    }
}

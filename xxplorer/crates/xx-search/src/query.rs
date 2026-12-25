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
//! | `type:image`, `type:pdf` | a kind as above, or else an extension |
//! | `size:>1GB`, `size:<=500KB`, `size:1MB..5MB`, `size:large` | size compared (`B`, `KB`, `MB`, `GB`, `TB` are decimal, `KiB`… binary; no operator means at least); Explorer's buckets `empty`, `tiny`, `small`, `medium`, `large`, `huge`, `gigantic` |
//! | `modified:today`, `modified:2026-11`, `modified:<7d`, `modified:>2025-01-01` | modification time: `today`, `yesterday`, `this-week`, `last-week`, `this-month`, `last-month`, `this-year`, `last-year`; a date or month or year (that period); `<`/`>` with a date; `<7d` within the last 7 days, `>7d` older (`d`, `w`, `m`, `y`) |
//! | `path:photos` | the full path contains it |
//! | `in:Photos`, `in:~/Pictures` | it is somewhere below a folder of that name (case-insensitive), or below that folder |
//! | `tag:invoice` | the file has that tag (`user.xdg.tags`) |
//! | `content:"total due"` | the file's text contains it (case-insensitive) |
//! | `hidden:yes` / `hidden:no` | dot names |
//! | `comment:holiday`, `author:smith`, `camera:canon` | the Finder comment, the authors, the camera's make or model contain it (case-insensitive): Spotlight's on a Mac (MAC-X4); on Linux only `comment:`, from `user.xdg.comment` |

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, bail};
use globset::{GlobBuilder, GlobMatcher};
use jiff::{Span, Timestamp, Zoned, civil, tz::TimeZone};
use xx_core::names::{composed, matching};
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
    /// The name or the file's text contains this, lowercased: a word typed while searches look
    /// inside files too (S35).
    Text(String),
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
    /// A folder it is in, at any level, has this name, lowercased (V12).
    InNamed(String),
    /// It is below this folder (V12).
    Below(PathBuf),
    /// The file carries this tag (compared case-insensitively).
    Tag(String),
    /// The file's text contains this (case-insensitive).
    Content(String),
    Hidden(bool),
    /// Metadata contains this, lowercased (MAC-X4).
    Meta(Field, String),
}

/// Metadata a query can ask about (MAC-X4).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Field {
    /// Finder's comment, or `user.xdg.comment` on Linux.
    Comment,
    Author,
    /// The camera's make and model.
    Camera,
}

impl Field {
    /// Spotlight's attributes for it: the value is found in any of them.
    pub fn spotlight(self) -> &'static [&'static str] {
        match self {
            Field::Comment => &["kMDItemFinderComment"],
            Field::Author => &["kMDItemAuthors"],
            Field::Camera => &["kMDItemAcquisitionMake", "kMDItemAcquisitionModel"],
        }
    }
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
    /// The file's `field`, as text; none where it can't be read here.
    fn meta(&mut self, _path: &Path, _field: Field) -> Option<String> {
        None
    }
}

impl Query {
    /// Parse `text`, with relative dates measured from `now`.
    pub fn parse(text: &str, now: &Zoned) -> anyhow::Result<Self> {
        Self::parse_with(text, now, false)
    }

    /// [`parse`](Self::parse), with words typed alone looked for inside files too if `contents`.
    pub fn parse_with(text: &str, now: &Zoned, contents: bool) -> anyhow::Result<Self> {
        let mut terms = Vec::new();
        for token in tokens(text)? {
            terms.push(term(&token, now, contents)?);
        }
        Ok(Self { terms })
    }

    /// The folder that `in:` with a path names: the search can start there.
    pub fn below(&self) -> Option<&Path> {
        self.terms.iter().find_map(|term| match &term.test {
            Test::Below(folder) if !term.negated => Some(folder.as_path()),
            _ => None,
        })
    }

    /// Whether an index must know file contents to answer.
    pub fn asks_contents(&self) -> bool {
        (self.terms.iter()).any(|term| matches!(term.test, Test::Content(_) | Test::Text(_)))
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
        let costly = |test: &Test| {
            matches!(
                test,
                Test::Tag(_) | Test::Content(_) | Test::Text(_) | Test::Meta(..)
            )
        };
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
        let name = || matching(&c.name.to_string_lossy());
        match self {
            Test::Name(part) => name().contains(part.as_str()),
            Test::Text(part) => {
                name().contains(part.as_str())
                    || !c.is_dir && !c.is_symlink && probe.contains(c.path, part)
            }
            Test::Glob(glob) => match c.name.to_str() {
                Some(name) => glob.is_match(&*composed(name)),
                None => glob.is_match(c.name),
            },
            Test::Ext(list) => extension(c.name).is_some_and(|ext| list.contains(&ext)),
            Test::Kind(Kind::Folder) => c.is_dir,
            Test::Kind(Kind::File) => !c.is_dir,
            Test::Kind(Kind::Link) => c.is_symlink,
            Test::Kind(Kind::Class(class)) => {
                !c.is_dir && Class::of_file(c.name.as_encoded_bytes()) == *class
            }
            Test::Size { min, max } => !c.is_dir && (*min..=*max).contains(&c.size),
            Test::Modified { from, to } => c
                .modified
                .and_then(|time| Timestamp::try_from(time).ok())
                .is_some_and(|time| {
                    from.is_none_or(|from| time >= from) && to.is_none_or(|to| time < to)
                }),
            Test::Path(part) => matching(&c.path.to_string_lossy()).contains(part.as_str()),
            Test::InNamed(folder) => c.path.parent().is_some_and(|parent| {
                (parent.components()).any(|part| {
                    matches!(part, std::path::Component::Normal(name)
                        if matching(&name.to_string_lossy()) == *folder)
                })
            }),
            Test::Below(folder) => c.path != folder && c.path.starts_with(folder),
            Test::Tag(tag) => probe.tags(c.path).iter().any(|have| matching(have) == *tag),
            Test::Content(needle) => !c.is_dir && probe.contains(c.path, needle),
            Test::Hidden(hidden) => c.name.as_encoded_bytes().starts_with(b".") == *hidden,
            Test::Meta(field, part) => probe
                .meta(c.path, *field)
                .is_some_and(|value| matching(&value).contains(part.as_str())),
        }
    }
}

fn extension(name: &OsStr) -> Option<String> {
    let name = name.to_string_lossy();
    let (stem, ext) = name.rsplit_once('.')?;
    (!stem.is_empty() && !ext.is_empty()).then(|| ext.to_lowercase())
}

/// The value of the first `key:` term without `-` in `text`, for any of `keys` (MAC-X2: what a
/// token menu shows as picked). Quotes are gone from it.
pub fn token(text: &str, keys: &[&str]) -> Option<String> {
    tokens(text).ok()?.into_iter().find_map(|token| {
        let (key, value) = token.split_once(':')?;
        keys.iter()
            .any(|k| k.eq_ignore_ascii_case(key))
            .then(|| value.to_owned())
    })
}

/// `text` with every `key:` term without `-` for `keys` taken out, then `keys[0]:value` added
/// when `value` is given: what picking from a token menu (MAC-X2) types. So the menus and the
/// query language give the same results. Quotes go back round what has spaces.
pub fn with_token(text: &str, keys: &[&str], value: Option<&str>) -> String {
    let Ok(list) = tokens(text) else {
        // A missing quote: leave the text to say so.
        return text.to_owned();
    };
    let mut out: Vec<String> = list
        .into_iter()
        .filter(|token| {
            token
                .split_once(':')
                .is_none_or(|(key, _)| !keys.iter().any(|k| k.eq_ignore_ascii_case(key)))
        })
        .map(|token| requote(&token))
        .collect();
    if let (Some(key), Some(value)) = (keys.first(), value) {
        out.push(requote(&format!("{key}:{value}")));
    }
    out.join(" ")
}

/// A token as it would be typed: `key:"a b"`, `"a b"`, or as it is.
pub(crate) fn requote(token: &str) -> String {
    if !token.contains(char::is_whitespace) {
        return token.to_owned();
    }
    match token.split_once(':') {
        Some((key, value)) if is_key(key.trim_start_matches('-')) => format!("{key}:\"{value}\""),
        _ => match token.strip_prefix('-') {
            Some(rest) => format!("-\"{rest}\""),
            None => format!("\"{token}\""),
        },
    }
}

/// Split on spaces outside double quotes. `key:"a b"` stays one token, quotes removed.
pub(crate) fn tokens(text: &str) -> anyhow::Result<Vec<String>> {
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

fn term(token: &str, now: &Zoned, contents: bool) -> anyhow::Result<Term> {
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
        _ => match name_test(body)? {
            Test::Name(text) if contents => Test::Text(text),
            test => test,
        },
    };
    Ok(Term { negated, test })
}

const KEYS: [&str; 15] = [
    "name", "ext", "kind", "type", "size", "modified", "date", "path", "in", "tag", "content",
    "hidden", "comment", "author", "camera",
];

pub(crate) fn is_key(key: &str) -> bool {
    KEYS.contains(&key.to_lowercase().as_str()) || key.eq_ignore_ascii_case("contains")
}

fn name_test(text: &str) -> anyhow::Result<Test> {
    if text.contains(['*', '?', '[']) {
        let glob = GlobBuilder::new(&composed(text))
            .case_insensitive(true)
            .literal_separator(true)
            .build()
            .with_context(|| format!("“{text}” isn't a valid pattern"))?;
        Ok(Test::Glob(glob.compile_matcher()))
    } else {
        Ok(Test::Name(matching(text)))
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
        "kind" => Test::Kind(kind(value)?),
        // A kind, or an extension: `type:pdf`.
        "type" => match kind(value) {
            Ok(kind) => Test::Kind(kind),
            Err(_) => return filter("ext", value, now),
        },
        "size" => {
            let (min, max) = size(value)?;
            Test::Size { min, max }
        }
        "modified" | "date" => {
            let (from, to) = date(value, now)?;
            Test::Modified { from, to }
        }
        "path" => Test::Path(matching(value)),
        "in" => folder(value),
        "tag" => Test::Tag(matching(value)),
        "content" | "contains" => Test::Content(value.to_owned()),
        "comment" => Test::Meta(Field::Comment, matching(value)),
        "author" => Test::Meta(Field::Author, matching(value)),
        "camera" => Test::Meta(Field::Camera, matching(value)),
        "hidden" => Test::Hidden(match value.to_lowercase().as_str() {
            "yes" | "true" | "1" => true,
            "no" | "false" | "0" => false,
            _ => bail!("hidden: takes yes or no"),
        }),
        _ => unreachable!("is_key admitted {key}"),
    })
}

fn folder(value: &str) -> Test {
    let home = || std::env::home_dir().unwrap_or_else(|| "/".into());
    if value.starts_with('/') || std::path::Path::new(value).is_absolute() {
        Test::Below(value.into())
    } else if value == "~" {
        Test::Below(home())
    } else if let Some(rest) = value.strip_prefix("~/") {
        Test::Below(home().join(rest))
    } else {
        Test::InNamed(matching(value.trim_end_matches(std::path::is_separator)))
    }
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
    if let Some((from, to)) = value.split_once("..")
        && let (Some(from), Some(to)) = (bytes(from), bytes(to))
    {
        return Ok((from.min(to), from.max(to)));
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
        fn meta(&mut self, _: &Path, field: Field) -> Option<String> {
            (field == Field::Camera).then(|| "Canon EOS R5".into())
        }
    }

    #[test]
    fn token_menus_rewrite_their_terms() {
        let kinds = ["kind", "type"];
        assert_eq!(
            with_token("report", &kinds, Some("image")),
            "report kind:image"
        );
        assert_eq!(
            with_token(
                "type:video \"q3 report\" -kind:folder",
                &kinds,
                Some("image")
            ),
            "\"q3 report\" -kind:folder kind:image",
            "the menu's term replaces typed ones; a typed `-` term stays"
        );
        assert_eq!(with_token("report kind:image", &kinds, None), "report");
        assert_eq!(
            with_token("tag:\"to do\"", &["tag"], Some("big plans")),
            "tag:\"big plans\""
        );
        assert_eq!(token("report KIND:image", &kinds).as_deref(), Some("image"));
        assert_eq!(token("tag:\"to do\"", &["tag"]).as_deref(), Some("to do"));
        assert_eq!(token("report", &kinds), None);
        assert_eq!(with_token("\"open", &kinds, Some("image")), "\"open");
    }

    #[test]
    fn metadata_terms_read_the_field() {
        let f = file("/p/a.jpg", 1, "2026-01-01T00:00:00Z");
        assert!(hit(&q("camera:eos"), &f));
        assert!(hit(&q("CAMERA:\"eos r5\""), &f));
        assert!(!hit(&q("camera:nikon"), &f));
        assert!(!hit(&q("author:smith"), &f), "no author here");
        assert!(hit(&q("-comment:holiday"), &f));
        assert!(Query::parse("comment:", &now()).is_err());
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
    fn accents_match_however_they_are_written() {
        for stored in [
            "/p/caf\u{e9}/r\u{e9}sum\u{e9}.txt",
            "/p/cafe\u{301}/re\u{301}sume\u{301}.txt",
        ] {
            let f = file(stored, 10, "2026-11-30T12:00:00Z");
            for text in [
                "R\u{c9}SUM\u{c9}",
                "re\u{301}sume\u{301}",
                "*sum\u{e9}.t?t",
                "*sume\u{301}.t?t",
                "path:cafe\u{301}",
            ] {
                assert!(hit(&q(text), &f), "{text:?} in {stored:?}");
            }
            assert!(!hit(&q("resume"), &f));
        }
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
        assert!(hit(&q("in:photos/"), &f));
        assert!(!hit(&q("in:Phot"), &f), "a whole name");
        assert!(!hit(&q("in:a.txt"), &f), "not the file's own");
        assert!(hit(&q("in:/home/u"), &f));
        assert!(!hit(&q("in:/home/u/Photos/a.txt"), &f));
        assert!(!hit(&q("in:/home/u/Pho"), &f));
        assert!(!hit(&q("-in:/home/u/"), &f));
        assert_eq!(q("x in:/home/u").below(), Some(Path::new("/home/u")));
        assert_eq!(q("-in:/home/u").below(), None);
        #[cfg(windows)]
        {
            let f = file(r"C:\Users\u\a.txt", 1, "2026-12-02T08:00:00Z");
            assert!(hit(&q(r"in:C:\Users\u"), &f) && hit(&q(r"in:users\"), &f));
            assert!(!hit(&q(r"in:D:\Users"), &f));
        }
        let home = std::env::home_dir().unwrap();
        assert_eq!(q("in:~/a").below(), Some(&*home.join("a")));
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
        for (range, size, is_in) in [
            ("1KB..2KB", 1500, true),
            ("2KB..1KB", 2000, true),
            ("1KB..2KB", 2001, false),
        ] {
            let f = file("/p/a.txt", size, "2026-12-02T08:00:00Z");
            assert_eq!(
                hit(&q(&format!("size:{range}")), &f),
                is_in,
                "{range} {size}"
            );
        }
        assert!(Query::parse("size:1KB..", &now()).is_err());
        let pdf = file("/p/a.PDF", 1, "2026-12-02T08:00:00Z");
        assert!(hit(&q("type:pdf"), &pdf) && hit(&q("type:document"), &pdf));
        assert!(!hit(&q("type:image"), &pdf));
        // An unknown key is just part of a name.
        let colon = file("/p/a:b.txt", 1, "2026-12-02T08:00:00Z");
        assert!(hit(&q("a:b"), &colon));
        assert!(q("").is_empty());
        let _ = Duration::ZERO;
    }
}

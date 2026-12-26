//! Which files a backup takes and a restore writes (BAK-6).
//!
//! Patterns have gitignore syntax. A pattern that starts with `/` names an
//! absolute path, and any other pattern matches at every depth, also when it
//! has a `/` in it. `!` takes back an earlier pattern, `re:` starts a regular
//! expression on the whole path, and the last pattern that matches decides.
//! An excluded directory is not read, so nothing below it can be taken back.

use crate::job::{Error, JobPath, Result};
use crate::scan::{Entry, Filter, Kind};
use ignore::Match;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use regex::bytes::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

const CACHE_TAG: &str = "CACHEDIR.TAG";
const CACHE_SIGNATURE: &str = "Signature: 8a477f597d28d172789f06886806bc55";

/// Common junk that a backup plan can leave out by name.
pub const PRESETS: &[(&str, &[&str])] = &[
    (
        "caches",
        &[
            "**/.cache/*",
            "**/__pycache__",
            "**/.ccache",
            "**/.mypy_cache",
            "**/.pytest_cache",
            "**/.npm/_cacache",
            "**/.cargo/registry/cache",
            "**/.cargo/registry/src",
            "**/Library/Caches/*",
            "/var/cache/*",
            "/var/tmp/*",
            "/tmp/*",
        ],
    ),
    (
        "trash",
        &[
            "**/.local/share/Trash",
            "**/.Trash",
            "**/.Trash-*",
            "**/.Trashes",
            "**/lost+found",
        ],
    ),
    ("node_modules", &["**/node_modules"]),
];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Excludes {
    /// Patterns, after those from `files`.
    pub patterns: Vec<String>,
    /// The same without regard to case.
    pub ignore_case: Vec<String>,
    /// Files with a pattern per line. Empty lines and `#` lines are skipped.
    pub files: Vec<JobPath>,
    /// Names from [`PRESETS`].
    pub presets: Vec<String>,
    /// Leave out what is in a directory with a valid `CACHEDIR.TAG`.
    pub caches: bool,
    /// `NAME[:HEADER]`: leave out what is in a directory with this file, all
    /// but the file itself. With a header the file has to start with it.
    pub if_present: Vec<JobPath>,
    /// Leave out files with more bytes than this.
    pub larger_than: Option<u64>,
}

#[derive(Debug)]
enum Rules {
    Globs(Gitignore),
    Regex { regex: Regex, negated: bool },
}

#[derive(Debug, Default)]
pub struct Patterns(Vec<Rules>);

fn bad(pattern: &str, error: impl std::fmt::Display) -> Error {
    Error::invalid_request(format!("pattern {pattern:?}: {error}"))
}

impl Patterns {
    pub fn new<'a>(patterns: impl IntoIterator<Item = (&'a str, bool)>) -> Result<Self> {
        let mut rules = Vec::new();
        // Consecutive globs with the same treatment of case share a matcher.
        let mut globs: Option<(GitignoreBuilder, bool)> = None;
        let close = |globs: Option<(GitignoreBuilder, bool)>, rules: &mut Vec<Rules>| {
            if let Some((builder, _)) = globs {
                let built = builder.build().map_err(|error| bad("", error))?;
                rules.push(Rules::Globs(built));
            }
            Ok::<_, Error>(())
        };
        for (pattern, ignore_case) in patterns {
            let (negated, body) = match pattern.strip_prefix('!') {
                Some(rest) => (true, rest),
                None => (false, pattern),
            };
            if let Some(text) = body.strip_prefix("re:") {
                close(globs.take(), &mut rules)?;
                let regex = RegexBuilder::new(text)
                    .case_insensitive(ignore_case)
                    .build()
                    .map_err(|error| bad(pattern, error))?;
                rules.push(Rules::Regex { regex, negated });
                continue;
            }
            if body.trim_end_matches('/').is_empty() && body != "/" {
                return Err(bad(pattern, "it is empty"));
            }
            if globs.as_ref().is_some_and(|(_, case)| *case != ignore_case) {
                close(globs.take(), &mut rules)?;
            }
            let builder = match &mut globs {
                Some((builder, _)) => builder,
                None => {
                    let mut builder = GitignoreBuilder::new("/");
                    builder
                        .case_insensitive(ignore_case)
                        .map_err(|error| bad(pattern, error))?;
                    &mut globs.insert((builder, ignore_case)).0
                }
            };
            // Unlike git, a `/` inside a pattern does not tie it to the root.
            let line = if body.starts_with('/') || body.starts_with("**/") {
                pattern.to_owned()
            } else {
                format!("{}**/{body}", if negated { "!" } else { "" })
            };
            builder
                .add_line(None, &line)
                .map_err(|error| bad(pattern, error))?;
        }
        close(globs, &mut rules)?;
        Ok(Self(rules))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// What the last matching pattern says about this path alone: `Some(true)`
    /// if it matches, `Some(false)` if it is taken back.
    pub fn matched(&self, path: &Path, directory: bool) -> Option<bool> {
        self.0.iter().rev().find_map(|rules| match rules {
            Rules::Globs(globs) => match globs.matched(path, directory) {
                Match::Ignore(_) => Some(true),
                Match::Whitelist(_) => Some(false),
                Match::None => None,
            },
            Rules::Regex { regex, negated } => regex
                .is_match(path.as_os_str().as_bytes())
                .then_some(!negated),
        })
    }

    /// Whether the path or a directory above it matches.
    pub fn covers(&self, path: &Path, directory: bool) -> bool {
        let mut above: Vec<_> = path.ancestors().skip(1).collect();
        above.reverse();
        above
            .into_iter()
            .filter(|path| path.parent().is_some())
            .any(|path| self.matched(path, true) == Some(true))
            || self.matched(path, directory) == Some(true)
    }
}

#[derive(Debug)]
struct Marker {
    name: Vec<u8>,
    header: Vec<u8>,
}

impl Marker {
    fn parse(text: &Path) -> Result<Self> {
        let bytes = text.as_os_str().as_bytes();
        let mut halves = bytes.splitn(2, |&byte| byte == b':');
        let name = halves.next().unwrap_or_default().to_vec();
        if name.is_empty() || name.contains(&b'/') {
            return Err(Error::invalid_request(
                "an exclude marker is a file name without a slash",
            ));
        }
        Ok(Self {
            name,
            header: halves.next().unwrap_or_default().to_vec(),
        })
    }

    fn marks(&self, directory: &Path) -> bool {
        if self.header.is_empty() {
            return true;
        }
        let path = directory.join(std::ffi::OsStr::from_bytes(&self.name));
        let mut start = Vec::new();
        // Only a regular file has a header. Do not wait for a fifo.
        std::fs::metadata(&path).is_ok_and(|meta| meta.is_file())
            && File::open(path)
                .and_then(|file| file.take(self.header.len() as u64).read_to_end(&mut start))
                .is_ok()
            && start == self.header
    }
}

/// The filter that [`Excludes`] describes.
#[derive(Debug)]
pub struct Selection {
    patterns: Patterns,
    markers: Vec<Marker>,
    larger_than: Option<u64>,
}

/// A pattern, and whether case does not matter.
type Line = (String, bool);

impl Excludes {
    /// All patterns in their order, with the name of the preset they are from.
    fn lines(&self) -> Result<Vec<(Option<&str>, Line)>> {
        let mut lines = Vec::new();
        for name in &self.presets {
            let (_, patterns) = PRESETS
                .iter()
                .find(|(preset, _)| preset == name)
                .ok_or_else(|| bad(name, "there is no such preset"))?;
            let patterns = patterns.iter();
            lines.extend(patterns.map(|&line| (Some(name.as_str()), (line.to_owned(), false))));
        }
        for file in &self.files {
            let text = std::fs::read(&file.0).map_err(|error| Error::io(error, "read", &file.0))?;
            let text = String::from_utf8(text)
                .map_err(|_| Error::invalid_request("an exclude file has to be UTF-8"))?;
            lines.extend(
                text.lines()
                    .map(|line| line.trim_end_matches('\r'))
                    .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
                    .map(|line| (None, (line.to_owned(), false))),
            );
        }
        let own = self.patterns.iter().map(|line| (line.clone(), false));
        let own = own.chain(self.ignore_case.iter().map(|line| (line.clone(), true)));
        lines.extend(own.map(|line| (None, line)));
        Ok(lines)
    }

    /// Each pattern by itself, with the name that the user knows it by.
    pub(crate) fn rules(&self) -> Result<Vec<(String, Patterns)>> {
        let lines = self.lines()?.into_iter();
        lines
            .map(|(preset, (line, case))| {
                let rule = Patterns::new([(line.as_str(), case)])?;
                Ok((preset.map_or_else(|| line.clone(), str::to_owned), rule))
            })
            .collect()
    }
}

impl Selection {
    pub fn new(excludes: &Excludes) -> Result<Self> {
        let lines = excludes.lines()?;
        let mut markers = excludes
            .if_present
            .iter()
            .map(|marker| Marker::parse(&marker.0))
            .collect::<Result<Vec<_>>>()?;
        if excludes.caches {
            markers.push(Marker {
                name: CACHE_TAG.into(),
                header: CACHE_SIGNATURE.into(),
            });
        }
        Ok(Self {
            patterns: Patterns::new(lines.iter().map(|(_, (line, case))| (line.as_str(), *case)))?,
            markers,
            larger_than: excludes.larger_than,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty() && self.markers.is_empty() && self.larger_than.is_none()
    }
}

impl Selection {
    /// Whether a directory is left out, by itself or with one above it.
    pub fn covers(&self, directory: &Path) -> bool {
        self.patterns.covers(directory, true)
    }

    /// The same for something that is already in a snapshot. `size` is that of
    /// a file. Markers do not count.
    pub fn leaves_out(&self, path: &Path, directory: bool, size: Option<u64>) -> bool {
        self.patterns.covers(path, directory)
            || self
                .larger_than
                .is_some_and(|max| size.is_some_and(|size| size > max))
    }
}

impl Filter for Selection {
    fn names(&self, directory: &Path, names: &mut Vec<OsString>) {
        for marker in &self.markers {
            let name = OsStr::from_bytes(&marker.name);
            if names.iter().any(|there| there == name) && marker.marks(directory) {
                names.retain(|there| there == name);
                return;
            }
        }
    }

    fn keep(&self, entry: &Entry) -> bool {
        let directory = entry.kind == Kind::Directory;
        self.patterns.matched(&entry.path, directory) != Some(true)
            && !(entry.kind == Kind::File
                && self.larger_than.is_some_and(|max| entry.stamp.size > max))
    }
}

/// Read source paths from a list: one per line with wildcards and `#`
/// comments, or with `raw` separated by NUL and taken as they are.
pub fn files_from(mut list: impl Read, raw: bool) -> Result<Vec<PathBuf>> {
    let mut bytes = Vec::new();
    list.read_to_end(&mut bytes)?;
    let mut paths = Vec::new();
    let separator = if raw { 0 } else { b'\n' };
    for line in bytes.split(|&byte| byte == separator) {
        let line = match line {
            [rest @ .., b'\r'] if !raw => rest,
            line => line,
        };
        if line.is_empty() || (!raw && (line.starts_with(b"#") || line.trim_ascii().is_empty())) {
            continue;
        }
        let literal = PathBuf::from(OsString::from_vec(line.to_vec()));
        let pattern = str::from_utf8(line)
            .ok()
            .filter(|line| !raw && line.contains(['*', '?', '[']));
        // A file can have these characters in its name.
        let Some(pattern) = pattern.filter(|_| literal.symlink_metadata().is_err()) else {
            paths.push(literal);
            continue;
        };
        let found = glob::glob(pattern).map_err(|error| bad(pattern, error))?;
        let before = paths.len();
        for path in found {
            paths.push(path.map_err(io::Error::from)?);
        }
        if paths.len() == before {
            return Err(bad(pattern, "nothing matches"));
        }
    }
    Ok(paths)
}

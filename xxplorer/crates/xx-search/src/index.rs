//! Desktop index backends (plan §6.8, M8): Baloo and plocate answer a search from their index
//! instead of a walk. Neither is trusted on its own: every path they return is kept only if it is
//! below the search folder, still exists (`lstat`), and matches the whole query, so an index can
//! only miss files, never show wrong ones. A search uses an index only when the index covers the
//! folder and the query gives it something to look up; otherwise it walks.
//!
//! - **Baloo** is live (inotify), indexes words: it matches the start of words in names, tags,
//!   and contents when content indexing is on. Its configured folders, exclusions and hidden-file
//!   rule decide what it covers.
//! - **plocate** holds every path `updatedb` saw at its last run (a daily timer by default), so
//!   new files are missing and deleted ones are dropped by the `lstat`. It matches substrings of
//!   whole paths; `/etc/updatedb.conf` says what it skips. Names only: no tags or contents.
//! - **Spotlight** (macOS, MAC-X1) is live and matches the start of words in names, contents,
//!   tags and metadata. It is asked through its API, which sends the first results within about
//!   150 ms. It answers only for a folder it has in its index: not hidden folders,
//!   `~/Library/Caches`, volumes with indexing off or network shares, which are walked. Folders
//!   excluded below an indexed one (Spotlight's Privacy list) are missed; Search Live walks.
//! - **Windows Search** (WIN-Q02) is live. Asked for parts of names, it finds what a walk does. It
//!   reads the contents only of the types it has a reader for, so unless it was chosen a search in
//!   contents walks. It covers the folders in Windows' Indexing Options, by default the home folder
//!   without `AppData`; those left out below a covered one are missed.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use xx_core::config::SearchIndex;

use crate::engine::{FileProbe, Hit, Options, Stats};
use crate::query::{Candidate, Query, Test};

/// An index a search can use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Baloo,
    Plocate,
    Spotlight,
    Windows,
}

impl Backend {
    /// How the status bar names it.
    pub fn label(self) -> &'static str {
        match self {
            Backend::Baloo => "Baloo",
            Backend::Plocate => "plocate",
            Backend::Spotlight => "Spotlight",
            Backend::Windows => "Windows Search",
        }
    }

    pub fn token(self) -> &'static str {
        match self {
            Backend::Baloo => "baloo",
            Backend::Plocate => "plocate",
            Backend::Spotlight => "spotlight",
            Backend::Windows => "windows",
        }
    }
}

/// Baloo as configured in `baloofilerc`, when it is on and has an index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Baloo {
    pub program: PathBuf,
    /// Indexed folders (`folders`, default home).
    pub folders: Vec<PathBuf>,
    /// Never indexed (`exclude folders`).
    pub excluded: Vec<PathBuf>,
    /// File contents are indexed (`only basic indexing` is off).
    pub contents: bool,
    /// Dot files and folders are indexed (`index hidden folders`).
    pub hidden: bool,
}

/// plocate's database and what `updatedb` leaves out of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plocate {
    pub program: PathBuf,
    pub database: PathBuf,
    /// When `updatedb` last wrote the database.
    pub updated: Option<SystemTime>,
    pub prune: Prune,
}

/// `/etc/updatedb.conf`: paths, names and filesystem types `updatedb` doesn't enter.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Prune {
    pub paths: Vec<PathBuf>,
    pub names: Vec<OsString>,
    /// Lowercase.
    pub filesystems: Vec<String>,
}

/// How Windows' own index stands (WIN-Q02), when it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowsSearch {
    Ready,
    /// It doesn't know everything yet; about so many items are waiting.
    Building(u64),
    /// Windows holds it back, as on battery.
    Paused,
}

impl WindowsSearch {
    /// How it stands on this machine. `None`: it is turned off, as on any other system.
    pub fn detect() -> Option<Self> {
        #[cfg(windows)]
        {
            use xx_winapi::search_index::{State, state};
            match state() {
                State::Off => None,
                State::Ready => Some(Self::Ready),
                State::Building(waiting) => Some(Self::Building(waiting)),
                State::Paused => Some(Self::Paused),
            }
        }
        #[cfg(not(windows))]
        None
    }

    /// What it may miss now, for people.
    pub fn note(self) -> Option<String> {
        match self {
            Self::Ready => None,
            Self::Building(0) => Some("Windows still builds it".into()),
            Self::Building(waiting) => Some(format!("Windows still indexes {waiting} items")),
            Self::Paused => Some("Windows has paused indexing".into()),
        }
    }
}

/// The indexes on this machine.
#[derive(Clone, Debug, Default)]
pub struct Indexes {
    pub baloo: Option<Baloo>,
    pub plocate: Option<Plocate>,
    /// Spotlight can be asked (macOS).
    pub spotlight: bool,
    /// Windows' own index, when it runs.
    pub windows: Option<WindowsSearch>,
}

impl Indexes {
    /// Look for Baloo and plocate: their programs on `PATH`, Baloo's settings and index in the
    /// XDG folders, plocate's database and `updatedb.conf`. Reads a few small files.
    pub fn detect() -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let xdg = |var: &str, fallback: &str| {
            std::env::var_os(var)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .unwrap_or_else(|| home.join(fallback))
        };
        let baloo = program("baloosearch6")
            .or_else(|| program("baloosearch"))
            .and_then(|program| {
                if !xdg("XDG_DATA_HOME", ".local/share")
                    .join("baloo/index")
                    .is_file()
                {
                    return None;
                }
                let rc = std::fs::read(xdg("XDG_CONFIG_HOME", ".config").join("baloofilerc"))
                    .unwrap_or_default();
                Baloo::parse(&rc, &home, program)
            });
        let plocate = program("plocate").and_then(|program| {
            let database = PathBuf::from("/var/lib/plocate/plocate.db");
            let updated = std::fs::metadata(&database).ok()?.modified().ok();
            let prune = std::fs::read("/etc/updatedb.conf")
                .map(|text| Prune::parse(&text))
                .unwrap_or_default();
            Some(Plocate {
                program,
                database,
                updated,
                prune,
            })
        });
        Self {
            baloo,
            plocate,
            spotlight: cfg!(target_os = "macos"),
            windows: WindowsSearch::detect(),
        }
    }
}

/// A name or path as an index stores it: bytes, which are text on Windows.
fn native(bytes: Vec<u8>) -> OsString {
    #[cfg(unix)]
    {
        std::os::unix::ffi::OsStringExt::from_vec(bytes)
    }
    #[cfg(not(unix))]
    {
        String::from_utf8_lossy(&bytes).into_owned().into()
    }
}

/// `name` found on `PATH`.
fn program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| {
            std::fs::metadata(candidate).is_ok_and(|meta| {
                #[cfg(unix)]
                if std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111 == 0 {
                    return false;
                }
                meta.is_file()
            })
        })
}

impl Baloo {
    /// Read `baloofilerc` (KConfig INI). `None` when indexing is turned off.
    pub fn parse(text: &[u8], home: &Path, program: PathBuf) -> Option<Self> {
        let text = String::from_utf8_lossy(text);
        let mut section = "";
        let mut enabled = true;
        let mut folders = None;
        let mut excluded = Vec::new();
        let mut contents = true;
        let mut hidden = false;
        for line in text.lines() {
            let line = line.trim();
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                section = name;
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            // `folders[$e]`: the `[$e]` asks for `$HOME`-style expansion.
            let key = key.trim().split('[').next().unwrap_or_default().trim();
            let value = value.trim();
            let yes = value.eq_ignore_ascii_case("true");
            match (section, key) {
                ("Basic Settings", "Indexing-Enabled") => enabled = yes,
                ("General", "folders") => folders = Some(kconfig_paths(value, home)),
                ("General", "exclude folders") => excluded = kconfig_paths(value, home),
                ("General", "only basic indexing") => contents = !yes,
                ("General", "index hidden folders") => hidden = yes,
                _ => {}
            }
        }
        enabled.then(|| Self {
            program,
            folders: folders.unwrap_or_else(|| vec![home.to_owned()]),
            excluded,
            contents,
            hidden,
        })
    }

    /// Why Baloo can't answer for the folder `root` (a real path), if it can't.
    pub fn skips(&self, root: &Path) -> Option<String> {
        let indexed = self.folders.iter().any(|folder| root.starts_with(folder));
        if !indexed {
            return Some(format!("Baloo doesn't index {}", root.display()));
        }
        if let Some(excluded) = self
            .excluded
            .iter()
            .filter(|ex| root.starts_with(ex))
            // A folder listed inside an excluded one is indexed again.
            .find(|ex| {
                !self
                    .folders
                    .iter()
                    .any(|f| f.starts_with(ex) && f != *ex && root.starts_with(f))
            })
        {
            return Some(format!("Baloo excludes {}", excluded.display()));
        }
        None
    }
}

/// A KConfig list: comma-separated, `\,` for a comma, `$HOME` and `~` expanded.
fn kconfig_paths(value: &str, home: &Path) -> Vec<PathBuf> {
    let mut items = Vec::new();
    let mut current = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => current.extend(chars.next()),
            ',' => items.push(std::mem::take(&mut current)),
            c => current.push(c),
        }
    }
    items.push(current);
    items
        .into_iter()
        .map(|item| item.trim().to_owned())
        .filter(|item| !item.is_empty())
        .map(|item| {
            let home_text = home.as_os_str();
            let mut bytes = Vec::new();
            let rest = if let Some(rest) = item.strip_prefix("$HOME") {
                bytes.extend_from_slice(home_text.as_encoded_bytes());
                rest
            } else if let Some(rest) = item.strip_prefix('~') {
                bytes.extend_from_slice(home_text.as_encoded_bytes());
                rest
            } else {
                item.as_str()
            };
            bytes.extend_from_slice(rest.as_bytes());
            normalise(PathBuf::from(native(bytes)))
        })
        .collect()
}

/// Drop a trailing slash and `.` parts, so `starts_with` compares folders.
fn normalise(path: PathBuf) -> PathBuf {
    path.components().collect()
}

impl Prune {
    /// Read `updatedb.conf`: `NAME = "a b c"` lines.
    pub fn parse(text: &[u8]) -> Self {
        let mut prune = Prune::default();
        for line in text.split(|&b| b == b'\n') {
            let line = line.trim_ascii();
            if line.starts_with(b"#") {
                continue;
            }
            let Some(eq) = line.iter().position(|&b| b == b'=') else {
                continue;
            };
            let key = line[..eq].trim_ascii();
            let value = line[eq + 1..].trim_ascii();
            let value = value
                .strip_prefix(b"\"")
                .and_then(|v| v.strip_suffix(b"\""))
                .unwrap_or(value);
            let words = value
                .split(|b| b.is_ascii_whitespace())
                .filter(|word| !word.is_empty());
            match key {
                b"PRUNEPATHS" => {
                    prune.paths = words
                        .map(|w| normalise(PathBuf::from(native(w.to_vec()))))
                        .collect()
                }
                b"PRUNENAMES" => prune.names = words.map(|w| native(w.to_vec())).collect(),
                b"PRUNEFS" => {
                    prune.filesystems = words
                        .map(|w| String::from_utf8_lossy(w).to_lowercase())
                        .collect()
                }
                _ => {}
            }
        }
        prune
    }

    /// Why `updatedb` leaves the folder `root` (a real path) on a `fstype` filesystem out of the
    /// database, if it does.
    pub fn skips(&self, root: &Path, fstype: Option<&str>) -> Option<String> {
        if let Some(path) = self.paths.iter().find(|path| root.starts_with(path)) {
            return Some(format!("updatedb skips {}", path.display()));
        }
        if let Some(name) = root
            .components()
            .map(|part| part.as_os_str())
            .find(|part| self.names.iter().any(|name| name == part))
        {
            return Some(format!(
                "updatedb skips folders named {}",
                name.to_string_lossy()
            ));
        }
        if let Some(fstype) = fstype
            && self
                .filesystems
                .iter()
                .any(|fs| *fs == fstype.to_lowercase())
        {
            return Some(format!("updatedb skips {fstype} filesystems"));
        }
        None
    }
}

/// How one search will run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Walk the folder. With the setting on one index, why that index couldn't answer.
    Walk {
        why: Option<String>,
    },
    Index(IndexRun),
}

/// An index lookup: the program, its arguments, and how to read its output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexRun {
    pub backend: Backend,
    pub program: PathBuf,
    pub args: Vec<OsString>,
    /// When the index was last brought up to date; `None` for a live index (Baloo).
    pub updated: Option<SystemTime>,
    /// What the index may miss now, for people.
    pub note: Option<String>,
    /// The search folder with links resolved, as the index stores it.
    pub real_root: PathBuf,
}

/// What [`choose`] needs to know about the folder besides its path.
pub struct Folder<'a> {
    /// The folder as the user sees it.
    pub root: &'a Path,
    /// The same with links resolved.
    pub real_root: &'a Path,
    /// Its filesystem type (`ext4`, `zfs`, `nfs4`…).
    pub fstype: Option<&'a str>,
    /// The user's home folder.
    pub home: &'a Path,
    /// Spotlight has the folder in its index (macOS).
    pub spotlight: bool,
    /// Windows' index covers the folder.
    pub windows: bool,
}

/// [`choose`] for the folder `root` on this machine: its real path, filesystem type and the
/// user's home are looked up here. A folder that can't be resolved walks.
pub fn plan(
    setting: SearchIndex,
    root: &Path,
    query: &Query,
    options: &Options,
    indexes: &Indexes,
) -> Plan {
    if setting == SearchIndex::Walk {
        return Plan::Walk { why: None };
    }
    if options.archives.is_some() && query.suits_archives() {
        // Not worth a word unless that index was asked for.
        let why = "indexes don't know what is in archives".to_owned();
        return Plan::Walk {
            why: (setting != SearchIndex::Auto).then_some(why),
        };
    }
    let Ok(real_root) = xx_core::paths::canonicalize(root) else {
        return Plan::Walk { why: None };
    };
    #[cfg(not(unix))]
    let fstype: Option<String> = None;
    #[cfg(unix)]
    let fstype = {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(&real_root).ok().and_then(|meta| {
            xx_du::mounts::MountTable::current()
                .get(meta.dev())
                .map(|mount| mount.fstype.clone())
        })
    };
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    #[cfg(target_os = "macos")]
    // The root of the disk stands for every volume Spotlight indexes (Finder's This Mac).
    let spotlight = indexes.spotlight
        && matches!(setting, SearchIndex::Auto | SearchIndex::Spotlight)
        && (real_root == Path::new("/") || xx_sys::spotlight::knows(&real_root));
    #[cfg(not(target_os = "macos"))]
    let spotlight = false;
    #[cfg(windows)]
    let windows = indexes.windows.is_some()
        && matches!(setting, SearchIndex::Auto | SearchIndex::Windows)
        && xx_winapi::search_index::covers(&real_root).unwrap_or(false);
    #[cfg(not(windows))]
    let windows = false;
    let folder = Folder {
        root,
        real_root: &real_root,
        fstype: fstype.as_deref(),
        home: &home,
        spotlight,
        windows,
    };
    choose(setting, &folder, query, options, indexes)
}

/// Decide how to search `folder` for `query`. `Auto` uses Spotlight, Baloo or Windows Search where
/// it indexes the folder (all are live), and plocate only for searches of the home folder or above (it can
/// be a day old, and a smaller folder walks quickly). Choosing one index uses it wherever it can
/// answer.
pub fn choose(
    setting: SearchIndex,
    folder: &Folder,
    query: &Query,
    options: &Options,
    indexes: &Indexes,
) -> Plan {
    let baloo = || -> Result<IndexRun, String> {
        let baloo = indexes
            .baloo
            .as_ref()
            .ok_or("Baloo isn't indexing (it is off, or not installed)")?;
        if let Some(why) = baloo.skips(folder.real_root) {
            return Err(why);
        }
        if options.hidden && !baloo.hidden {
            return Err("Baloo doesn't index hidden files".into());
        }
        if query.asks_contents() && !baloo.contents {
            return Err("Baloo doesn't index file contents".into());
        }
        let words = baloo_query(query).ok_or("Baloo can't look up this query")?;
        let mut args: Vec<OsString> = vec!["-d".into(), folder.real_root.into()];
        args.push(words.into());
        Ok(IndexRun {
            backend: Backend::Baloo,
            program: baloo.program.clone(),
            args,
            updated: None,
            note: None,
            real_root: folder.real_root.to_owned(),
        })
    };
    let plocate = || -> Result<IndexRun, String> {
        let plocate = indexes
            .plocate
            .as_ref()
            .ok_or("plocate isn't installed, or has no database")?;
        if query.terms.iter().any(|term| {
            matches!(term.test, Test::Content(_) | Test::Text(_))
                || matches!(term.test, Test::Tag(_)) && !term.negated
        }) {
            return Err("plocate only knows names".into());
        }
        if let Some(why) = plocate.prune.skips(folder.real_root, folder.fstype) {
            return Err(why);
        }
        let mut patterns = plocate_patterns(query);
        if patterns.is_empty() {
            return Err("plocate needs part of a name to look up".into());
        }
        let root_bytes = folder.real_root.as_os_str().as_encoded_bytes();
        if root_bytes != b"/" && !root_bytes.iter().any(|b| b"*?[]\\".contains(b)) {
            let mut root = root_bytes.to_vec();
            root.push(b'/');
            patterns.insert(0, native(root));
        }
        let mut args: Vec<OsString> = vec!["-0".into(), "-i".into(), "--".into()];
        args.extend(patterns);
        Ok(IndexRun {
            backend: Backend::Plocate,
            program: plocate.program.clone(),
            args,
            updated: plocate.updated,
            note: None,
            real_root: folder.real_root.to_owned(),
        })
    };
    let spotlight = || -> Result<IndexRun, String> {
        if !indexes.spotlight {
            return Err("Spotlight is only on a Mac".into());
        }
        if !folder.spotlight {
            return Err("Spotlight doesn't index this folder".into());
        }
        if options.hidden {
            return Err("Spotlight doesn't find every hidden file".into());
        }
        if query
            .terms
            .iter()
            .any(|term| term.negated && left_to_index(&term.test))
        {
            return Err("Spotlight can't leave out contents or metadata".into());
        }
        let words = spotlight_query(query).ok_or("Spotlight can't look up this query")?;
        Ok(IndexRun {
            backend: Backend::Spotlight,
            program: "/usr/bin/mdfind".into(),
            args: vec![words.into()],
            updated: None,
            note: None,
            real_root: folder.real_root.to_owned(),
        })
    };
    let windows = || -> Result<(IndexRun, WindowsSearch), String> {
        let state = indexes.windows.ok_or("Windows Search is turned off")?;
        if !folder.windows {
            return Err("Windows Search doesn't index this folder".into());
        }
        if options.hidden {
            return Err("Windows Search doesn't find every hidden file".into());
        }
        if (query.terms.iter()).any(|term| term.negated && left_to_index(&term.test)) {
            return Err("Windows Search can't leave out contents or metadata".into());
        }
        let conditions = windows_query(query).ok_or("Windows Search can't look up this query")?;
        Ok((
            IndexRun {
                backend: Backend::Windows,
                program: PathBuf::new(),
                args: vec![conditions.into()],
                updated: None,
                note: state.note(),
                real_root: folder.real_root.to_owned(),
            },
            state,
        ))
    };
    match setting {
        SearchIndex::Walk => Plan::Walk { why: None },
        SearchIndex::Windows => windows().map_or_else(
            |why| Plan::Walk { why: Some(why) },
            |(run, _)| Plan::Index(run),
        ),
        SearchIndex::Spotlight => {
            spotlight().map_or_else(|why| Plan::Walk { why: Some(why) }, Plan::Index)
        }
        SearchIndex::Baloo => baloo().map_or_else(|why| Plan::Walk { why: Some(why) }, Plan::Index),
        SearchIndex::Plocate => {
            plocate().map_or_else(|why| Plan::Walk { why: Some(why) }, Plan::Index)
        }
        SearchIndex::Auto => {
            if let Ok(run) = spotlight() {
                return Plan::Index(run);
            }
            if let Ok(run) = baloo() {
                return Plan::Index(run);
            }
            if let Ok((run, WindowsSearch::Ready)) = windows()
                && !query.reads_content()
            {
                return Plan::Index(run);
            }
            let whole_home =
                folder.home.starts_with(folder.root) || folder.home.starts_with(folder.real_root);
            match plocate() {
                Ok(run) if whole_home => Plan::Index(run),
                _ => Plan::Walk { why: None },
            }
        }
    }
}

/// Substrings every matching path must hold, for plocate (which ANDs its patterns): names,
/// the literal parts of globs, a single extension, `path:` parts. Patterns that plocate would
/// read as globs are left out.
pub fn plocate_patterns(query: &Query) -> Vec<OsString> {
    let mut out: Vec<String> = Vec::new();
    for term in query.terms.iter().filter(|term| !term.negated) {
        match &term.test {
            Test::Name(text) | Test::Path(text) | Test::InNamed(text) => out.push(text.clone()),
            Test::Glob(glob) => out.extend(literal_runs(glob.glob().glob())),
            Test::Ext(list) if list.len() == 1 => out.push(format!(".{}", list[0])),
            _ => {}
        }
    }
    out.retain(|p| !p.is_empty() && !p.contains(['*', '?', '[', ']', '\\']));
    out.sort();
    out.dedup();
    out.into_iter().map(OsString::from).collect()
}

/// The literal stretches of a glob: `IMG_????.jpg` → `IMG_`, `.jpg`.
fn literal_runs(glob: &str) -> Vec<String> {
    let mut runs = Vec::new();
    let mut current = String::new();
    let mut depth = 0; // inside `[…]` or `{…}`
    for c in glob.chars() {
        match c {
            '[' | '{' => {
                depth += 1;
                runs.push(std::mem::take(&mut current));
            }
            ']' | '}' if depth > 0 => depth -= 1,
            '*' | '?' | '\\' if depth == 0 => runs.push(std::mem::take(&mut current)),
            c if depth == 0 => current.push(c),
            _ => {}
        }
    }
    runs.push(current);
    runs.retain(|run| !run.is_empty());
    runs
}

/// The query in Baloo's language, from the terms it can look up: words of names and of globs
/// (at word starts, as Baloo matches word prefixes), extensions, tags and content words. `None`
/// when no term gives it anything.
pub fn baloo_query(query: &Query) -> Option<String> {
    let mut parts = Vec::new();
    for term in query.terms.iter().filter(|term| !term.negated) {
        match &term.test {
            Test::Name(text) => parts.extend(words(text).map(|w| format!("filename:{w}"))),
            Test::Glob(glob) => parts.extend(
                glob_words(glob.glob().glob())
                    .into_iter()
                    .map(|w| format!("filename:{w}")),
            ),
            Test::Ext(list) => {
                let exts: Vec<String> = list
                    .iter()
                    .filter(|ext| {
                        words(ext).count() == 1 && words(ext).next() == Some(ext.as_str())
                    })
                    .map(|ext| format!("filename:{ext}"))
                    .collect();
                // Every extension must be expressible, or the OR would drop some.
                if exts.len() == list.len() {
                    match exts.len() {
                        0 => {}
                        1 => parts.extend(exts),
                        _ => parts.push(format!("({})", exts.join(" OR "))),
                    }
                }
            }
            Test::Tag(tag) => {
                let tag: String = tag.chars().filter(|c| *c != '"').collect();
                if !tag.trim().is_empty() {
                    parts.push(format!("tag:\"{tag}\""));
                }
            }
            Test::Content(text) | Test::Text(text) => {
                parts.extend(words(text).map(str::to_owned));
            }
            _ => {}
        }
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// The query in Spotlight's language (MAC-X1), from the terms it can look up, all of which must
/// hold: words of names and globs at word starts, as Finder searches (fast; `report` finds
/// `Q3 report.pdf` but not `myreport.pdf`), extensions, kinds, sizes, dates, tags, words of
/// contents and metadata. Terms with `-` are left to the check of every result. `None` when no
/// term gives it anything.
pub fn spotlight_query(query: &Query) -> Option<String> {
    use crate::query::Kind;
    use xx_du::classes::Class;
    let word = |attribute: &str, word: &str| format!("{attribute} == \"{word}*\"cdw");
    let mut parts: Vec<String> = Vec::new();
    for term in query.terms.iter().filter(|term| !term.negated) {
        match &term.test {
            Test::Name(text) => parts.extend(words(text).map(|w| word("kMDItemFSName", w))),
            Test::Glob(glob) => parts.extend(
                glob_words(glob.glob().glob())
                    .iter()
                    .map(|w| word("kMDItemFSName", w)),
            ),
            Test::Ext(list) => {
                let exts: Vec<String> = list
                    .iter()
                    .filter(|ext| {
                        words(ext).count() == 1 && words(ext).next() == Some(ext.as_str())
                    })
                    .map(|ext| format!("kMDItemFSName == \"{ext}\"cdw"))
                    .collect();
                if !exts.is_empty() && exts.len() == list.len() {
                    parts.push(exts.join(" || "));
                }
            }
            Test::Kind(kind) => {
                let tree = |uti: &str| format!("kMDItemContentTypeTree == \"{uti}\"");
                match kind {
                    Kind::Folder => parts.push("kMDItemContentType == \"public.folder\"".into()),
                    Kind::Class(Class::Image) => parts.push(tree("public.image")),
                    Kind::Class(Class::Video) => parts.push(tree("public.movie")),
                    Kind::Class(Class::Audio) => parts.push(tree("public.audio")),
                    Kind::Class(Class::Archive) => parts.push(tree("public.archive")),
                    Kind::Class(Class::DiskImage) => parts.push(tree("public.disk-image")),
                    // Our classes go by extension; Spotlight's types don't map onto these.
                    _ => {}
                }
            }
            Test::Size { min, max } => {
                if *min > 0 {
                    parts.push(format!("kMDItemFSSize >= {min}"));
                }
                if *max < u64::MAX {
                    parts.push(format!("kMDItemFSSize <= {max}"));
                }
            }
            Test::Modified { from, to } => {
                let at = |time: &jiff::Timestamp| {
                    format!("$time.iso({})", time.strftime("%Y-%m-%dT%H:%M:%SZ"))
                };
                if let Some(from) = from {
                    parts.push(format!("kMDItemFSContentChangeDate >= {}", at(from)));
                }
                if let Some(to) = to {
                    parts.push(format!("kMDItemFSContentChangeDate < {}", at(to)));
                }
            }
            Test::Tag(tag) => {
                if !tag.trim().is_empty() {
                    parts.push(format!(
                        "kMDItemUserTags == {}cd",
                        spotlight_text(tag, false)
                    ));
                }
            }
            Test::Content(text) => {
                parts.extend(words(text).map(|w| word("kMDItemTextContent", w)));
            }
            Test::Text(text) => parts.extend(words(text).map(|w| {
                let (name, contents) = ("kMDItemFSName", "kMDItemTextContent");
                format!("{} || {}", word(name, w), word(contents, w))
            })),
            Test::Meta(field, text) => {
                if !text.trim().is_empty() {
                    let value = spotlight_text(text, true);
                    let any: Vec<String> = (field.spotlight().iter())
                        .map(|attribute| format!("{attribute} == {value}cd"))
                        .collect();
                    parts.push(any.join(" || "));
                }
            }
            Test::Path(_) | Test::InNamed(_) | Test::Below(_) | Test::Hidden(_) => {}
        }
    }
    (!parts.is_empty()).then(|| {
        let parts: Vec<String> = parts.into_iter().map(|part| format!("({part})")).collect();
        parts.join(" && ")
    })
}

/// Conditions in Windows Search's SQL that everything `query` finds meets, joined with `AND`: parts
/// of names, extensions, folders, sizes, dates and words of contents. Terms with `-` are left to the
/// check of every result. `None` when no term gives it anything, or it can't look one up.
pub fn windows_query(query: &Query) -> Option<String> {
    use crate::query::Kind;
    /// `System.FileName` holds `text`, which case doesn't matter to.
    fn named(text: &str, end: &str) -> String {
        let mut pattern = String::new();
        for c in text.chars() {
            match c {
                '%' | '_' | '[' => pattern.extend(['[', c, ']']),
                '\'' => pattern.push_str("''"),
                c => pattern.push(c),
            }
        }
        format!("System.FileName LIKE '%{pattern}{end}'")
    }
    let holds = |word: &str| format!("CONTAINS(System.Search.Contents, '\"{word}*\"')");
    let mut parts: Vec<String> = Vec::new();
    for term in query.terms.iter().filter(|term| !term.negated) {
        match &term.test {
            Test::Name(text) if !text.is_empty() => parts.push(named(text, "%")),
            Test::Glob(glob) => {
                let runs = literal_runs(glob.glob().glob());
                parts.extend(runs.iter().map(|run| named(run, "%")));
            }
            Test::Ext(list) if !list.is_empty() => {
                let any: Vec<String> = (list.iter())
                    .map(|ext| named(&format!(".{ext}"), ""))
                    .collect();
                parts.push(any.join(" OR "));
            }
            Test::Kind(Kind::Folder) => parts.push("System.ItemType = 'Directory'".into()),
            Test::Size { min, max } => {
                if *min > 0 {
                    parts.push(format!("System.Size >= {min}"));
                }
                if *max < u64::MAX {
                    parts.push(format!("System.Size <= {max}"));
                }
            }
            Test::Modified { from, to } => {
                // To the second, and the next one for what comes before a time.
                let at = |time: jiff::Timestamp| time.strftime("%Y-%m-%d %H:%M:%S").to_string();
                if let Some(from) = from {
                    parts.push(format!("System.DateModified >= '{}'", at(*from)));
                }
                if let Some(to) = to {
                    let to = to.saturating_add(jiff::SignedDuration::from_secs(1)).ok()?;
                    parts.push(format!("System.DateModified <= '{}'", at(to)));
                }
            }
            Test::Content(text) => parts.extend(words(text).map(holds)),
            Test::Text(text) => parts
                .extend(words(text).map(|word| format!("{} OR {}", named(word, "%"), holds(word)))),
            // Nothing else checks it.
            Test::Meta(..) => return None,
            _ => {}
        }
    }
    (!parts.is_empty()).then(|| {
        let parts: Vec<String> = parts.into_iter().map(|part| format!("({part})")).collect();
        parts.join(" AND ")
    })
}

/// The query in Spotlight's language when every term has a Spotlight equivalent, so that
/// Spotlight alone finds what we would (MAC-X3: a Smart Folder Finder opens). Otherwise why not.
pub fn spotlight_whole(query: &Query) -> Result<String, String> {
    for term in &query.terms {
        let alone = Query {
            terms: vec![term.clone()],
        };
        if term.negated || spotlight_query(&alone).is_none() {
            return Err("some of its terms have no Spotlight equivalent".into());
        }
    }
    spotlight_query(query).ok_or_else(|| "it is empty".into())
}

/// `text` as a string in Spotlight's language: quotes, backslashes and wildcards escaped, and
/// with `*` round it when `within`.
fn spotlight_text(text: &str, within: bool) -> String {
    let mut out = String::from(if within { "\"*" } else { "\"" });
    for c in text.chars() {
        if matches!(c, '"' | '\\' | '*' | '?') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push_str(if within { "*\"" } else { "\"" });
    out
}

/// Runs of letters and digits.
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
}

/// Words of a glob that start a word in any name it matches: at the glob's start or after a
/// literal separator (`*.rs` → `rs`; `*report*` gives nothing, as `report` may be mid-word).
fn glob_words(glob: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word_start = true;
    let mut current = String::new();
    let mut depth = 0;
    let mut finish = |current: &mut String, counted: bool| {
        if counted && !current.is_empty() {
            out.push(current.clone());
        }
        current.clear();
    };
    let mut counted = true;
    for c in glob.chars() {
        if depth > 0 {
            if c == ']' || c == '}' {
                depth -= 1;
            }
            continue;
        }
        match c {
            '[' | '{' | '*' | '?' | '\\' => {
                finish(&mut current, counted);
                if c == '[' || c == '{' {
                    depth += 1;
                }
                word_start = false;
                counted = false;
            }
            c if c.is_alphanumeric() => {
                if current.is_empty() {
                    counted = word_start;
                }
                current.push(c);
            }
            _ => {
                finish(&mut current, counted);
                word_start = true;
                counted = false;
            }
        }
    }
    finish(&mut current, counted);
    out
}

/// Ask the index, then keep what is below `root`, still exists and matches `query`, sending
/// hits to `sink` in batches as [`crate::search`] does. Paths are reported below `root` even
/// when the index stores them under `run.real_root`.
pub fn search_index(
    run: &IndexRun,
    root: &Path,
    query: &Query,
    options: &Options,
    cancel: &AtomicBool,
    sink: &(dyn Fn(Vec<Hit>) + Sync),
) -> anyhow::Result<Stats> {
    if matches!(run.backend, Backend::Spotlight | Backend::Windows) {
        return search_system(run, root, query, options, cancel, sink);
    }
    let mut child = Command::new(&run.program)
        .args(&run.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("LC_ALL", "C.UTF-8")
        .spawn()
        .map_err(|e| anyhow::anyhow!("Couldn't run {}: {e}", run.program.display()))?;
    let stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let errors = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text);
        text
    });
    // Kills the program as soon as the search is cancelled, even while it prints nothing.
    let done = AtomicBool::new(false);
    let separator = match run.backend {
        Backend::Plocate => b'\0',
        Backend::Baloo | Backend::Spotlight | Backend::Windows => b'\n',
    };
    let mut stats = Stats::default();
    let status = std::thread::scope(|scope| {
        let watcher = scope.spawn(|| {
            loop {
                if cancel.load(Ordering::Relaxed) {
                    let _ = child.kill();
                }
                match child.try_wait() {
                    Ok(Some(status)) => return Some(status),
                    Ok(None) if done.load(Ordering::Relaxed) => {
                        let _ = child.kill();
                        return child.wait().ok();
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                    Err(_) => return None,
                }
            }
        });
        read_hits(
            BufReader::with_capacity(256 * 1024, stdout),
            separator,
            run,
            root,
            query,
            options,
            cancel,
            sink,
            &mut stats,
        );
        done.store(true, Ordering::Relaxed);
        watcher.join().ok().flatten()
    });
    stats.cancelled = cancel.load(Ordering::Relaxed);
    let errors = errors.join().unwrap_or_default();
    if !stats.cancelled
        && let Some(status) = status
        && !status.success()
    {
        // plocate exits 1 when nothing matched; that isn't an error.
        let quiet_miss = run.backend == Backend::Plocate
            && status.code() == Some(1)
            && errors.trim_ascii().is_empty();
        if !quiet_miss {
            let last = String::from_utf8_lossy(&errors);
            let last = last.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("");
            anyhow::bail!("{} failed: {}", run.backend.label(), last.trim());
        }
    }
    Ok(stats)
}

/// A lookup of Spotlight's own query `raw` below `real_root` (`/`: every volume it indexes), as
/// a Smart Folder from Finder asks it (MAC-X3). Search it with an empty [`Query`], which keeps
/// whatever still exists.
pub fn spotlight_run(raw: &str, real_root: &Path) -> IndexRun {
    IndexRun {
        backend: Backend::Spotlight,
        program: "/usr/bin/mdfind".into(),
        args: vec![raw.into()],
        updated: None,
        note: None,
        real_root: real_root.to_owned(),
    }
}

/// What only the system's index can check: it reads PDFs and documents, and we don't.
fn left_to_index(test: &Test) -> bool {
    matches!(test, Test::Content(_) | Test::Text(_) | Test::Meta(..))
}

/// The answer of Spotlight (MAC-X1) or Windows Search (WIN-Q02), through its API so that the first
/// results show at once. Words
/// of contents and metadata are left to the index, which reads PDFs and documents; every other
/// term is checked against the file as it is now.
fn search_system(
    run: &IndexRun,
    root: &Path,
    query: &Query,
    options: &Options,
    cancel: &AtomicBool,
    sink: &(dyn Fn(Vec<Hit>) + Sync),
) -> anyhow::Result<Stats> {
    let checked = Query {
        terms: (query.terms.iter())
            .filter(|term| term.negated || !left_to_index(&term.test))
            .cloned()
            .collect(),
    };
    let mut keep = Keep::new(run, root, &checked, options, sink);
    #[cfg(target_os = "macos")]
    {
        let words = run
            .args
            .first()
            .map(|w| w.to_string_lossy())
            .unwrap_or_default();
        let scope = (run.real_root != Path::new("/")).then_some(run.real_root.as_path());
        xx_sys::spotlight::stream(&words, scope, cancel, &mut |paths| {
            for path in paths {
                keep.offer(path.as_os_str().as_encoded_bytes());
            }
            // Spotlight's batches come in their own time: show each as it comes.
            keep.flush();
        })
        .map_err(|why| anyhow::anyhow!("Spotlight failed: {why}"))?;
    }
    #[cfg(windows)]
    {
        use anyhow::Context;
        let mut words = xx_winapi::search_index::below(&run.real_root)?;
        for condition in &run.args {
            words.push_str(" AND ");
            words.push_str(&condition.to_string_lossy());
        }
        xx_winapi::search_index::find(&words, cancel, &mut |paths| {
            for path in paths {
                keep.offer_path(path);
            }
            keep.flush();
        })
        .context("Windows Search failed")?;
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = &mut keep;
    let mut stats = keep.finish();
    stats.cancelled = cancel.load(Ordering::Relaxed);
    Ok(stats)
}

#[allow(clippy::too_many_arguments)]
fn read_hits(
    mut reader: impl BufRead,
    separator: u8,
    run: &IndexRun,
    root: &Path,
    query: &Query,
    options: &Options,
    cancel: &AtomicBool,
    sink: &(dyn Fn(Vec<Hit>) + Sync),
    stats: &mut Stats,
) {
    let mut keep = Keep::new(run, root, query, options, sink);
    let mut record = Vec::new();
    loop {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        record.clear();
        match reader.read_until(separator, &mut record) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if record.last() == Some(&separator) {
            record.pop();
        }
        keep.offer(&record);
    }
    *stats = keep.finish();
}

/// What an index answered, kept when it is below the search folder, still exists and matches
/// the query; sent to the sink in batches as a walk sends them.
struct Keep<'a> {
    run: &'a IndexRun,
    root: &'a Path,
    query: &'a Query,
    options: &'a Options,
    sink: &'a (dyn Fn(Vec<Hit>) + Sync),
    probe: FileProbe,
    found: Vec<Hit>,
    since: Instant,
    stats: Stats,
    /// Folders asked for the Hidden attribute.
    #[cfg(windows)]
    hidden: std::collections::HashMap<PathBuf, bool>,
}

impl<'a> Keep<'a> {
    fn new(
        run: &'a IndexRun,
        root: &'a Path,
        query: &'a Query,
        options: &'a Options,
        sink: &'a (dyn Fn(Vec<Hit>) + Sync),
    ) -> Self {
        Self {
            run,
            root,
            query,
            options,
            sink,
            probe: FileProbe::new(options.content_limit),
            found: Vec::new(),
            since: Instant::now(),
            stats: Stats::default(),
            #[cfg(windows)]
            hidden: Default::default(),
        }
    }

    /// One path from the index, as bytes.
    fn offer(&mut self, record: &[u8]) {
        // Baloo ends with "Elapsed: …"; only absolute paths are results.
        if !record.starts_with(b"/") {
            return;
        }
        self.offer_path(PathBuf::from(native(record.to_vec())));
    }

    fn offer_path(&mut self, real: PathBuf) {
        let Ok(below) = real.strip_prefix(&self.run.real_root) else {
            return;
        };
        if below.as_os_str().is_empty() {
            return;
        }
        if !self.options.hidden
            && below
                .components()
                .any(|part| part.as_os_str().as_encoded_bytes().starts_with(b"."))
        {
            return;
        }
        let mut names = below.components().map(|part| part.as_os_str());
        if names.any(|name| self.options.exclude.matches(name)) {
            return;
        }
        self.stats.visited += 1;
        let path = self.root.join(below);
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            // Gone since the index was written.
            return;
        };
        #[cfg(windows)]
        if !self.options.hidden && self.is_hidden(&path, &meta) {
            return;
        }
        let is_symlink = meta.file_type().is_symlink();
        if self.query.reads_content() && is_symlink {
            return;
        }
        let candidate = Candidate {
            path: &path,
            name: path.file_name().unwrap_or_default(),
            is_dir: meta.is_dir(),
            is_symlink,
            size: meta.len(),
            modified: meta.modified().ok(),
        };
        if !self.query.matches(&candidate, &mut self.probe) {
            return;
        }
        self.stats.matched += 1;
        if self.found.is_empty() {
            self.since = Instant::now();
        }
        let hit = Hit {
            is_dir: candidate.is_dir,
            size: candidate.size,
            modified: candidate.modified,
            path,
            inside: None,
        };
        self.found.push(hit);
        if self.found.len() >= self.options.batch.max(1)
            || self.since.elapsed() >= self.options.latency
        {
            (self.sink)(std::mem::take(&mut self.found));
        }
    }

    /// Whether the item or a folder it is in, below the search's, has the attribute.
    #[cfg(windows)]
    fn is_hidden(&mut self, path: &Path, meta: &std::fs::Metadata) -> bool {
        if xx_core::fs::platform_hidden(path, meta) {
            return true;
        }
        let root = self.root;
        let above = path.ancestors().skip(1);
        above.take_while(|folder| *folder != root).any(|folder| {
            if let Some(known) = self.hidden.get(folder) {
                return *known;
            }
            let hidden = std::fs::symlink_metadata(folder)
                .is_ok_and(|meta| xx_core::fs::platform_hidden(folder, &meta));
            self.hidden.insert(folder.to_owned(), hidden);
            hidden
        })
    }

    fn flush(&mut self) {
        if !self.found.is_empty() {
            (self.sink)(std::mem::take(&mut self.found));
        }
    }

    fn finish(mut self) -> Stats {
        self.flush();
        self.stats
    }
}

// The indexes are Linux's and the Mac's, and so are their paths.
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    fn query(text: &str) -> Query {
        Query::parse(text, &crate::now()).unwrap()
    }

    fn indexes(dir: &Path) -> Indexes {
        Indexes {
            baloo: Some(Baloo {
                program: "/usr/bin/baloosearch6".into(),
                folders: vec![dir.join("home")],
                excluded: vec![dir.join("home/skip")],
                contents: true,
                hidden: false,
            }),
            plocate: Some(Plocate {
                program: "/usr/bin/plocate".into(),
                database: "/var/lib/plocate/plocate.db".into(),
                updated: None,
                prune: Prune {
                    paths: vec!["/mnt".into()],
                    names: vec![".git".into()],
                    filesystems: vec!["nfs4".into()],
                },
            }),
            spotlight: false,
            windows: None,
        }
    }

    #[test]
    fn windows_search_is_asked_what_it_can_answer() {
        assert_eq!(
            windows_query(&query("50%_a's ext:rs,toml size:>1kb")).unwrap(),
            "(System.FileName LIKE '%50[%][_]a''s%') \
             AND (System.FileName LIKE '%.rs' OR System.FileName LIKE '%.toml') \
             AND (System.Size >= 1001)"
        );
        assert_eq!(
            windows_query(&query("*report*.p?f")).unwrap(),
            "(System.FileName LIKE '%report%') AND (System.FileName LIKE '%.p%') \
             AND (System.FileName LIKE '%f%')"
        );
        assert_eq!(
            windows_query(&query("content:o'clock kind:folder")).unwrap(),
            "(CONTAINS(System.Search.Contents, '\"o*\"')) \
             AND (CONTAINS(System.Search.Contents, '\"clock*\"')) \
             AND (System.ItemType = 'Directory')"
        );
        assert_eq!(windows_query(&query("-draft")), None);

        let run = |setting, windows, covered, text: &str, hidden| {
            let indexes = Indexes {
                windows,
                ..Indexes::default()
            };
            let folder = Folder {
                root: Path::new("/a"),
                real_root: Path::new("/a"),
                fstype: None,
                home: Path::new("/home"),
                spotlight: false,
                windows: covered,
            };
            let options = Options {
                hidden,
                ..Options::default()
            };
            choose(setting, &folder, &query(text), &options, &indexes)
        };
        let (auto, chosen) = (SearchIndex::Auto, SearchIndex::Windows);
        let ready = Some(WindowsSearch::Ready);
        let building = Some(WindowsSearch::Building(7));
        let used = |plan: Plan| match plan {
            Plan::Index(run) => Ok(run.note),
            Plan::Walk { why } => Err(why),
        };
        assert_eq!(used(run(auto, ready, true, "a", false)), Ok(None));
        // An index that isn't whole answers only when it was asked for, and says so.
        assert_eq!(used(run(auto, building, true, "a", false)), Err(None));
        let note = used(run(chosen, building, true, "a", false)).unwrap();
        assert_eq!(note.unwrap(), "Windows still indexes 7 items");
        // It doesn't know the contents of every type.
        assert_eq!(used(run(auto, ready, true, "content:a", false)), Err(None));
        assert_eq!(used(run(chosen, ready, true, "content:a", false)), Ok(None));
        for (windows, covered, text, hidden) in [
            (None, true, "a", false),
            (ready, false, "a", false),
            (ready, true, "a", true),
            (ready, true, "a -content:b", false),
            (ready, true, "-a", false),
        ] {
            let why = used(run(chosen, windows, covered, text, hidden)).unwrap_err();
            assert!(why.unwrap().starts_with("Windows Search "), "{text}");
        }
    }

    #[test]
    fn reads_baloofilerc() {
        let home = Path::new("/home/me");
        let rc = b"[Basic Settings]\nIndexing-Enabled=true\n\n[General]\n\
            folders[$e]=$HOME/,/data/a\\,b/\nexclude folders[$e]=$HOME/tmp/\n\
            only basic indexing=true\nindex hidden folders=true\n";
        let baloo = Baloo::parse(rc, home, "baloosearch6".into()).unwrap();
        assert_eq!(
            baloo.folders,
            [PathBuf::from("/home/me"), PathBuf::from("/data/a,b")]
        );
        assert_eq!(baloo.excluded, [PathBuf::from("/home/me/tmp")]);
        assert!(!baloo.contents);
        assert!(baloo.hidden);
        // Defaults: home, contents, no hidden files.
        let baloo = Baloo::parse(b"", home, "b".into()).unwrap();
        assert_eq!(baloo.folders, [PathBuf::from("/home/me")]);
        assert!(baloo.contents && !baloo.hidden);
        // Off.
        assert!(
            Baloo::parse(
                b"[Basic Settings]\nIndexing-Enabled=false\n",
                home,
                "b".into()
            )
            .is_none()
        );

        assert!(baloo.skips(Path::new("/home/me/Documents")).is_none());
        assert!(baloo.skips(Path::new("/home/meow")).is_some());
        let baloo = Baloo::parse(rc, home, "b".into()).unwrap();
        assert!(baloo.skips(Path::new("/home/me/tmp/x")).is_some());
    }

    #[test]
    fn reads_updatedb_conf() {
        let prune = Prune::parse(
            b"# comment\nPRUNE_BIND_MOUNTS = \"yes\"\nPRUNEFS = \"NFS4 tmpfs\"\n\
              PRUNENAMES = \".git .hg\"\nPRUNEPATHS = \"/mnt /tmp/ /var/cache\"\n",
        );
        assert_eq!(prune.filesystems, ["nfs4", "tmpfs"]);
        assert_eq!(prune.names, [OsString::from(".git"), OsString::from(".hg")]);
        assert_eq!(
            prune.paths,
            [
                PathBuf::from("/mnt"),
                PathBuf::from("/tmp"),
                PathBuf::from("/var/cache")
            ]
        );
        assert!(
            prune
                .skips(Path::new("/mnt/raid6/x"), Some("zfs"))
                .is_some()
        );
        assert!(prune.skips(Path::new("/mntx"), Some("zfs")).is_none());
        assert!(prune.skips(Path::new("/home/me/p/.git/x"), None).is_some());
        assert!(prune.skips(Path::new("/srv"), Some("nfs4")).is_some());
        assert!(prune.skips(Path::new("/home/me"), Some("zfs")).is_none());
    }

    #[test]
    fn plocate_gets_the_literal_parts() {
        let p = |text| plocate_patterns(&query(text));
        assert_eq!(p("report"), [OsString::from("report")]);
        assert_eq!(
            p("IMG_????.jpg"),
            [OsString::from(".jpg"), OsString::from("IMG_")],
            "globs keep their case; plocate runs with -i"
        );
        assert_eq!(p("ext:pdf -draft"), [OsString::from(".pdf")]);
        assert!(p("ext:jpg,png").is_empty(), "an OR can't be a plocate AND");
        assert!(p("kind:image size:>1GB").is_empty());
        assert_eq!(
            p("path:photos *.[ch]"),
            [OsString::from("."), OsString::from("photos")]
        );
    }

    #[test]
    fn baloo_gets_words() {
        let b = |text| baloo_query(&query(text));
        assert_eq!(
            b("q3 report").as_deref(),
            Some("filename:q3 filename:report")
        );
        assert_eq!(b("*.rs").as_deref(), Some("filename:rs"));
        assert_eq!(b("*report*"), None, "mid-word parts can't be looked up");
        assert_eq!(
            b("IMG_????.jpg").as_deref(),
            Some("filename:IMG filename:jpg")
        );
        assert_eq!(
            b("ext:jpg,png").as_deref(),
            Some("(filename:jpg OR filename:png)")
        );
        assert_eq!(b("tag:\"my tag\"").as_deref(), Some("tag:\"my tag\""));
        assert_eq!(
            b("content:\"total due\" -draft").as_deref(),
            Some("total due")
        );
        assert_eq!(b("size:>1GB"), None);
    }

    /// S35: a word looked for in names and contents needs an index that knows contents.
    #[test]
    fn words_in_contents_too_go_to_indexes_that_know_contents() {
        let text = Query::parse_with("report", &crate::now(), true).unwrap();
        let asked = spotlight_query(&text).unwrap();
        assert!(asked.contains("kMDItemFSName") && asked.contains(" || kMDItemTextContent"));
        assert_eq!(baloo_query(&text).as_deref(), Some("report"));

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let folder = Folder {
            root: &home,
            real_root: &home,
            fstype: Some("ext4"),
            home: &home,
            spotlight: false,
            windows: false,
        };
        let mut idx = indexes(dir.path());
        let ask =
            |setting, idx: &Indexes| choose(setting, &folder, &text, &Options::default(), idx);
        assert!(matches!(ask(SearchIndex::Baloo, &idx), Plan::Index(_)));
        assert!(matches!(
            ask(SearchIndex::Plocate, &idx),
            Plan::Walk { why: Some(_) }
        ));
        idx.baloo.as_mut().unwrap().contents = false;
        assert!(matches!(
            ask(SearchIndex::Baloo, &idx),
            Plan::Walk { why: Some(_) }
        ));
    }

    #[test]
    fn spotlight_gets_word_starts_and_attributes() {
        let sp = |text| spotlight_query(&query(text));
        assert_eq!(
            sp("q3 report").as_deref(),
            Some("(kMDItemFSName == \"q3*\"cdw) && (kMDItemFSName == \"report*\"cdw)")
        );
        // Mid-word parts of globs aren't word starts; extensions are whole words.
        assert_eq!(
            sp("*report* ext:pdf,docx").as_deref(),
            Some("(kMDItemFSName == \"pdf\"cdw || kMDItemFSName == \"docx\"cdw)")
        );
        assert_eq!(
            sp("IMG_????.jpg").as_deref(),
            Some("(kMDItemFSName == \"IMG*\"cdw) && (kMDItemFSName == \"jpg*\"cdw)")
        );
        assert_eq!(
            sp("kind:image size:>1MB").as_deref(),
            Some("(kMDItemContentTypeTree == \"public.image\") && (kMDItemFSSize >= 1000001)")
        );
        assert_eq!(
            sp("kind:folder").as_deref(),
            Some("(kMDItemContentType == \"public.folder\")")
        );
        let dated = sp("modified:2026-11").unwrap();
        assert!(
            dated.starts_with("(kMDItemFSContentChangeDate >= $time.iso(2026-")
                && dated.contains("&& (kMDItemFSContentChangeDate < $time.iso(2026-"),
            "{dated}"
        );
        assert_eq!(
            sp("tag:\"to do\" content:\"total due\"").as_deref(),
            Some(
                "(kMDItemUserTags == \"to do\"cd) && (kMDItemTextContent == \"total*\"cdw) \
                 && (kMDItemTextContent == \"due*\"cdw)"
            )
        );
        // Metadata (MAC-X4): any of its attributes, anywhere in the value; wildcards escaped.
        assert_eq!(
            sp("camera:canon comment:5*").as_deref(),
            Some(
                "(kMDItemAcquisitionMake == \"*canon*\"cd || kMDItemAcquisitionModel == \"*canon*\"cd) \
                 && (kMDItemFinderComment == \"*5\\**\"cd)"
            )
        );
        // `-` terms are left to the check, and a query with nothing to look up has no query.
        assert_eq!(sp("-report kind:code path:src"), None);
    }

    #[test]
    fn only_whole_queries_become_smart_folders() {
        let whole = |text| spotlight_whole(&query(text));
        assert!(whole("report kind:image modified:today").is_ok());
        assert!(
            whole("report -kind:image").is_err(),
            "Finder would show the images"
        );
        assert!(whole("path:src report").is_err());
        assert!(whole("*report*").is_err(), "not at a word start");
        assert!(whole("kind:document").is_err());
    }

    #[test]
    fn spotlight_answers_where_it_indexes() {
        let home = PathBuf::from("/Users/me");
        let mut idx = indexes(Path::new("/x"));
        idx.spotlight = true;
        let plan = |indexed: bool, setting, text, hidden| {
            let folder = Folder {
                root: &home,
                real_root: &home,
                fstype: Some("apfs"),
                home: &home,
                spotlight: indexed,
                windows: false,
            };
            let opts = Options {
                hidden,
                ..Options::default()
            };
            choose(setting, &folder, &query(text), &opts, &idx)
        };
        let Plan::Index(run) = plan(true, SearchIndex::Auto, "report", false) else {
            panic!("Spotlight first")
        };
        assert_eq!(run.backend, Backend::Spotlight);
        assert_eq!(
            run.args,
            [OsString::from("(kMDItemFSName == \"report*\"cdw)")]
        );
        let why = |plan| match plan {
            Plan::Walk { why } => why.unwrap_or_default(),
            Plan::Index(run) => format!("{:?}", run.backend),
        };
        assert!(
            why(plan(false, SearchIndex::Spotlight, "report", false)).contains("doesn't index")
        );
        assert!(why(plan(true, SearchIndex::Spotlight, "report", true)).contains("hidden"));
        assert!(
            why(plan(
                true,
                SearchIndex::Spotlight,
                "report -content:x",
                false
            ))
            .contains("leave out")
        );
        assert!(
            why(plan(true, SearchIndex::Spotlight, "-report", false)).contains("can't look up")
        );
        assert_eq!(why(plan(true, SearchIndex::Walk, "report", false)), "");
        // Without Spotlight (Linux), Auto goes on to the others as before.
        let linux = Indexes {
            spotlight: false,
            windows: None,
            ..idx.clone()
        };
        let folder = Folder {
            root: &home,
            real_root: &home,
            fstype: Some("apfs"),
            home: &home,
            spotlight: true,
            windows: false,
        };
        let auto = choose(
            SearchIndex::Auto,
            &folder,
            &query("report"),
            &Options::default(),
            &linux,
        );
        assert_ne!(why(auto), "Spotlight");
    }

    #[test]
    fn chooses_by_setting_folder_and_query() {
        let dir = Path::new("/x");
        let home = dir.join("home");
        let docs = home.join("docs");
        let idx = indexes(dir);
        let opts = Options::default();
        let folder = |root: &'static Path| Folder {
            root,
            real_root: root,
            fstype: Some("zfs"),
            home: Box::leak(Box::new(home.clone())),
            spotlight: false,
            windows: false,
        };
        let at = |setting, root: &Path, text| {
            let root: &'static Path = Box::leak(root.to_owned().into_boxed_path());
            choose(setting, &folder(root), &query(text), &opts, &idx)
        };
        let backend = |plan: Plan| match plan {
            Plan::Index(run) => Some(run.backend),
            Plan::Walk { .. } => None,
        };
        // Auto: Baloo where it indexes; plocate only from home up; else walk.
        assert_eq!(
            backend(at(SearchIndex::Auto, &docs, "report")),
            Some(Backend::Baloo)
        );
        assert_eq!(backend(at(SearchIndex::Auto, &docs, "*report*")), None);
        assert_eq!(
            backend(at(SearchIndex::Auto, &home, "*report*")),
            Some(Backend::Plocate)
        );
        assert_eq!(
            backend(at(SearchIndex::Auto, Path::new("/"), "*report*")),
            Some(Backend::Plocate)
        );
        assert_eq!(
            backend(at(SearchIndex::Auto, &home.join("skip"), "*report*")),
            None
        );
        assert_eq!(backend(at(SearchIndex::Walk, &docs, "report")), None);
        // plocate chosen: anywhere it covers, names only, with a reason otherwise.
        assert_eq!(
            backend(at(SearchIndex::Plocate, &docs, "report")),
            Some(Backend::Plocate)
        );
        let why = |plan| match plan {
            Plan::Walk { why } => why.unwrap_or_default(),
            Plan::Index(_) => String::new(),
        };
        assert!(why(at(SearchIndex::Plocate, &docs, "content:x report")).contains("names"));
        assert!(why(at(SearchIndex::Plocate, Path::new("/mnt/raid6"), "report")).contains("/mnt"));
        assert!(why(at(SearchIndex::Baloo, Path::new("/srv"), "report")).contains("index"));
        // A negated tag doesn't need tags from the index, but content always does.
        assert_eq!(
            backend(at(SearchIndex::Plocate, &docs, "report -tag:x")),
            Some(Backend::Plocate)
        );
        // The folder narrows plocate's lookup.
        let Plan::Index(run) = at(SearchIndex::Plocate, &docs, "report") else {
            panic!()
        };
        assert_eq!(
            run.args,
            ["-0", "-i", "--", "/x/home/docs/", "report"].map(OsString::from)
        );
        let Plan::Index(run) = at(SearchIndex::Baloo, &docs, "report") else {
            panic!()
        };
        assert_eq!(
            run.args,
            ["-d", "/x/home/docs", "filename:report"].map(OsString::from)
        );
        // Hidden files: Baloo here doesn't index them.
        let hidden = Options {
            hidden: true,
            ..Options::default()
        };
        let plan = choose(
            SearchIndex::Baloo,
            &folder(Box::leak(docs.clone().into_boxed_path())),
            &query("report"),
            &hidden,
            &idx,
        );
        assert!(why(plan).contains("hidden"));
    }

    /// A fake index program: prints the paths in its first argument's file, NUL-separated,
    /// some of which are gone, outside the folder, hidden or don't match.
    #[test]
    fn keeps_only_existing_matching_paths_below_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir_all(real.join("sub/.hid")).unwrap();
        std::fs::write(real.join("report.txt"), "x").unwrap();
        std::fs::write(real.join("sub/report-2.md"), "x").unwrap();
        std::fs::write(real.join("sub/.hid/report-3.txt"), "x").unwrap();
        std::fs::write(real.join("notes.txt"), "x").unwrap();
        let odd = if cfg!(target_os = "macos") {
            OsStr::new("report-日本語.txt")
        } else {
            OsStr::from_bytes(b"report-\xff.txt")
        };
        std::fs::write(real.join(odd), "x").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let mut list = Vec::new();
        for path in [
            real.clone(),
            real.join("report.txt"),
            real.join("sub/report-2.md"),
            real.join("sub/.hid/report-3.txt"),
            real.join("notes.txt"),
            real.join("gone-report.txt"),
            dir.path().join("realx/report.txt"),
            real.join(odd),
        ] {
            list.extend_from_slice(path.as_os_str().as_bytes());
            list.push(0);
        }
        std::fs::write(dir.path().join("list"), &list).unwrap();
        let run = IndexRun {
            backend: Backend::Plocate,
            program: "/bin/cat".into(),
            args: vec![dir.path().join("list").into()],
            updated: None,
            note: None,
            real_root: real.clone(),
        };
        let found = std::sync::Mutex::new(Vec::new());
        let cancel = AtomicBool::new(false);
        let stats = search_index(
            &run,
            &link,
            &query("report"),
            &Options::default(),
            &cancel,
            &|hits| found.lock().unwrap().extend(hits),
        )
        .unwrap();
        let mut found: Vec<PathBuf> = found
            .into_inner()
            .unwrap()
            .into_iter()
            .map(|h| h.path)
            .collect();
        found.sort();
        let mut want = vec![
            link.join("report.txt"),
            link.join(odd),
            link.join("sub/report-2.md"),
        ];
        want.sort();
        assert_eq!(
            found, want,
            "reported below the folder as opened, through the link"
        );
        assert_eq!(stats.matched, 3);
        assert!(!stats.cancelled);
    }

    #[test]
    fn a_failing_index_says_why_and_cancel_stops_a_slow_one() {
        let run = |program: &str, args: &[&str]| IndexRun {
            backend: Backend::Plocate,
            program: program.into(),
            args: args.iter().map(OsString::from).collect(),
            updated: None,
            note: None,
            real_root: "/".into(),
        };
        let cancel = AtomicBool::new(false);
        let q = query("x");
        let o = Options::default();
        let err = search_index(
            &run(
                "/bin/sh",
                &["-c", "echo 'plocate: db: Permission denied' >&2; exit 1"],
            ),
            Path::new("/"),
            &q,
            &o,
            &cancel,
            &|_| {},
        )
        .unwrap_err();
        assert!(format!("{err}").contains("Permission denied"));
        // Exit 1 with nothing said: plocate found nothing.
        assert!(
            search_index(
                &run("/bin/sh", &["-c", "exit 1"]),
                Path::new("/"),
                &q,
                &o,
                &cancel,
                &|_| {}
            )
            .is_ok()
        );
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            flag.store(true, Ordering::Relaxed);
        });
        let started = Instant::now();
        let stats = search_index(
            &run("/bin/sleep", &["30"]),
            Path::new("/"),
            &q,
            &o,
            &cancel,
            &|_| {},
        )
        .unwrap();
        assert!(stats.cancelled);
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}

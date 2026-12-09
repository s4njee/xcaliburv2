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

use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader, Read};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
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
}

impl Backend {
    /// How the status bar names it.
    pub fn label(self) -> &'static str {
        match self {
            Backend::Baloo => "Baloo",
            Backend::Plocate => "plocate",
        }
    }

    pub fn token(self) -> &'static str {
        match self {
            Backend::Baloo => "baloo",
            Backend::Plocate => "plocate",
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

/// The indexes on this machine.
#[derive(Clone, Debug, Default)]
pub struct Indexes {
    pub baloo: Option<Baloo>,
    pub plocate: Option<Plocate>,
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
        Self { baloo, plocate }
    }
}

/// `name` found on `PATH`.
fn program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| {
            use std::os::unix::fs::PermissionsExt;
            std::fs::metadata(candidate)
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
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
                bytes.extend_from_slice(home_text.as_bytes());
                rest
            } else if let Some(rest) = item.strip_prefix('~') {
                bytes.extend_from_slice(home_text.as_bytes());
                rest
            } else {
                item.as_str()
            };
            bytes.extend_from_slice(rest.as_bytes());
            normalise(PathBuf::from(OsString::from_vec(bytes)))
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
                        .map(|w| normalise(PathBuf::from(OsStr::from_bytes(w))))
                        .collect()
                }
                b"PRUNENAMES" => {
                    prune.names = words.map(|w| OsStr::from_bytes(w).to_owned()).collect()
                }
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
    let Ok(real_root) = std::fs::canonicalize(root) else {
        return Plan::Walk { why: None };
    };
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
    let folder = Folder {
        root,
        real_root: &real_root,
        fstype: fstype.as_deref(),
        home: &home,
    };
    choose(setting, &folder, query, options, indexes)
}

/// Decide how to search `folder` for `query`. `Auto` uses Baloo where it indexes the folder
/// (it is live), and plocate only for searches of the home folder or above (it can be a day
/// old, and a smaller folder walks quickly). Choosing one index uses it wherever it can answer.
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
        if query.reads_content() && !baloo.contents {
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
            real_root: folder.real_root.to_owned(),
        })
    };
    let plocate = || -> Result<IndexRun, String> {
        let plocate = indexes
            .plocate
            .as_ref()
            .ok_or("plocate isn't installed, or has no database")?;
        if query.terms.iter().any(|term| {
            matches!(term.test, Test::Tag(_) | Test::Content(_)) && !term.negated
                || matches!(term.test, Test::Content(_))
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
        let root_bytes = folder.real_root.as_os_str().as_bytes();
        if root_bytes != b"/" && !root_bytes.iter().any(|b| b"*?[]\\".contains(b)) {
            let mut root = root_bytes.to_vec();
            root.push(b'/');
            patterns.insert(0, OsString::from_vec(root));
        }
        let mut args: Vec<OsString> = vec!["-0".into(), "-i".into(), "--".into()];
        args.extend(patterns);
        Ok(IndexRun {
            backend: Backend::Plocate,
            program: plocate.program.clone(),
            args,
            updated: plocate.updated,
            real_root: folder.real_root.to_owned(),
        })
    };
    match setting {
        SearchIndex::Walk => Plan::Walk { why: None },
        SearchIndex::Baloo => baloo().map_or_else(|why| Plan::Walk { why: Some(why) }, Plan::Index),
        SearchIndex::Plocate => {
            plocate().map_or_else(|why| Plan::Walk { why: Some(why) }, Plan::Index)
        }
        SearchIndex::Auto => {
            if let Ok(run) = baloo() {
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
            Test::Name(text) | Test::Path(text) => out.push(text.clone()),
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
            Test::Glob(glob) => parts.extend(glob_words(glob.glob().glob())),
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
            Test::Content(text) => parts.extend(words(text).map(str::to_owned)),
            _ => {}
        }
    }
    (!parts.is_empty()).then(|| parts.join(" "))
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
            out.push(format!("filename:{current}"));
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
        Backend::Baloo => b'\n',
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
    let mut probe = FileProbe::new(options.content_limit);
    let mut found = Vec::new();
    let mut since = Instant::now();
    let mut record = Vec::new();
    let flush = |found: &mut Vec<Hit>| {
        if !found.is_empty() {
            sink(std::mem::take(found));
        }
    };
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
        // Baloo ends with "Elapsed: …"; only absolute paths are results.
        if !record.starts_with(b"/") {
            continue;
        }
        let real = Path::new(OsStr::from_bytes(&record));
        let Ok(below) = real.strip_prefix(&run.real_root) else {
            continue;
        };
        if below.as_os_str().is_empty() {
            continue;
        }
        if !options.hidden
            && below
                .components()
                .any(|part| part.as_os_str().as_bytes().starts_with(b"."))
        {
            continue;
        }
        stats.visited += 1;
        let path = root.join(below);
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            // Gone since the index was written.
            continue;
        };
        let is_symlink = meta.file_type().is_symlink();
        if query.reads_content() && is_symlink {
            continue;
        }
        let candidate = Candidate {
            path: &path,
            name: path.file_name().unwrap_or_default(),
            is_dir: meta.is_dir(),
            is_symlink,
            size: meta.len(),
            modified: meta.modified().ok(),
        };
        if !query.matches(&candidate, &mut probe) {
            continue;
        }
        stats.matched += 1;
        if found.is_empty() {
            since = Instant::now();
        }
        let hit = Hit {
            is_dir: candidate.is_dir,
            size: candidate.size,
            modified: candidate.modified,
            path,
        };
        found.push(hit);
        if found.len() >= options.batch.max(1) || since.elapsed() >= options.latency {
            flush(&mut found);
        }
    }
    flush(&mut found);
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let odd = OsStr::from_bytes(b"report-\xff.txt");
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

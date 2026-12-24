//! Human-readable archive listings. The plain pipe path keeps its byte interface.
use crate::select::Selection;
use crate::template::Template;
use crate::{progress, theme};
use clap::{Args, ValueEnum};
use std::cmp::Ordering;
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, IsTerminal, Seek, Write};
use std::path::Path;
use xc_core::Result;
use xc_core::browse::{
    ArchiveIndex, ArchiveInfo, EntryId, EntryInfo, EntryKind, ListOptions, NodeId, OpenOptions,
    SortBy, TreeView,
};
use xc_core::questions::Timestamp;

#[derive(Args)]
pub struct Options {
    /// Show permissions, ownership, sizes, and dates.
    #[arg(short = 'l', long)]
    long: bool,
    /// Show sizes in binary units (the terminal default).
    #[arg(short = 'h', long, conflicts_with = "bytes")]
    human_readable: bool,
    /// Show exact byte counts even on a terminal.
    #[arg(long)]
    bytes: bool,
    /// Show the archive as an indented directory tree.
    #[arg(long)]
    tree: bool,
    /// Sort by name, size, or modification date.
    #[arg(long, value_enum)]
    sort: Option<Sort>,
    /// Reverse the listing order.
    #[arg(short, long)]
    reverse: bool,
    /// Print what a template says of each entry, such as '{path}\t{size}'.
    #[arg(
        long,
        value_name = "TEMPLATE",
        conflicts_with_all = ["long", "human_readable", "bytes", "tree"],
        long_help = "Print what a template says of each entry, such as '{path}\\t{size}'.\n\
                     It can name path, kind, size, packed, mode, modified, mtime, crc32, method, user, group, \
                     uid, gid, link and comment, and has \\t, \\n, \\0, \\\\, {{ and }}. What the archive does \
                     not say is left empty."
    )]
    format: Option<Template>,
    /// End each entry with a NUL byte instead of a line break, for xargs -0. Names are written as
    /// they are.
    #[arg(short = '0', long, conflicts_with_all = ["long", "human_readable", "bytes", "tree"])]
    null: bool,
}

/// The JSON forms of a listing.
#[derive(Args, Clone, Copy)]
#[group(id = "json_listing", multiple = false)]
pub struct Json {
    /// Write a JSON array containing one index per archive.
    #[arg(long, conflicts_with_all = ["long", "human_readable", "bytes", "tree", "sort", "reverse", "format", "null"])]
    json: bool,
    /// Write a JSON line for each entry.
    #[arg(long, conflicts_with_all = ["long", "human_readable", "bytes", "tree", "sort", "reverse", "format", "null"])]
    jsonl: bool,
}

impl Json {
    pub fn given(self) -> bool {
        self.json || self.jsonl
    }
}

/// An entry on a line of its own.
#[derive(serde::Serialize)]
struct Line<'a, T> {
    archive: &'a str,
    format: &'a str,
    #[serde(flatten)]
    entry: &'a T,
}

#[derive(Clone, Copy, ValueEnum)]
enum Sort {
    Name,
    Size,
    Date,
}

pub struct View {
    options: Options,
    /// What each entry's line says, of a listing for scripts.
    lines: Option<Template>,
    human: bool,
    width: Option<usize>,
    colours: Colours,
}

pub fn open(path: &Path, options: &OpenOptions) -> Result<ArchiveIndex> {
    let input = if path == Path::new("-") {
        None
    } else {
        Some(File::open(path).map_err(|error| xc_core::Error::io(error, "opening", path))?)
    };
    if let Some(file) = &input
        && file.metadata()?.is_file()
    {
        if xc_core::browse::volumes::Volumes::find(path)?.is_some() {
            return ArchiveIndex::open_with(path, options);
        }
        return ArchiveIndex::open_file(path, file.try_clone()?, options);
    }
    let mut spool = tempfile::tempfile()?;
    match input {
        Some(mut file) => xc_core::copy(&mut file, &mut spool)?,
        None => xc_core::copy(&mut io::stdin().lock(), &mut spool)?,
    };
    spool.rewind()?;
    ArchiveIndex::open_file(path, spool, options)
}

pub fn write_json(
    form: Json,
    archives: &[std::path::PathBuf],
    selection: Option<&Selection>,
    progress: &xc_core::progress::Progress,
) -> crate::diagnostics::Result<u64> {
    use xc_core::browse::IndexCache;
    let mut output = io::BufWriter::with_capacity(64 * 1024, crate::stdout::stdout());
    let lines = form.jsonl;
    let mut count = 0;
    // Before each archive in the array. One that fails ends the array, so that what was written is
    // whole; with none before it nothing is written.
    let mut before = &b"[\n"[..];
    for path in archives {
        let mut options = OpenOptions::new().progress(progress.clone());
        if let Some(dir) = IndexCache::default_location() {
            options = options.cache(IndexCache::new(dir));
        }
        let opened = if crate::remote::is_url(path) {
            crate::remote::index(path, progress)
        } else {
            open(path, &options)
        };
        let index = opened.and_then(|index| {
            let selected = Shown::new(&index, selection)?.selected;
            Ok((index, selected))
        });
        let (index, selected) = match index {
            Ok(index) => index,
            Err(error) => {
                let raw = raw_stream(path, &error);
                if let Ok(Some(raw)) = raw {
                    count += 1;
                    let entry = serde_json::json!({"name":raw.name,"kind":"file","size":raw.size,"packed_size":raw.packed});
                    let (archive, format) = (&path.to_string_lossy(), raw.filter.name());
                    if lines {
                        let line = Line {
                            archive,
                            format,
                            entry: &entry,
                        };
                        serde_json::to_writer(&mut output, &crate::report::versioned(line))
                            .map_err(io::Error::from)?;
                        output.write_all(b"\n")?;
                        continue;
                    }
                    output.write_all(std::mem::replace(&mut before, b",\n"))?;
                    let object = serde_json::json!({"schema_version":crate::report::VERSION,"archive":archive,"format":format,"entries":[entry]});
                    serde_json::to_writer(&mut output, &object).map_err(io::Error::from)?;
                    continue;
                }
                if !lines && before == b",\n" {
                    output.write_all(b"\n]\n")?;
                    output.flush()?;
                }
                let error = raw.err().unwrap_or(error);
                return Err(crate::diagnostics::archive_error(path, error));
            }
        };
        let shown = Shown {
            index: &index,
            selected,
        };
        count += shown.len();
        if lines {
            for entry in shown.entries() {
                xc_core::check_interrupt()?;
                let line = Line {
                    archive: &path.to_string_lossy(),
                    format: index.format().name(),
                    entry: &entry,
                };
                serde_json::to_writer(&mut output, &crate::report::versioned(line))
                    .map_err(io::Error::from)?;
                output.write_all(b"\n")?;
            }
            continue;
        }
        output.write_all(std::mem::replace(&mut before, b",\n"))?;
        write!(
            output,
            "{{\"schema_version\":{},\"archive\":",
            crate::report::VERSION
        )?;
        serde_json::to_writer(&mut output, &path.to_string_lossy()).map_err(io::Error::from)?;
        output.write_all(b",\"format\":")?;
        serde_json::to_writer(&mut output, &index.format().name()).map_err(io::Error::from)?;
        output.write_all(b",\"entries\":[")?;
        for (at, entry) in shown.entries().enumerate() {
            xc_core::check_interrupt()?;
            if at != 0 {
                output.write_all(b",")?;
            }
            serde_json::to_writer(&mut output, &entry).map_err(io::Error::from)?;
        }
        output.write_all(b"]}")?;
    }
    if !lines {
        output.write_all(b"\n]\n")?;
    }
    output.flush()?;
    Ok(count)
}

/// List `path` in full or as a view shows it. Returns the number of entries.
pub fn run(
    view: Option<&View>,
    selection: Option<&Selection>,
    path: &Path,
    display: &progress::Display,
    no_pager: bool,
) -> Result<u64> {
    let options = OpenOptions::new().progress(display.progress().clone());
    let index = match open(path, &options) {
        Ok(index) => index,
        Err(error)
            if selection.is_none()
                && view.is_none_or(|view| view.lines.is_none())
                && show_raw(path, &error, no_pager)? =>
        {
            return Ok(1);
        }
        Err(error) => return Err(error),
    };
    let shown = Shown::new(&index, selection)?;
    if io::stdout().is_terminal() {
        display.clear_live_rows();
    }
    crate::pager::automatic(no_pager, |out| match view {
        Some(view) => view.write(&shown, out),
        None => shown.write_names(out),
    })?;
    Ok(shown.len())
}

/// The part of an archive that a listing shows.
pub struct Shown<'a> {
    index: &'a ArchiveIndex,
    /// The entries, in archive order. None for all of them.
    selected: Option<Vec<EntryId>>,
}

impl<'a> Shown<'a> {
    pub fn new(index: &'a ArchiveIndex, selection: Option<&Selection>) -> Result<Self> {
        let selected = selection
            .map(|selection| index.select(&selection.selectors, &selection.matching))
            .transpose()?;
        Ok(Self { index, selected })
    }

    pub fn len(&self) -> u64 {
        self.selected.as_ref().map_or(self.index.len(), Vec::len) as u64
    }

    fn has(&self, id: EntryId) -> bool {
        self.selected
            .as_ref()
            .is_none_or(|selected| selected.binary_search(&id).is_ok())
    }

    fn entries(&self) -> impl Iterator<Item = EntryInfo> {
        self.index.entries().filter(|entry| self.has(entry.id))
    }

    /// The tree's nodes that hold a shown entry or lead to one. None for all of them.
    fn nodes(&self, tree: &TreeView) -> Option<HashSet<NodeId>> {
        let mut nodes = HashSet::new();
        for id in self.selected.as_ref()? {
            let mut at = tree.node_of(*id);
            while let Some(node) = at
                && nodes.insert(node)
            {
                at = tree.parent(node);
            }
        }
        Some(nodes)
    }

    /// The names alone, as bytes.
    pub fn write_names(&self, out: &mut dyn Write) -> Result<()> {
        for member in self.entries() {
            xc_core::check_interrupt()?;
            let directory = member.kind == EntryKind::Directory;
            let path = self.index.path_on_disk(&member);
            xc_core::entry::write_name(out, &path, directory)?;
        }
        Ok(())
    }

    /// The facts about the archive, counting only what is shown.
    fn totals(&self) -> ArchiveInfo {
        let mut info = self.index.info();
        if self.selected.is_none() {
            return info;
        }
        (info.entries, info.files, info.directories) = (0, 0, 0);
        (info.unpacked_size, info.packed_size, info.ratio) = (0, Some(0), None);
        for entry in self.entries() {
            info.entries += 1;
            info.files += u64::from(entry.kind == EntryKind::File);
            info.directories += u64::from(entry.kind == EntryKind::Directory);
            info.unpacked_size = info.unpacked_size.saturating_add(entry.size);
            if entry.kind == EntryKind::File {
                info.packed_size = info
                    .packed_size
                    .zip(entry.packed_size)
                    .map(|(total, size)| total.saturating_add(size));
            }
        }
        info
    }
}

impl View {
    fn columns(&self) -> (usize, usize, usize) {
        if self.width.is_some_and(|width| width < 100) {
            (13, 8, 10)
        } else {
            (17, 10, 16)
        }
    }

    pub fn new(options: Options) -> Option<Self> {
        let tty = io::stdout().is_terminal();
        let colours = Colours::detect(tty);
        (options.long
            || options.human_readable
            || options.tree
            || options.sort.is_some()
            || options.format.is_some()
            || options.null
            || options.reverse
            || !colours.0.is_empty())
        .then(|| Self {
            lines: (options.null || options.format.is_some())
                .then(|| options.format.clone().unwrap_or_else(Template::names)),
            human: options.human_readable || (tty && !options.bytes),
            options,
            width: tty
                .then(|| console::Term::stdout().size())
                .map(|(_, width)| width as usize),
            colours,
        })
    }

    pub fn write(&self, shown: &Shown<'_>, out: &mut dyn Write) -> Result<()> {
        let index = shown.index;
        let detail = self.options.long || self.options.human_readable;
        if detail {
            let (owner, size, date) = self.columns();
            self.row(
                out,
                &format!(
                    "{:<10} {:<owner$} {:>size$} {:>size$} {:>7} {:<date$}",
                    "Mode",
                    "Owner",
                    "Size",
                    "Packed",
                    "Ratio",
                    if date == 10 {
                        "Date (UTC)"
                    } else {
                        "Modified (UTC)"
                    }
                ),
                "",
                "Name",
                EntryKind::Other,
                None,
            )?;
        }
        if self.options.tree {
            let tree = index.tree();
            let nodes_shown = shown.nodes(&tree);
            let sort = match self.options.sort {
                None | Some(Sort::Name) => SortBy::Name,
                Some(Sort::Size) => SortBy::Size,
                Some(Sort::Date) => SortBy::Modified,
            };
            let mut options = ListOptions::new().sort(sort, self.options.reverse);
            options.directories_first = false;
            let mut stack = vec![tree.list(tree.root(), &options).nodes.into_iter()];
            while let Some(nodes) = stack.last_mut() {
                xc_core::check_interrupt()?;
                if let Some(node) = nodes.next() {
                    if nodes_shown
                        .as_ref()
                        .is_some_and(|shown| !shown.contains(&node.id))
                    {
                        continue;
                    }
                    let name = label(&node.name, node.kind);
                    let indent = "  ".repeat(stack.len() - 1);
                    let entry = node.entry.and_then(|id| index.entry(id));
                    self.entry(out, entry.as_ref(), node.kind, &indent, &name, detail)?;
                    if node.children > 0 {
                        stack.push(tree.list(node.id, &options).nodes.into_iter());
                    }
                } else {
                    stack.pop();
                }
            }
        } else if self.options.sort.is_none() && !self.options.reverse {
            for entry in shown.entries() {
                self.line(out, index, &entry, detail)?;
            }
        } else {
            let mut entries: Vec<_> = shown.entries().collect();
            let order = |a: &EntryInfo, b: &EntryInfo| -> Ordering {
                match self.options.sort {
                    Some(Sort::Name) => a.name.cmp(&b.name),
                    Some(Sort::Size) => a.size.cmp(&b.size).then_with(|| a.name.cmp(&b.name)),
                    Some(Sort::Date) => a
                        .modified
                        .cmp(&b.modified)
                        .then_with(|| a.name.cmp(&b.name)),
                    None => a.id.0.cmp(&b.id.0),
                }
            };
            entries.sort_unstable_by(|a, b| {
                let cmp = order(a, b).then_with(|| a.id.0.cmp(&b.id.0));
                if self.options.reverse {
                    cmp.reverse()
                } else {
                    cmp
                }
            });
            for entry in &entries {
                self.line(out, index, entry, detail)?;
            }
        }
        if detail {
            let info = shown.totals();
            let bytes = self.amount(info.unpacked_size);
            let ratio = info
                .packed_size
                .and_then(|packed| ratio(packed, info.unpacked_size))
                .map(|ratio| format!("{ratio} packed"))
                .or_else(|| {
                    info.ratio
                        .map(|ratio| format!("{:.1}% archive", ratio * 100.0))
                })
                .unwrap_or_else(|| "ratio unavailable".into());
            writeln!(
                out,
                "\n{}, {}, {}, {bytes} total, {ratio}",
                count(info.entries, "entry", "entries"),
                count(info.files, "file", "files"),
                count(info.directories, "directory", "directories")
            )?;
        }
        Ok(())
    }

    fn line(
        &self,
        out: &mut dyn Write,
        index: &ArchiveIndex,
        entry: &EntryInfo,
        detail: bool,
    ) -> Result<()> {
        let Some(template) = &self.lines else {
            return self.flat(out, entry, detail);
        };
        xc_core::check_interrupt()?;
        // As `write_names` gives them.
        let name = index.path_on_disk(entry);
        let name = name.as_os_str().as_encoded_bytes();
        Ok(template.write(out, entry, name, self.options.null)?)
    }

    fn flat(&self, out: &mut dyn Write, entry: &EntryInfo, detail: bool) -> Result<()> {
        xc_core::check_interrupt()?;
        self.entry(
            out,
            Some(entry),
            entry.kind,
            "",
            &label(&entry.name, entry.kind),
            detail,
        )
    }

    fn amount(&self, size: u64) -> String {
        if self.human {
            progress::amount(size)
        } else {
            size.to_string()
        }
    }

    fn entry(
        &self,
        out: &mut dyn Write,
        entry: Option<&EntryInfo>,
        kind: EntryKind,
        indent: &str,
        name: &str,
        detail: bool,
    ) -> Result<()> {
        let mode = entry.and_then(|e| e.mode);
        let prefix = if detail {
            let (owner_width, size_width, date_width) = self.columns();
            let owner = entry.map(owner).unwrap_or_else(|| "-".into());
            let owner = console::truncate_str(&owner, owner_width, "~");
            let size = entry
                .map(|entry| self.amount(entry.size))
                .unwrap_or_else(|| "-".into());
            let packed = entry
                .and_then(|e| e.packed_size)
                .map(|size| self.amount(size))
                .unwrap_or_else(|| "-".into());
            let percent = entry
                .and_then(|e| ratio(e.packed_size?, e.size))
                .unwrap_or_else(|| "-".into());
            let date = entry
                .and_then(|e| e.modified)
                .and_then(|time| date(time, false))
                .unwrap_or_else(|| "-".into());
            let date = &date[..date.len().min(date_width)];
            let padding = owner_width.saturating_sub(console::measure_text_width(&owner));
            format!(
                "{} {owner}{} {:>size_width$} {:>size_width$} {:>7} {:<date_width$}",
                permissions(kind, mode),
                " ".repeat(padding),
                size,
                packed,
                percent,
                date
            )
        } else {
            String::new()
        };
        let target = entry
            .and_then(|e| e.link_target.as_deref())
            .filter(|_| detail);
        let full = match target {
            Some(target) => format!("{name} -> {}", safe(target)),
            None => name.to_owned(),
        };
        self.row(out, &prefix, indent, &full, kind, mode)?;
        Ok(())
    }

    fn row(
        &self,
        out: &mut dyn Write,
        prefix: &str,
        indent: &str,
        name: &str,
        kind: EntryKind,
        mode: Option<u32>,
    ) -> io::Result<()> {
        if !prefix.is_empty() {
            write!(out, "{prefix} ")?;
        }
        let available = self.width.map(|width| {
            width
                .saturating_sub(
                    console::measure_text_width(prefix) + usize::from(!prefix.is_empty()),
                )
                .max(8)
        });
        let indent = available.map_or(indent, |width| {
            &indent[..indent.len().min(width.saturating_sub(6))]
        });
        let text = available
            .map(|width| console::truncate_str(name, width - indent.len(), "~"))
            .unwrap_or(std::borrow::Cow::Borrowed(name));
        writeln!(
            out,
            "{indent}{}",
            self.colours.paint(
                &text,
                name.split_once(" -> ").map_or(name, |(name, _)| name),
                kind,
                mode
            )
        )
    }
}

pub fn safe(value: &str) -> String {
    let mut result = String::new();
    for c in value.chars() {
        if c.is_control() || matches!(c,'\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
            result.extend(c.escape_default());
        } else {
            result.push(c);
        }
    }
    result
}

fn label(name: &str, kind: EntryKind) -> String {
    let mut name = safe(name);
    if kind == EntryKind::Directory && !name.ends_with('/') {
        name.push('/');
    }
    name
}
fn ratio(packed: u64, size: u64) -> Option<String> {
    (size != 0).then(|| format!("{:.1}%", packed as f64 / size as f64 * 100.0))
}

fn count(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}
fn owner(entry: &EntryInfo) -> String {
    let user = entry
        .user
        .as_deref()
        .filter(|name| !name.is_empty())
        .map(safe)
        .or_else(|| entry.uid.map(|n| n.to_string()));
    let group = entry
        .group
        .as_deref()
        .filter(|name| !name.is_empty())
        .map(safe)
        .or_else(|| entry.gid.map(|n| n.to_string()));
    match (user, group) {
        (None, None) => "-".into(),
        (user, group) => format!(
            "{}/{}",
            user.as_deref().unwrap_or("-"),
            group.as_deref().unwrap_or("-")
        ),
    }
}
fn permissions(kind: EntryKind, mode: Option<u32>) -> String {
    let mut result = String::from(match kind {
        EntryKind::Directory => 'd',
        EntryKind::Symlink => 'l',
        EntryKind::Hardlink => 'h',
        EntryKind::File => '-',
        _ => '?',
    });
    let Some(mode) = mode else {
        result.push_str("?????????");
        return result;
    };
    for (shift, special, letter) in [(6, 0o4000, 's'), (3, 0o2000, 's'), (0, 0o1000, 't')] {
        result.push(if mode & (4 << shift) != 0 { 'r' } else { '-' });
        result.push(if mode & (2 << shift) != 0 { 'w' } else { '-' });
        let executable = mode & (1 << shift) != 0;
        result.push(if mode & special != 0 {
            if executable {
                letter
            } else {
                letter.to_ascii_uppercase()
            }
        } else if executable {
            'x'
        } else {
            '-'
        });
    }
    result
}
/// A time in UTC, to the minute as `YYYY-MM-DD HH:MM`, or to the second as RFC 3339.
pub fn date(time: Timestamp, exact: bool) -> Option<String> {
    #[allow(clippy::useless_conversion)] // time_t can be narrower than i64 on 32-bit targets.
    let seconds: libc::time_t = time.seconds.try_into().ok()?;
    let mut tm = std::mem::MaybeUninit::uninit();
    // SAFETY: gmtime_r receives a valid time value and storage for its result.
    if unsafe { libc::gmtime_r(&seconds, tm.as_mut_ptr()) }.is_null() {
        return None;
    }
    let tm = unsafe { tm.assume_init() };
    let year = tm.tm_year.checked_add(1900)?;
    (0..=9999).contains(&year).then(|| {
        if exact {
            return format!(
                "{year:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
                tm.tm_mon + 1,
                tm.tm_mday,
                tm.tm_hour,
                tm.tm_min,
                tm.tm_sec
            );
        }
        format!(
            "{year:04}-{:02}-{:02} {:02}:{:02}",
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min
        )
    })
}

#[derive(Default)]
struct Colours(Vec<(String, String)>);

impl Colours {
    fn detect(tty: bool) -> Self {
        if theme::detect(tty).depth == theme::Depth::None {
            return Self::default();
        }
        let vars = std::env::var("LS_COLORS").unwrap_or_default();
        Self(
            vars.split(':')
                .filter_map(|rule| {
                    let (key, value) = rule.split_once('=')?;
                    value
                        .bytes()
                        .all(|b| b.is_ascii_digit() || b == b';')
                        .then(|| (key.into(), value.into()))
                })
                .collect(),
        )
    }
    fn paint(&self, text: &str, name: &str, kind: EntryKind, mode: Option<u32>) -> String {
        let get = |key: &str| {
            self.0
                .iter()
                .rev()
                .find(|(rule, _)| rule == key)
                .map(|(_, s)| s.as_str())
        };
        let key = match (kind, mode.unwrap_or(0)) {
            (EntryKind::Directory, mode) if mode & 0o1002 == 0o1002 && get("tw").is_some() => "tw",
            (EntryKind::Directory, mode) if mode & 2 != 0 && get("ow").is_some() => "ow",
            (EntryKind::Directory, mode) if mode & 0o1000 != 0 && get("st").is_some() => "st",
            (EntryKind::Directory, _) => "di",
            (EntryKind::Symlink, _) => "ln",
            (EntryKind::File, mode) if mode & 0o4000 != 0 && get("su").is_some() => "su",
            (EntryKind::File, mode) if mode & 0o2000 != 0 && get("sg").is_some() => "sg",
            (EntryKind::File, mode) if mode & 0o111 != 0 && get("ex").is_some() => "ex",
            _ => "fi",
        };
        let colour = (key == "fi")
            .then(|| {
                self.0.iter().rev().find_map(|(key, value)| {
                    name.ends_with(key.strip_prefix('*')?)
                        .then_some(value.as_str())
                })
            })
            .flatten()
            .or_else(|| get(key));
        match colour {
            Some(colour) if !colour.is_empty() => format!("\x1b[{colour}m{text}\x1b[0m"),
            _ => text.to_owned(),
        }
    }
}

struct RawStream {
    name: String,
    size: u64,
    packed: u64,
    filter: xc_core::codec::Filter,
}
fn raw_stream(path: &Path, error: &xc_core::Error) -> Result<Option<RawStream>> {
    let Some(stream) = error.downcast_ref::<xc_core::archive::NonTarStream>() else {
        return Ok(None);
    };
    if path == Path::new("-") {
        return Ok(None);
    }
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Ok(None);
    }
    let size = xc_core::copy(
        &mut stream.0.reader(io::BufReader::new(file))?,
        &mut io::sink(),
    )?;
    let leaf = path.file_name().unwrap_or_default();
    let name = crate::extract::without_suffix(leaf, stream.0.suffixes().iter().copied())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| format!("{}.out", leaf.to_string_lossy()));
    Ok(Some(RawStream {
        name,
        size,
        packed: metadata.len(),
        filter: stream.0,
    }))
}

pub fn show_raw(path: &Path, error: &xc_core::Error, no_pager: bool) -> Result<bool> {
    let Some(raw) = raw_stream(path, error)? else {
        return Ok(false);
    };
    crate::pager::automatic(no_pager, |out| {
        writeln!(
            out,
            "{}  {} bytes  {} bytes packed",
            safe(&raw.name),
            raw.size,
            raw.packed
        )?;
        Ok(())
    })?;
    Ok(true)
}

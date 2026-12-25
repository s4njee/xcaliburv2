//! `ls`, `find` and `diff`. They read the catalog and change nothing.

use crate::cli::{self, Options};
use crate::output::{self, clean, count, size};
use crate::{filter, open};
use serde::Serialize;
use std::ffi::OsString;
use std::io::{self, BufWriter, ErrorKind, IsTerminal, Write};
use std::path::Path;
use std::process::ExitCode;
use xb_core::browse::{Catalog, Change, Difference, Found, Node, Query, parse_digest};
use xb_core::job::{Error, Result};
use xb_core::select::Patterns;
use xb_core::snapshots::{self, Filter, Summary};
use xb_format::snapshot::EntryType;

/// Standard output for lists of any length. When nobody reads it any more,
/// such as after `| head`, the command is done.
struct Out(BufWriter<io::Stdout>);

impl Out {
    fn new() -> Self {
        Self(BufWriter::with_capacity(64 << 10, io::stdout()))
    }

    fn done(result: io::Result<()>) -> Result<()> {
        match result {
            Err(error) if error.kind() == ErrorKind::BrokenPipe => std::process::exit(0),
            result => Ok(result?),
        }
    }

    fn text(&mut self, text: &str) -> Result<()> {
        Self::done(self.0.write_all(text.as_bytes()))
    }

    fn line(&mut self, line: &str) -> Result<()> {
        self.text(line)?;
        self.text("\n")
    }

    /// An item of a JSON array. `first` is true before the first one.
    fn item(&mut self, first: &mut bool, value: &impl Serialize) -> Result<()> {
        self.text(if *first { "" } else { ",\n" })?;
        *first = false;
        let text = serde_json::to_string(value)?;
        self.text(&text)
    }

    fn finish(mut self) -> Result<()> {
        Self::done(self.0.flush())
    }
}

/// Open the repository, choose snapshots and read what the catalog lacks.
fn catalog(
    options: &Options,
    filter: &Filter,
    choose: impl FnOnce(Vec<Summary>) -> Result<Vec<Summary>>,
) -> Result<(Catalog, Vec<Summary>)> {
    let (access, repo) = open(options)?;
    let caches = access.caches(&repo).ok();
    let all = snapshots::list(&repo, caches.as_ref())?;
    let mut fitting = all.clone();
    fitting.retain(|snapshot| filter.matches(snapshot));
    let chosen = choose(fitting)?;
    let mut catalog = Catalog::open(caches.as_ref())?;
    let live = !options.json && !options.quiet && io::stderr().is_terminal();
    catalog.sync(&repo, &all, &chosen, &mut |done, total| {
        if live {
            eprint!("\r\x1b[KReading lists of files: {done} of {total}");
            if done == total {
                eprint!("\r\x1b[K");
            }
        }
    })?;
    Ok((catalog, chosen))
}

fn shown(path: &Path) -> String {
    clean(&path.to_string_lossy())
}

fn time(ns: i64) -> String {
    jiff::Timestamp::from_nanosecond(ns.into()).map_or_else(
        |_| "-".into(),
        |time| {
            let time = time.to_zoned(jiff::tz::TimeZone::system());
            time.strftime("%Y-%m-%d %H:%M:%S").to_string()
        },
    )
}

fn mode(node: &Node) -> String {
    let kind = match node.kind {
        EntryType::File | EntryType::Hardlink => '-',
        EntryType::Dir => 'd',
        EntryType::Symlink => 'l',
        EntryType::Fifo => 'p',
        EntryType::Char => 'c',
        EntryType::Block => 'b',
    };
    let mut text = String::from(kind);
    for (shift, special, letter) in [(6, 0o4000, 's'), (3, 0o2000, 's'), (0, 0o1000, 't')] {
        let bits = node.mode >> shift;
        text.push(if bits & 4 != 0 { 'r' } else { '-' });
        text.push(if bits & 2 != 0 { 'w' } else { '-' });
        text.push(match (node.mode & special != 0, bits & 1 != 0) {
            (true, true) => letter,
            (true, false) => letter.to_ascii_uppercase(),
            (false, true) => 'x',
            (false, false) => '-',
        });
    }
    text
}

fn is_file(node: &Node) -> bool {
    matches!(node.kind, EntryType::File | EntryType::Hardlink)
}

fn long(node: &Node) -> String {
    let owner = |name: &Option<xb_core::job::JobPath>, id: u32| {
        name.as_ref()
            .map_or_else(|| id.to_string(), |name| shown(&name.0))
    };
    let target = node.target.as_ref();
    format!(
        "{} {:8} {:8} {:>10} {} {}{}",
        mode(node),
        owner(&node.user, node.uid),
        owner(&node.group, node.gid),
        if is_file(node) {
            size(node.size)
        } else {
            "-".into()
        },
        time(node.mtime_ns),
        shown(&node.path.0),
        target.map_or_else(String::new, |target| format!(" -> {}", shown(&target.0))),
    )
}

pub fn ls(args: &cli::Ls, options: &Options) -> Result<ExitCode> {
    let filter = filter(&args.select)?;
    let (catalog, chosen) = catalog(options, &filter, |found| {
        Ok(vec![snapshots::resolve(&found, &args.snapshot)?.clone()])
    })?;
    let mut out = Out::new();
    let mut first = true;
    if options.json {
        out.text("[")?;
    }
    catalog.list(&chosen[0].id, &args.place, args.recursive, &mut |node| {
        if options.json {
            out.item(&mut first, &node)
        } else if args.long {
            out.line(&long(&node))
        } else {
            out.line(&shown(&node.path.0))
        }
    })?;
    if options.json {
        out.line("]")?;
    }
    out.finish()?;
    Ok(ExitCode::SUCCESS)
}

fn query(args: &cli::Find) -> Result<Query> {
    let time = |text: &Option<String>| -> Result<Option<i64>> {
        let time = text.as_deref().map(snapshots::parse_time).transpose()?;
        Ok(time.map(|time| time.as_second()))
    };
    let query = Query {
        patterns: Patterns::new(
            args.patterns
                .iter()
                .map(|pattern| (&**pattern, args.ignore_case)),
        )?,
        b3: args
            .hash
            .as_deref()
            .map(parse_digest)
            .transpose()
            .map_err(|error| Error::invalid_request(error.to_string()))?,
        kind: args.r#type.map(|kind| match kind {
            cli::Type::File => EntryType::File,
            cli::Type::Dir => EntryType::Dir,
            cli::Type::Symlink => EntryType::Symlink,
        }),
        min_size: args.min_size,
        max_size: args.max_size,
        newer: time(&args.newer)?,
        older: time(&args.older)?,
    };
    Ok(query)
}

fn short(id: &str) -> &str {
    let random = id.split_once('-').map_or(id, |(_, random)| random);
    random.get(..8).unwrap_or(random)
}

pub fn find(args: &cli::Find, options: &Options) -> Result<ExitCode> {
    let query = query(args)?;
    let filter = filter(&args.select)?;
    let (catalog, chosen) = catalog(options, &filter, |mut found| {
        if !args.snapshot.is_empty() {
            let mut named = Vec::new();
            for name in &args.snapshot {
                named.push(snapshots::resolve(&found, name)?.id.clone());
            }
            found.retain(|snapshot| named.contains(&snapshot.id));
        }
        Ok(found)
    })?;
    let mut out = Out::new();
    let mut first = true;
    if options.json {
        out.text("[")?;
    }
    let mut before: Option<(String, OsString)> = None;
    catalog.find(&chosen, &query, &mut |found: Found| {
        if options.json {
            return out.item(&mut first, &found);
        }
        let node = &found.node;
        // Versions of one file go below its name.
        let place = (found.host.clone(), node.path.0.clone().into_os_string());
        if before.as_ref() != Some(&place) {
            let host = clean(&found.host);
            out.line(&format!("{} on {host}", shown(&node.path.0)))?;
            before = Some(place);
        }
        let ids = &found.snapshots;
        let (oldest, newest) = (short(&ids[0]), short(&ids[ids.len() - 1]));
        let which = if ids.len() == 1 {
            format!("in {oldest}")
        } else {
            format!("in {} snapshots, {oldest} to {newest}", ids.len())
        };
        out.line(&format!(
            "  {} {:>10}  {which}",
            time(node.mtime_ns),
            if is_file(node) {
                size(node.size)
            } else {
                "-".into()
            }
        ))
    })?;
    if options.json {
        out.line("]")?;
    } else if before.is_none() && !options.quiet {
        eprintln!(
            "Nothing found in {}",
            count(chosen.len() as u64, "snapshot")
        );
    }
    out.finish()?;
    Ok(ExitCode::SUCCESS)
}

#[derive(Default, Serialize)]
struct Totals {
    added: u64,
    added_bytes: u64,
    removed: u64,
    removed_bytes: u64,
    content: u64,
    metadata: u64,
    r#type: u64,
}

impl Totals {
    fn add(&mut self, difference: &Difference) {
        let bytes = |node: &Option<Node>| node.as_ref().map_or(0, |node| node.size);
        match difference.change {
            Change::Added => {
                self.added += 1;
                self.added_bytes += bytes(&difference.new);
            }
            Change::Removed => {
                self.removed += 1;
                self.removed_bytes += bytes(&difference.old);
            }
            Change::Content => self.content += 1,
            Change::Metadata => self.metadata += 1,
            Change::Type => self.r#type += 1,
        }
    }
}

fn changed(difference: &Difference) -> String {
    let path = shown(difference.path());
    let sizes = match (&difference.old, &difference.new) {
        (Some(old), Some(new)) if is_file(old) && is_file(new) && old.size != new.size => {
            format!(" ({} to {})", size(old.size), size(new.size))
        }
        (Some(node), None) | (None, Some(node)) if is_file(node) => {
            format!(" ({})", size(node.size))
        }
        _ => String::new(),
    };
    let sign = match difference.change {
        Change::Added => '+',
        Change::Removed => '-',
        Change::Content => 'M',
        Change::Metadata => 'U',
        Change::Type => 'T',
    };
    format!("{sign} {path}{sizes}")
}

pub fn diff(args: &cli::Diff, options: &Options) -> Result<ExitCode> {
    let filter = filter(&args.select)?;
    let (catalog, chosen) = catalog(options, &filter, |found| {
        [&args.old, &args.new]
            .into_iter()
            .map(|name| snapshots::resolve(&found, name).cloned())
            .collect()
    })?;
    let mut out = Out::new();
    let mut first = true;
    let mut totals = Totals::default();
    let (old, new) = (&chosen[0].id, &chosen[1].id);
    if options.json {
        let ids = serde_json::json!({"old": old, "new": new}).to_string();
        out.text(ids.trim_end_matches('}'))?;
        out.text(",\"changes\":[")?;
    }
    catalog.diff(old, new, &args.place, &mut |difference| {
        totals.add(&difference);
        if options.json {
            out.item(&mut first, &difference)
        } else if difference.change == Change::Metadata && !args.metadata {
            Ok(())
        } else {
            out.line(&changed(&difference))
        }
    })?;
    if options.json {
        let totals = serde_json::to_string(&totals)?;
        out.line(&format!("],\"summary\":{totals}}}"))?;
    } else if !options.quiet {
        out.line(&format!(
            "{} added, {} removed, {} with other content, {} of another type",
            totals.added, totals.removed, totals.content, totals.r#type
        ))?;
        out.line(&format!(
            "{} added, {} removed",
            output::size(totals.added_bytes),
            output::size(totals.removed_bytes)
        ))?;
        if totals.metadata > 0 {
            let hint = if args.metadata {
                ""
            } else {
                ". --metadata lists them"
            };
            out.line(&format!(
                "{} with only another time, owner, mode or attribute{hint}",
                totals.metadata
            ))?;
        }
    }
    out.finish()?;
    Ok(ExitCode::SUCCESS)
}

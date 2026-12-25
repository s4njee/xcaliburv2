//! `xs diff A B` (UX-U19): how two folders or files differ, in words.
//!
//! It is a dry run of `xs -a --delete A/ B/`, whose list of changes is read back.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::io::Write as _;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::cli::{self, Cli};
use crate::plan::{self, Failure};

const HELP: &str = "usage: xs diff [options] A B

Say how two folders, or two files, differ. Either may be on another computer (HOST:PATH).
Nothing is changed. A and A/ mean the same here: what is in the folder.

  -c, --checksum   compare the contents of every file. Without it, files of the same size and
                   time count as the same, and those of another time are only named
  -v, --verbose    name everything; otherwise the first 20 of each kind
      --json       one JSON object with everything
      --exclude=PATTERN, --gitignore, -e COMMAND and the like, as for a copy; -A, -X and -H
                   also compare ACLs, attributes and hard links

The exit code is 0 when they are the same, 1 when they differ, and more when they could not be
compared, or not all of them (23).

To copy a folder called diff, write it as ./diff";

/// Names to show of each kind without `-v`.
const SHOWN: usize = 20;
const SAME: i32 = 0;
const DIFFERENT: i32 = 1;
/// Trouble that a copy ends with 1 for, which here means a difference.
const TROUBLE: i32 = 2;

fn usage(text: impl Into<String>) -> Failure {
    (TROUBLE, text.into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    OnlyA,
    OnlyB,
    Type,
    Content,
    /// The size is the same and the time is not; the contents were not compared.
    Time,
    Metadata,
}

impl Kind {
    const ALL: [Kind; 6] = [Kind::OnlyA, Kind::OnlyB, Kind::Type, Kind::Content, Kind::Time, Kind::Metadata];

    fn words(self) -> &'static str {
        match self {
            Kind::OnlyA => "only in A",
            Kind::OnlyB => "only in B",
            Kind::Type => "of another kind, such as a file and a folder",
            Kind::Content => "content differs",
            Kind::Time => "same size, another time (-c compares the contents)",
            Kind::Metadata => "metadata differs",
        }
    }

    fn field(self) -> &'static str {
        ["only_in_a", "only_in_b", "type_differs", "content_differs", "time_differs", "metadata_differs"][self as usize]
    }
}

/// What differs about an entry, by the letters of rsync's code.
pub(crate) fn attributes(code: &str) -> Vec<&'static str> {
    const NAMES: [(usize, char, &str); 8] = [
        (4, 't', "time"),
        (5, 'p', "permissions"),
        (6, 'o', "owner"),
        (7, 'g', "group"),
        (9, 'a', "ACL"),
        (10, 'x', "attributes"),
        (11, 'f', "flags"),
        (4, 'T', "time"),
    ];
    NAMES.iter().filter(|(at, letter, _)| code.as_bytes().get(*at) == Some(&(*letter as u8))).map(|(_, _, name)| *name).collect()
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Differences {
    /// Each name and, for `Metadata`, what differs.
    of: BTreeMap<Kind, BTreeMap<Vec<u8>, Vec<&'static str>>>,
    /// The destination of the dry run is not there.
    no_b: bool,
}

fn bare(name: &[u8]) -> Vec<u8> {
    name.strip_suffix(b"/").unwrap_or(name).to_vec()
}

impl Differences {
    fn read(changes: &[&str]) -> Differences {
        let mut found = Differences::default();
        for change in changes {
            let (code, name) = (plan::code(change), plan::unescape(plan::name(change)));
            let bytes = code.as_bytes();
            let kind = if plan::deletes(change) {
                Kind::OnlyB
            } else if code.ends_with("+++++++++") {
                found.no_b |= name == b"./";
                Kind::OnlyA
            } else if bytes.get(2) == Some(&b'c') || bytes.get(3) == Some(&b's') {
                Kind::Content
            } else if bytes.first().is_some_and(|c| b"<>".contains(c)) {
                Kind::Time
            } else {
                Kind::Metadata
            };
            let what = if kind == Kind::Metadata { attributes(code) } else { Vec::new() };
            if kind == Kind::Metadata && what.is_empty() {
                continue;
            }
            found.of.entry(kind).or_default().insert(name, what);
        }
        found
    }

    /// What seems to be only in A, but for what is inside such a folder.
    fn new_in_a(&self) -> Vec<Vec<u8>> {
        let mut new: Vec<Vec<u8>> = Vec::new();
        // A folder comes right before what is in it, and its name ends in `/`.
        let mut folder: Option<&[u8]> = None;
        for name in self.of.get(&Kind::OnlyA).into_iter().flat_map(|names| names.keys()) {
            if folder.is_some_and(|folder| name.starts_with(folder)) {
                continue;
            }
            folder = name.ends_with(b"/").then_some(name);
            new.push(bare(name));
        }
        new
    }

    /// `names` are in B too, as something else: a file here and a folder there, for one. A dry
    /// run does not say what a new entry takes the place of.
    fn pair_types(&mut self, names: Vec<Vec<u8>>) {
        for name in names {
            for kind in [Kind::OnlyA, Kind::OnlyB] {
                self.of.entry(kind).or_default().retain(|other, _| bare(other) != name);
            }
            self.of.entry(Kind::Type).or_default().insert(name, Vec::new());
        }
        self.of.retain(|_, names| !names.is_empty());
    }

    fn text(&self, all: bool) -> String {
        let mut out = String::new();
        for (kind, names) in &self.of {
            let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
            names.values().flatten().for_each(|what| *counts.entry(what).or_default() += 1);
            let counts: Vec<String> =
                counts.iter().map(|(what, count)| format!("{what} {}", crate::output::fmt_num(*count as u64))).collect();
            let counts = if counts.is_empty() { String::new() } else { format!(": {}", counts.join(", ")) };
            let _ = writeln!(out, "{} ({}{counts})", kind.words(), crate::output::fmt_num(names.len() as u64));
            let shown = if all { names.len() } else { SHOWN };
            for (name, what) in names.iter().take(shown) {
                let what = if what.is_empty() { String::new() } else { format!("  ({})", what.join(", ")) };
                let _ = writeln!(out, "  {}{what}", plan::escape(name));
            }
            if names.len() > shown {
                let _ = writeln!(out, "  and {} more (-v names them)", crate::output::fmt_num((names.len() - shown) as u64));
            }
        }
        out
    }

    fn json(&self, complete: bool) -> String {
        let mut out = format!("{{\"same\":{},\"complete\":{complete}", self.of.is_empty() && complete);
        for kind in Kind::ALL {
            let empty = BTreeMap::new();
            let entries: Vec<String> = self
                .of
                .get(&kind)
                .unwrap_or(&empty)
                .iter()
                .map(|(name, what)| {
                    let path = crate::progress::json_string(name);
                    match kind {
                        Kind::Metadata => format!(
                            "{{\"path\":{path},\"differs\":[{}]}}",
                            what.iter().map(|what| format!("\"{}\"", what.to_lowercase())).collect::<Vec<_>>().join(",")
                        ),
                        _ => path,
                    }
                })
                .collect();
            let _ = write!(out, ",\"{}\":[{}]", kind.field(), entries.join(","));
        }
        out + "}"
    }
}

/// Options that would hide a difference, or do something besides comparing.
fn refuse(cli: &Cli) -> Result<(), Failure> {
    let o = &cli.options;
    let refused = [
        (cli.paths.len() != 2, "compares two things: xs diff A B"),
        (o.update || o.ignore_existing || o.existing, "looks at every file, so it takes no -u, --existing or --ignore-existing"),
        (o.relative || o.files_from_set || cli.files_from.is_some(), "does not work with -R or --files-from"),
        (o.alt_dest != 0 || o.append != 0, "does not work with --link-dest and its like, or --append"),
        (
            o.remove_source || o.trash_request.is_some() || cli.mirror || cli.log_file.is_some() || cli.eject,
            "copies nothing, so it takes no options about what follows a copy",
        ),
        (crate::after::asked(cli) && !cli.remote_sudo, "copies nothing, so it takes no options about what follows a copy"),
    ];
    match refused.iter().find(|(refused, _)| *refused) {
        Some((_, why)) => Err(usage(format!("diff {why}"))),
        None => Ok(()),
    }
}

/// Both sides as the dry run needs them: a folder with a `/`, for what is in it.
fn sides(paths: &[OsString]) -> Result<Vec<OsString>, Failure> {
    let mut lone = false;
    for path in paths.iter().filter(|path| !cli::parse_remote(path).remote) {
        let found = Path::new(path)
            .metadata()
            .map_err(|error| usage(format!("{}: {}", path.to_string_lossy(), crate::errors::describe(&error))))?;
        lone |= !found.is_dir();
    }
    let folder = |path: &OsString| {
        let mut path = path.clone();
        // HOST: alone is the home folder there.
        if path.as_bytes().ends_with(b":") {
            path.push(".");
        }
        if !path.as_bytes().ends_with(b"/") {
            path.push(OsStr::new("/"));
        }
        path
    };
    if lone && paths.iter().any(|path| !cli::parse_remote(path).remote && Path::new(path).is_dir()) {
        return Err(usage("one is a folder and the other is not"));
    }
    Ok(if lone { paths.to_vec() } else { paths.iter().map(folder).collect() })
}

fn compare(args: &[OsString]) -> Result<i32, Failure> {
    let mut args = args.to_vec();
    let end = args.iter().position(|arg| arg == "--").unwrap_or(args.len());
    let json = args[..end].iter().position(|arg| arg == "--json").map(|at| args.remove(at)).is_some();
    let preset = ["-a", "--delete"].map(OsString::from);
    let all: Vec<OsString> = preset.into_iter().chain(args).collect();
    let mut cli = plan::usable(&all, "diff").map_err(|(_, text)| usage(text))?;
    refuse(&cli)?;
    cli.paths = sides(&cli.paths)?;
    let verbose = cli.verbose > 0;
    let (code, text) = plan::dry_run(&all, &cli)?;
    if !matches!(code, 0 | 23 | 24) {
        // The run has said why.
        return Err((if code == DIFFERENT { TROUBLE } else { code }, String::new()));
    }
    let mut found = Differences::read(&plan::changes(&text));
    if found.no_b {
        return Err(usage(format!("{} is not there", cli.paths[1].to_string_lossy())));
    }
    let complete = code != 23;
    if cli.paths[1].as_bytes().ends_with(b"/") {
        let new = found.new_in_a();
        let there = plan::present(&cli, &new)?;
        found.pair_types(new.into_iter().filter(|name| there.contains(name)).collect());
    }
    if json {
        print(&(found.json(complete) + "\n"));
    } else if found.of.is_empty() && complete {
        print("No differences.\n");
    } else {
        print(&found.text(verbose));
    }
    if !complete {
        return Err((code, "not everything could be compared".into()));
    }
    Ok(if found.of.is_empty() { SAME } else { DIFFERENT })
}

/// A reader that has seen enough is no error.
fn print(text: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(text.as_bytes()).and_then(|()| out.flush());
}

/// `xs diff …`. The exit code.
pub fn run(args: &[OsString]) -> i32 {
    if args.is_empty() || args.iter().take_while(|arg| *arg != "--").any(|arg| arg == "--help") {
        println!("{HELP}");
        return if args.is_empty() { TROUBLE } else { SAME };
    }
    crate::backup::finish(compare(args))
}

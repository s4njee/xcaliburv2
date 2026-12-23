//! `xs mv` (UX-U8): move files here or to another computer.
//!
//! On one filesystem, what the destination lacks is renamed. The rest is copied by a child
//! run (`--moving=copy`), and a second one (`--moving=check`, `transfer::moving`) compares both
//! ends by content, puts the copy on the disk, and only then removes the source.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::backup::{finish, options, parse, Failure};
use crate::cli::{self, Cli};
use crate::source_guard::weakly_canonical;
use crate::trash::run::{is_trash, Had};
use crate::watch::Runner;

const HELP: &str = "usage: xs mv [options] SRC... DST

Move files and folders, here or to or from another computer (HOST:PATH). On one disk they are
renamed. Otherwise they are copied, the copy is read back, compared with the source and written
out to the disk, and only then is the source removed. When something could not be copied or
compared, its source stays; run the command again to go on.

  SRC... DST    as in a copy: SRC moves the file or folder into DST, SRC/ only what is in it,
                and DST is made if it is not there. xs mv photos new makes new/photos;
                xs mv photos/ new/ gives the folder a new name, but leaves an empty photos

A file that is in DST already is replaced, as in a copy, unless the options say otherwise
(-u, --ignore-existing, or --trash to keep the old one). Folders are merged. One of the same
size and time but with other contents is left where it is; -c finds and replaces those.

It takes xs's options for a copy, and copies as -aHAX does. What --exclude, --max-size and the
like leave out stays in the source. With -n nothing is moved.

To copy a folder called mv, write it as ./mv";

/// What the copy is made with, before the user's own options.
const PRESET: [&str; 4] = ["-aH", "-A", "-X", "--no-fallback"];

/// Options that say nothing about which files are moved or how they end up, so that a rename
/// does the same as a copy.
const PLAIN: [&str; 13] =
    ["-a", "-v", "-vv", "-q", "-P", "-av", "-aP", "--archive", "--verbose", "--quiet", "--progress", "--no-progress", "--trash"];

fn usage(text: impl Into<String>) -> Failure {
    (1, text.into())
}

pub fn run(args: &[OsString]) -> i32 {
    if args.is_empty() || args.iter().take_while(|arg| *arg != "--").any(|arg| arg == "--help") {
        println!("{HELP}");
        return i32::from(args.is_empty());
    }
    finish(make(args))
}

/// What cannot be moved with.
fn refuse(cli: &Cli) -> Result<(), Failure> {
    let o = &cli.options;
    let refused = [
        (
            cli.server || cli.install.is_some() || cli.upgrade || cli.version || o.list_only,
            "needs what to move and where to: xs mv [options] SRC... DST (a folder called mv is ./mv)",
        ),
        (o.del, "deletes nothing from the destination, so it takes no --delete"),
        (o.remove_source, "removes the source by itself, without --remove-source-files"),
        (o.alt_dest != 0, "does not work with --link-dest, --compare-dest or --copy-dest"),
        (
            o.copy_links || o.copy_unsafe_links || o.copy_dirlinks || o.keep_dirlinks,
            "moves links as links, so it takes no -L, -k, -K or --copy-unsafe-links",
        ),
        (o.append != 0, "does not work with --append"),
        (o.write_devices || o.copy_devices, "does not work with --write-devices or --copy-devices"),
        (o.relative || o.files_from_set || cli.files_from.is_some(), "does not work with -R or --files-from"),
        (o.journal || o.dest_index, "does not work with --journal or --dest-index"),
        (cli.watch, "does not work with --watch"),
        (crate::after::asked(cli), "does not work with --then, --snapshot-dest, --notify or --remote-sudo"),
    ];
    match refused.iter().find(|(refused, _)| *refused) {
        Some((_, why)) => Err(usage(format!("mv {why}"))),
        None => Ok(()),
    }
}

/// `SRC/`, `.` and `..`: what is in the folder, not the folder.
fn contents_only(source: &OsStr) -> bool {
    let bytes = source.as_bytes();
    bytes.ends_with(b"/") || bytes.ends_with(b"/.") || Path::new(source).file_name().is_none()
}

/// Whether `dest` is a folder, or is to be one for these sources.
fn into_folder(sources: &[OsString], dest: &OsStr) -> bool {
    Path::new(dest).is_dir()
        || dest.as_bytes().ends_with(b"/")
        || sources.len() > 1
        || contents_only(&sources[0])
        || Path::new(&sources[0]).symlink_metadata().is_ok_and(|meta| meta.is_dir())
}

/// Where the entry at `path` really is, without following it if it is a link.
fn place_of(path: &Path) -> io::Result<PathBuf> {
    let parent = path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."));
    Ok(parent.canonicalize()?.join(path.file_name().unwrap_or_default()))
}

/// Refuse what would move a folder into itself or a file onto itself.
fn check_places(sources: &[OsString], dest: &OsStr, folder: bool) -> Result<(), Failure> {
    let fail = |path: &OsStr, error: io::Error| (23, format!("{}: {}", path.to_string_lossy(), crate::errors::describe(&error)));
    let real = weakly_canonical(Path::new(dest)).map_err(|error| fail(dest, error))?;
    for source in sources {
        let path = Path::new(source);
        let name = source.to_string_lossy();
        let whole = contents_only(source);
        let from = if whole { path.canonicalize() } else { place_of(path) }.map_err(|error| fail(source, error))?;
        let to = if whole || !folder { real.clone() } else { real.join(from.file_name().unwrap_or_default()) };
        let meta = from.symlink_metadata().map_err(|error| fail(source, error))?;
        let same = |to: &Path| {
            to.symlink_metadata()
                .is_ok_and(|other| (other.dev(), other.ino()) == (meta.dev(), meta.ino()) && (meta.is_dir() || meta.nlink() == 1))
        };
        if from == to || same(&to) {
            return Err(usage(format!("{name} is there already: the source and the destination are the same")));
        }
        if meta.is_dir() && to.starts_with(&from) {
            return Err(usage(format!("cannot move {name} into itself")));
        }
        // `a/b/a` into the folder of `a` would take the place of a folder that it is in.
        let ancestor = match from.strip_prefix(&to) {
            Ok(below) if whole => below.components().next().is_some_and(|first| from.join(first).symlink_metadata().is_ok()),
            Ok(_) => true,
            Err(_) => false,
        };
        if ancestor {
            return Err(usage(format!("cannot move {name} over a folder that it is in; move it elsewhere first")));
        }
    }
    Ok(())
}

/// Renames what can be, and counts it.
struct Renames {
    moved: usize,
    verbose: bool,
}

impl Renames {
    /// Move `from` to `to` if nothing is there, or what is in it if both are folders. What
    /// stays is for the copy.
    fn entry(&mut self, from: &Path, to: &Path) {
        let Ok(meta) = from.symlink_metadata() else { return };
        match to.symlink_metadata() {
            Ok(there) if there.is_dir() && meta.is_dir() => self.contents(from, to, &meta, false),
            Ok(_) => {}
            Err(_) => {
                if crate::ffi::rename_new(from, to).is_ok() {
                    self.moved += 1;
                    if self.verbose {
                        crate::output::info(&format!("renamed {}", crate::trash::run::shown(to)));
                    }
                }
            }
        }
    }

    fn contents(&mut self, from: &Path, to: &Path, meta: &fs::Metadata, top: bool) {
        let Ok(entries) = fs::read_dir(from).and_then(|entries| entries.collect::<io::Result<Vec<_>>>()) else { return };
        let before = self.moved;
        for entry in entries {
            // Each destination has a trash of its own (a copy leaves the source's out too).
            if !(top && is_trash(entry.file_name().as_bytes())) {
                self.entry(&entry.path(), &to.join(entry.file_name()));
            }
        }
        if self.moved > before {
            // The copy gives it to the destination.
            let had = Had::from(meta);
            let _ = crate::ffi::set_mtime(from, had.mtime, had.nanos, false);
        }
    }
}

fn rename(sources: &[OsString], dest: &OsStr, folder: bool, cli: &Cli) -> usize {
    let dest = Path::new(dest);
    let mut renames = Renames { moved: 0, verbose: cli.verbose > 0 };
    let parent = if folder { Some(dest) } else { dest.parent().filter(|parent| !parent.as_os_str().is_empty()) };
    if let Some(parent) = parent.filter(|parent| !parent.is_dir()) {
        let first = parent.ancestors().take_while(|dir| !dir.as_os_str().is_empty() && !dir.exists()).last().unwrap_or(parent);
        let above = parent.parent().is_none_or(|above| above.as_os_str().is_empty() || above.is_dir());
        let made = match (folder && above, cli.options.make_parents) {
            (true, _) => fs::create_dir(parent),
            (false, true) => fs::create_dir_all(parent),
            (false, false) => return 0,
        };
        // If not, the copy says why.
        if made.is_err() {
            return 0;
        }
        if !(folder && above) && cli.verbose >= 0 {
            crate::progress::eprint(&format!("xs: created the missing folder {}", first.display()));
        }
    }
    for source in sources {
        let path = Path::new(source);
        if contents_only(source) {
            if let Ok(meta) = path.metadata() {
                renames.contents(path, dest, &meta, true);
            }
        } else if folder {
            let name = path.file_name().unwrap_or_default();
            if !is_trash(name.as_bytes()) {
                renames.entry(path, &dest.join(name));
            }
        } else {
            renames.entry(path, dest);
        }
    }
    renames.moved
}

fn make(args: &[OsString]) -> Result<i32, Failure> {
    // Parsed as a run will parse it, so that what is wrong is said before anything is done.
    if ["--plan", "--apply", "--confirm"].iter().any(|name| !matches!(crate::plan::take(&mut args.to_vec(), name), Ok(None))) {
        return Err(usage("mv does not work with --plan, --apply or --confirm: -n moves nothing"));
    }
    let cli = parse("mv", args)?;
    refuse(&cli)?;
    let Some((dest, sources)) = cli.paths.split_last().filter(|(_, sources)| !sources.is_empty()) else {
        return Err(usage("mv needs what to move and where to: xs mv [options] SRC... DST (a folder called mv is ./mv)"));
    };
    let remote_dest = cli::parse_remote(dest).remote;
    let remote_sources = sources.iter().filter(|source| cli::parse_remote(source).remote).count();
    if (remote_dest && remote_sources > 0) || (remote_sources > 0 && remote_sources < sources.len()) {
        return Err(usage("mv works to or from another computer, not between two others"));
    }
    if remote_sources == 0 {
        if let Some(missing) = sources.iter().find(|source| Path::new(source).symlink_metadata().is_err()) {
            return Err((23, format!("{}: No such file or directory; nothing was moved", missing.to_string_lossy())));
        }
    }
    let quiet = cli.verbose < 0;
    let say = |text: String| {
        if !quiet {
            crate::progress::eprint(&format!("xs: {text}"));
        }
    };
    let own = options(args, &cli);
    let mut sources = sources.to_vec();
    let mut renamed = 0;
    if !remote_dest && remote_sources == 0 {
        let folder = into_folder(&sources, dest);
        check_places(&sources, dest, folder)?;
        if !cli.options.dry_run && own.iter().all(|option| PLAIN.iter().any(|plain| option == plain)) {
            crate::output::set_quiet(quiet);
            renamed = rename(&sources, dest, folder, &cli);
            sources.retain(|source| Path::new(source).symlink_metadata().is_ok());
            if sources.is_empty() {
                say(format!("moved to {} by renaming", dest.to_string_lossy()));
                return Ok(0);
            }
        }
    }

    let mut run: Vec<OsString> = [crate::defaults::OFF].iter().chain(&PRESET).map(OsString::from).collect();
    run.extend(own);
    run.push("--".into());
    run.extend_from_slice(&sources);
    run.push(dest.clone());
    crate::signals::reconnecting();
    let runner = Runner::bare(cli.filter_stdin.as_deref());
    let copied = runner.start("--moving=copy".into(), &run, cli.verbose);
    if cli.options.dry_run {
        say("nothing was moved (-n)".into());
        return Ok(copied);
    }
    // 23 and 24: some files could not be copied, or went away. The others can still move.
    if copied == 4 {
        // Said already: the other end is too old.
        return Ok(4);
    }
    if !matches!(copied, 0 | 23 | 24) {
        let some = if renamed > 0 { ", besides what was renamed" } else { "" };
        return Err((
            copied,
            format!("the copy did not finish, so nothing was removed from the source{some}. Run it again to go on"),
        ));
    }
    if cli.verbose > 0 {
        say("comparing the copy with the source, which is then removed".into());
    }
    let checked = runner.start("--moving=check".into(), &run, cli.verbose);
    let code = if checked != 0 { checked } else { copied };
    match (checked, copied) {
        (0, 0) => say(format!("moved to {}", dest.to_string_lossy())),
        (0 | 23 | 24, _) => return Err((code, "not everything was moved: what is named above is still in the source".into())),
        _ => {
            return Err((
                code,
                "the check did not finish. What is still in the source is also in the destination; run it again to go on".into(),
            ))
        }
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_not_moved_into_or_over_itself() {
        let root = tempfile::tempdir().unwrap();
        let path = |name: &str| root.path().join(name).into_os_string();
        fs::create_dir_all(root.path().join("a/b/a")).unwrap();
        fs::create_dir(root.path().join("c")).unwrap();
        fs::write(root.path().join("a/f"), "f").unwrap();
        fs::write(root.path().join("a/b/f"), "f").unwrap();
        std::os::unix::fs::symlink("a", root.path().join("link")).unwrap();
        let check = |source: &str, dest: &str| {
            let (sources, dest) = ([path(source)], path(dest));
            check_places(&sources, &dest, into_folder(&sources, &dest)).map_err(|(_, text)| text)
        };
        for (source, dest, why) in [
            ("a", "", "same"),
            ("a/", "a", "same"),
            ("a/", "link/", "same"),
            ("a/f", "link", "same"),
            ("a", "a/b", "into itself"),
            ("a", "a/new", "into itself"),
            ("a/", "link/b/", "into itself"),
            ("a/b/a", "", "that it is in"),
            ("a/b/", "", "that it is in"),
            ("a", "c", "ok"),
            ("a/", "new", "ok"),
            ("a/f", "a/g", "ok"),
            ("a/b", "", "ok"),
            ("a/b/", "a", "ok"),
            ("link", "c", "ok"),
        ] {
            let result = check(source, dest);
            match why {
                "ok" => assert_eq!(result, Ok(()), "{source} to {dest}"),
                why => assert!(result.as_ref().is_err_and(|text| text.contains(why)), "{source} to {dest}: {result:?}"),
            }
        }
        fs::create_dir(root.path().join("a/b/b")).unwrap();
        assert!(check("a/b/", "a").unwrap_err().contains("that it is in"));
    }
}

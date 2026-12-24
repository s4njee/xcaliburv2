//! The end of `xs trash` and `xs undo` that is beside the files: `xs --trash-keeper`, run over
//! ssh when they are on another computer.
//!
//! Nothing here deletes a file but `empty --yes`. Putting files back is a run of its own with
//! a trash folder of its own, where what was in their place goes.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::run::{shown, Had, Kind, Record, Request, Trash, DONE, FILES, RECORD};
use crate::backup::dates::is_name;
use crate::backup::keeper::{home_path, inside, remove_tree, said};

type Result<T> = std::result::Result<T, String>;

/// Run one action. The exit code.
pub fn serve(args: &[OsString]) -> i32 {
    // A move that has begun is finished: a Ctrl-C at the other end only stops what it shows.
    // SAFETY: ignoring a signal installs no handler.
    unsafe {
        libc::signal(libc::SIGINT, libc::SIG_IGN);
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
    say("", super::HELLO);
    let text = |at: usize| args.get(at).and_then(|arg| arg.to_str()).unwrap_or_default();
    let Some(dest) = args.get(1) else { return 1 };
    let result = Place::open(dest).and_then(|place| match text(0) {
        "list" => place.list(),
        "files" => place.files(text(2)),
        "restore" => place.restore(text(2) == "dry", text(3), args.get(4..).unwrap_or_default()),
        "undo" => place.undo(text(2) == "dry", text(3) == "force"),
        "empty" => place.empty(text(2).parse().map_err(|_| "not an age")?, text(3) == "yes"),
        _ => Err("this xs does not know that action: install the same version at both ends".into()),
    });
    match result {
        Ok(code) => {
            say("code ", &code.to_string());
            0
        }
        Err(text) => {
            say("error ", &text.replace('\n', " "));
            1
        }
    }
}

fn say(word: &str, line: &str) {
    let mut out = io::stdout().lock();
    let _ = out.write_all(format!("{word}{line}\n").as_bytes()).and_then(|()| out.flush());
}

/// A line of the answer.
fn tell(line: &str) {
    say("| ", line);
}

/// A line about something that was not done.
fn warn(line: &str) {
    say("! ", line);
}

fn count(number: usize, what: &str) -> String {
    format!("{number} {what}{}", if number == 1 { "" } else { "s" })
}

/// A time as the filesystem gives it, to compare with another of its own.
type Moment = (i64, i64);

fn changed_at(meta: &fs::Metadata) -> Moment {
    (meta.ctime(), meta.ctime_nsec())
}

struct Place {
    root: PathBuf,
}

/// Files under `dir`, without folders, by path; and how much they hold.
fn walk(dir: &Path) -> io::Result<(Vec<PathBuf>, u64)> {
    fn into(dir: &Path, rel: &Path, found: &mut Vec<PathBuf>, bytes: &mut u64) -> io::Result<()> {
        let mut entries = fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let rel = rel.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                into(&entry.path(), &rel, found, bytes)?;
            } else {
                *bytes += entry.metadata()?.len();
                found.push(rel);
            }
        }
        Ok(())
    }
    let (mut found, mut bytes) = (Vec::new(), 0);
    match into(dir, Path::new(""), &mut found, &mut bytes) {
        Err(error) if error.kind() == io::ErrorKind::NotFound && !dir.exists() => {}
        result => result?,
    }
    Ok((found, bytes))
}

impl Place {
    fn open(dest: &OsStr) -> Result<Place> {
        let path = home_path(dest)?;
        let root = path.canonicalize().map_err(|error| said(&path, &error))?;
        if !root.is_dir() {
            return Err(format!("{}: not a folder", root.display()));
        }
        let trash = root.join(super::DIR);
        if !trash.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
            return Err(format!("{} has no trash: only a copy made with --trash leaves one", root.display()));
        }
        Ok(Place { root })
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.root.join(super::DIR).join(name)
    }

    /// The runs, oldest first.
    fn names(&self) -> Result<Vec<String>> {
        let trash = self.root.join(super::DIR);
        let entries = fs::read_dir(&trash).map_err(|error| said(&trash, &error))?;
        let mut runs: Vec<(SystemTime, String)> = entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| is_name(name))
            .filter_map(|name| {
                let record = self.dir(&name).join(RECORD).metadata().ok().filter(|meta| meta.is_file())?;
                Some((record.modified().ok()?, name))
            })
            .collect();
        // By when each last wrote its record. The names are in local time, which goes back in
        // autumn and on the way west, and must not make an older run the last one.
        runs.sort();
        Ok(runs.into_iter().map(|(_, name)| name).collect())
    }

    /// The run that `text` is the name of, or the start of the name of.
    fn named(&self, text: &str) -> Result<String> {
        let mut names = self.names()?;
        names.retain(|name| !text.is_empty() && name.starts_with(text));
        match names.len() {
            1 => Ok(names.remove(0)),
            0 => Err(format!("{text:?} is not a run in the trash of {}: xs trash list shows them", self.root.display())),
            more => Err(format!("{more} runs begin with {text}: write more of the name")),
        }
    }

    fn list(&self) -> Result<i32> {
        for name in self.names()? {
            let dir = self.dir(&name);
            let record = match Record::read(&dir) {
                Ok(record) => record,
                Err(text) => {
                    warn(&text);
                    continue;
                }
            };
            let (files, bytes) = walk(&dir.join(FILES)).map_err(|error| said(&dir, &error))?;
            let mut line = format!("{name}  keeps {} ({})", count(files.len(), "file"), crate::output::fmt_size(bytes));
            let added = record.added.len() + record.added_folders.len();
            if added > 0 {
                line += &format!(", added {added}");
            }
            line += match record.kind {
                Kind::Copy => "",
                Kind::Move => ", by xs mv",
                Kind::Undo => ", by xs undo",
                Kind::Restore => ", by xs trash restore",
            };
            if Record::lock(&dir)?.is_none() {
                line += ", still running";
            } else if !dir.join(DONE).exists() {
                line += ", did not finish";
            }
            tell(&line);
        }
        Ok(0)
    }

    fn files(&self, run: &str) -> Result<i32> {
        let dir = self.dir(&self.named(run)?).join(FILES);
        for file in walk(&dir).map_err(|error| said(&dir, &error))?.0 {
            tell(&shown(&file));
        }
        Ok(0)
    }

    fn empty(&self, age: u64, delete: bool) -> Result<i32> {
        let names = self.names()?;
        let (mut going, mut freed) = (0, 0);
        for name in &names {
            let dir = self.dir(name);
            // The record's last line is as old as the last thing the run did.
            let written = dir.join(RECORD).metadata().and_then(|meta| meta.modified()).map_err(|error| said(&dir, &error))?;
            if SystemTime::now().duration_since(written).unwrap_or_default() < Duration::from_secs(age) {
                continue;
            }
            let Some(_lock) = Record::lock(&dir)? else {
                warn(&format!("{name} is still running, so it stays"));
                continue;
            };
            let (files, bytes) = walk(&dir.join(FILES)).map_err(|error| said(&dir, &error))?;
            tell(&format!("delete  {name}  {} ({})", count(files.len(), "file"), crate::output::fmt_size(bytes)));
            (going, freed) = (going + 1, freed + bytes);
            if delete {
                // Out of the way first, so that a half deleted one is not taken for a run.
                let gone = self.dir(&format!("removed-{name}"));
                fs::rename(&dir, &gone).map_err(|error| said(&dir, &error))?;
                remove_tree(&gone).map_err(|error| said(&gone, &error))?;
            }
        }
        let size = crate::output::fmt_size(freed);
        if !delete {
            let next = if going == 0 { "nothing to delete" } else { "nothing was deleted; add --yes to delete them for good" };
            tell(&format!("{going} of {} would go ({size}): {next}", count(names.len(), "run")));
            return Ok(0);
        }
        // What an earlier one was cut off from deleting.
        let trash = self.root.join(super::DIR);
        for entry in fs::read_dir(&trash).into_iter().flatten().flatten() {
            if entry.file_name().to_str().and_then(|name| name.strip_prefix("removed-")).is_some_and(is_name) {
                let _ = remove_tree(&entry.path());
            }
        }
        let _ = fs::remove_dir(&trash);
        tell(&format!("deleted {going} of {} ({size})", count(names.len(), "run")));
        Ok(0)
    }

    fn restore(&self, dry: bool, run: &str, paths: &[OsString]) -> Result<i32> {
        let name = self.named(run)?;
        let dir = self.dir(&name);
        let Some(_lock) = Record::lock(&dir)? else { return Err(format!("{name} is still running")) };
        let record = Record::read(&dir)?;
        let paths = paths.iter().map(|path| inside(path)).collect::<Result<Vec<_>>>()?;
        let wanted = |path: &Path| paths.is_empty() || paths.iter().any(|wanted| path.starts_with(wanted));
        let files: Vec<PathBuf> =
            walk(&dir.join(FILES)).map_err(|error| said(&dir, &error))?.0.into_iter().filter(|path| wanted(path)).collect();
        let folders: Vec<(PathBuf, Had)> = record.removed_folders.iter().filter(|(path, _)| wanted(path)).cloned().collect();
        for path in &paths {
            if !files.iter().chain(folders.iter().map(|(path, _)| path)).any(|known| known.starts_with(path)) {
                return Err(format!("{name} does not keep {}: xs trash list DST {name} shows what it keeps", shown(path)));
            }
        }
        let mut work = Work::new(&self.root, dry, Kind::Restore);
        work.trash.restores(&name);
        // The files' folders may have gone in another way than by this run.
        work.folders(&with_parents(&folders, &files));
        for file in &files {
            work.put_back(&dir.join(FILES).join(file), file, None);
        }
        work.finish();
        Ok(work.report("restored"))
    }

    fn undo(&self, dry: bool, force: bool) -> Result<i32> {
        // What later undos put back has changed since the run, but only back to what it was.
        let mut put_back: HashMap<PathBuf, Moment> = HashMap::new();
        for name in self.names()?.into_iter().rev() {
            let dir = self.dir(&name);
            let Some(lock) = Record::lock(&dir)? else { return Err(format!("the copy of {name} is still running")) };
            let record = Record::read(&dir)?;
            let done = dir.join(DONE).metadata().ok().map(|meta| changed_at(&meta));
            match record.kind {
                Kind::Undo => {
                    if let Some(done) = done {
                        for path in record.kept.iter().chain(&record.added).chain(record.changed.iter().map(|(path, _)| path)) {
                            put_back.entry(path.clone()).or_insert(done);
                        }
                    }
                }
                Kind::Move => {
                    return Err(format!(
                        "the last run, {name}, was an xs mv, and what it brought may be the only copy: put back single files with xs trash restore DST {name} PATH"
                    ))
                }
                Kind::Copy | Kind::Restore => {
                    if done.is_none() {
                        warn(&format!("the copy of {name} did not finish; what it did is taken back"));
                    }
                    let since = Since::look(&self.root, &record, done, &put_back);
                    let code = self.take_back(&name, &record, since, dry, force)?;
                    drop(lock);
                    return Ok(code);
                }
            }
        }
        Err(format!("there is no copy left to undo in {}", self.root.display()))
    }

    fn take_back(&self, name: &str, record: &Record, since: Since, dry: bool, force: bool) -> Result<i32> {
        let files = self.dir(name).join(FILES);
        let found: HashSet<&PathBuf> = record.kept.iter().collect();
        let mut kept = walk(&files).map_err(|error| said(&files, &error))?.0;
        kept.retain(|path| found.contains(path));
        let mut work = Work::new(&self.root, dry, Kind::Undo);
        // What a restore took from an earlier run goes back there, for that run's own undo.
        if let Some(source) = record.source.as_ref().filter(|source| self.dir(source).join(RECORD).is_file()) {
            work.home = Some((source.clone(), since.changed.clone()));
        }
        let since = &if force { Since::default() } else { since };
        for path in &record.added {
            work.take_away(path, since);
        }
        let mut folders: Vec<&PathBuf> = record.added_folders.iter().collect();
        folders.sort();
        folders.dedup();
        for path in folders.into_iter().rev() {
            work.take_folder_away(path);
        }
        work.folders(&with_parents(&record.removed_folders, &kept));
        for path in &kept {
            work.put_back(&files.join(path), path, Some(since));
        }
        let mut changed: Vec<&(PathBuf, Had)> = record.changed.iter().collect();
        changed.sort_by(|a, b| b.0.cmp(&a.0));
        for (path, had) in changed {
            work.attributes(path, *had, since);
        }
        work.finish();
        if !dry && work.left == 0 {
            let dir = self.dir(name);
            remove_tree(&dir).map_err(|error| said(&dir, &error))?;
        } else if work.left > 0 && !since.changed.is_empty() {
            warn("what changed since that copy was left; --force takes it back too, and keeps it in the trash");
        }
        tell(&format!("{} the copy of {name}", if dry { "would undo" } else { "undid" }));
        Ok(work.report("put back"))
    }
}

/// `folders` and any other folder that `files` need, whose attributes nobody recorded.
fn with_parents(folders: &[(PathBuf, Had)], files: &[PathBuf]) -> Vec<(PathBuf, Option<Had>)> {
    let mut all: HashMap<PathBuf, Option<Had>> = folders.iter().map(|(path, had)| (path.clone(), Some(*had))).collect();
    let paths: Vec<PathBuf> = folders.iter().map(|(path, _)| path.clone()).chain(files.iter().cloned()).collect();
    for path in &paths {
        for parent in path.ancestors().skip(1).filter(|parent| !parent.as_os_str().is_empty()) {
            all.entry(parent.to_path_buf()).or_insert(None);
        }
    }
    let mut all: Vec<_> = all.into_iter().collect();
    all.sort_by(|a, b| a.0.cmp(&b.0));
    all
}

/// What someone changed after a run, as opposed to what the run left.
#[derive(Default)]
struct Since {
    changed: HashSet<PathBuf>,
}

impl Since {
    /// Look before anything is moved: moving one name of a file changes the time of them all.
    /// `done` is when the run ended, by the filesystem's clock; a run that was cut off has no
    /// end. `put_back` has what undos of later runs moved, and when those ended.
    fn look(root: &Path, record: &Record, done: Option<Moment>, put_back: &HashMap<PathBuf, Moment>) -> Since {
        let Some(done) = done else { return Since::default() };
        let changed = |path: &Path| {
            let Ok(meta) = root.join(path).symlink_metadata() else { return false };
            if changed_at(&meta) <= done {
                return false;
            }
            // An undo of a later run moved this one back: its own time tells then.
            let moved_back = put_back.get(path).is_some_and(|undone| changed_at(&meta) <= *undone);
            !(moved_back && (meta.mtime(), meta.mtime_nsec()) <= done)
        };
        let paths = record.added.iter().chain(&record.kept).chain(record.changed.iter().map(|(path, _)| path));
        Since { changed: paths.filter(|path| changed(path)).cloned().collect() }
    }
}

/// A run that puts files back, with a trash folder of its own.
struct Work {
    root: PathBuf,
    dry: bool,
    trash: Trash,
    /// Folders made again, to get their attributes once they are filled.
    made: Vec<(PathBuf, Option<Had>)>,
    returned: usize,
    taken: usize,
    /// What could not be done, or was not for its changes since.
    left: usize,
    /// The run that files go back to, but for these, which changed since they came from it.
    home: Option<(String, HashSet<PathBuf>)>,
    /// Something went to this run's own trash, or home.
    stored: bool,
    homed: bool,
    /// In a dry run, what would be out of the way by now.
    gone: HashSet<PathBuf>,
}

impl Work {
    fn new(root: &Path, dry: bool, kind: Kind) -> Work {
        let trash = Trash::new(root, Request::new(kind));
        Work {
            root: root.into(),
            dry,
            trash,
            made: Vec::new(),
            returned: 0,
            taken: 0,
            left: 0,
            home: None,
            stored: false,
            homed: false,
            gone: HashSet::new(),
        }
    }

    fn leave(&mut self, path: &Path, why: &str) {
        self.left += 1;
        warn(&format!("{}: {why}", shown(path)));
    }

    /// `path` in the destination, if no link on the way leads elsewhere.
    fn target(&self, path: &Path) -> std::result::Result<PathBuf, &'static str> {
        let mut at = self.root.clone();
        let mut parts = path.components().peekable();
        while let Some(part) = parts.next() {
            let Component::Normal(part) = part else { return Err("not a path inside the destination") };
            at.push(part);
            if parts.peek().is_some() && at.symlink_metadata().is_ok_and(|meta| !meta.is_dir()) && !self.is_gone(&at) {
                return Err("its folder is no longer a folder, so it is left");
            }
        }
        Ok(at)
    }

    fn is_gone(&self, target: &Path) -> bool {
        self.dry && target.strip_prefix(&self.root).is_ok_and(|path| self.gone.contains(path))
    }

    fn look(&self, target: &Path) -> Option<fs::Metadata> {
        target.symlink_metadata().ok().filter(|_| !self.is_gone(target))
    }

    /// Move what is at `target` into this run's trash.
    fn keep(&mut self, path: &Path, target: &Path) -> io::Result<()> {
        if self.dry {
            self.gone.insert(path.to_path_buf());
            return Ok(());
        }
        if let Some((run, changed)) = &self.home {
            let place = self.root.join(super::DIR).join(run).join(FILES).join(path);
            if !changed.contains(path) && place.symlink_metadata().is_err_and(|error| error.kind() == io::ErrorKind::NotFound) {
                // Written down first: a later undo is told by it that this path was moved.
                self.trash.added(target, false)?;
                if let Some(parent) = place.parent() {
                    fs::create_dir_all(parent)?;
                }
                move_file(target, &place)?;
                self.homed = true;
                return Ok(());
            }
        }
        self.trash.keep(target)?;
        self.stored = true;
        Ok(())
    }

    fn take_away(&mut self, path: &Path, since: &Since) {
        let target = match self.target(path) {
            Ok(target) => target,
            Err(why) => return self.leave(path, why),
        };
        let Some(meta) = self.look(&target) else { return };
        if meta.is_dir() || since.changed.contains(path) {
            return self.leave(path, "changed since, so it stays");
        }
        match self.keep(path, &target) {
            Ok(()) => {
                self.taken += 1;
                tell(&format!("take away  {}", shown(path)));
            }
            Err(error) => self.leave(path, &crate::errors::describe(&error)),
        }
    }

    fn take_folder_away(&mut self, path: &Path) {
        let Ok(target) = self.target(path) else { return self.leave(path, "its folder is no longer a folder, so it is left") };
        let Some(meta) = self.look(&target).filter(|meta| meta.is_dir()) else { return };
        let empty = fs::read_dir(&target).is_ok_and(|entries| entries.flatten().all(|entry| self.is_gone(&entry.path())));
        if !empty {
            return self.leave(path, "it holds something newer, so it stays");
        }
        let removed = if self.dry {
            self.gone.insert(path.to_path_buf());
            Ok(())
        } else {
            self.trash.removed_folder(&target, Had::from(&meta)).and_then(|()| fs::remove_dir(&target))
        };
        match removed {
            Ok(()) => {
                self.taken += 1;
                tell(&format!("take away  {}/", shown(path)));
            }
            Err(error) => self.leave(path, &crate::errors::describe(&error)),
        }
    }

    /// Make the folders that are not there, the outer ones first.
    fn folders(&mut self, folders: &[(PathBuf, Option<Had>)]) {
        for (path, had) in folders {
            // What cannot be made is said of the files that need it, or here if none do.
            let Ok(target) = self.target(path) else { continue };
            match self.look(&target) {
                Some(meta) if meta.is_dir() => continue,
                Some(_) => {
                    self.leave(path, "a file has taken the place of this folder");
                    continue;
                }
                None => {}
            }
            if !self.dry {
                let made = self.trash.added(&target, true).and_then(|()| DirBuilder::new().mode(0o700).create(&target));
                if let Err(error) = made {
                    self.leave(path, &crate::errors::describe(&error));
                    continue;
                }
                self.made.push((target, *had));
            }
            if had.is_some() {
                tell(&format!("put back   {}/", shown(path)));
            }
        }
    }

    /// Move `from`, which the trash keeps, to where it was. With `since`, only over what has not
    /// changed since.
    fn put_back(&mut self, from: &Path, path: &Path, since: Option<&Since>) {
        let target = match self.target(path) {
            Ok(target) => target,
            Err(why) => return self.leave(path, why),
        };
        let there = self.look(&target);
        if let Some(meta) = &there {
            if meta.is_dir() {
                return self.leave(path, "a folder has taken its place, so it stays in the trash");
            }
            if since.is_some_and(|since| since.changed.contains(path)) {
                return self.leave(path, "changed since, so it stays, and the older one stays in the trash");
            }
        }
        let moved = match &there {
            Some(_) => self.keep(path, &target),
            None if self.dry => Ok(()),
            None => self.trash.added(&target, false),
        };
        match moved.and_then(|()| if self.dry { Ok(()) } else { move_file(from, &target) }) {
            Ok(()) => {
                self.returned += 1;
                tell(&format!("put back   {}", shown(path)));
            }
            Err(error) => self.leave(path, &crate::errors::describe(&error)),
        }
    }

    fn attributes(&mut self, path: &Path, had: Had, since: &Since) {
        let Ok(target) = self.target(path) else { return };
        let Some(meta) = self.look(&target) else { return };
        let now = Had::from(&meta);
        if now == had {
            return;
        }
        // A folder's times follow from what was just done in it.
        if !meta.is_dir() && since.changed.contains(path) {
            return self.leave(path, "changed since, so it stays");
        }
        if meta.is_symlink() {
            return;
        }
        if !self.dry {
            if let Err(error) = self.trash.changed(&target, now).and_then(|()| give(&target, now, had)) {
                return self.leave(path, &crate::errors::describe(&error));
            }
        }
        if !meta.is_dir() {
            self.returned += 1;
            tell(&format!("put back   {} (its mode, owner or time)", shown(path)));
        }
    }

    fn finish(&mut self) {
        for (target, had) in std::mem::take(&mut self.made).into_iter().rev() {
            let Ok(now) = target.symlink_metadata() else { continue };
            // Of one that nobody recorded, only that it is an ordinary folder is known.
            let had = had.unwrap_or(Had { mode: 0o777 & !crate::ffi::current_umask(), ..Had::from(&now) });
            if let Err(error) = give(&target, Had::from(&now), had) {
                let path = target.strip_prefix(&self.root).unwrap_or(&target).to_path_buf();
                self.leave(&path, &crate::errors::describe(&error));
            }
        }
    }

    /// The last line, and the exit code.
    fn report(&self, verb: &str) -> i32 {
        let name = self.trash.name();
        self.trash.finish();
        let mut line = format!("{}{verb} {}", if self.dry { "would have " } else { "" }, self.returned);
        if self.taken > 0 {
            line += &format!(", taken away {}", self.taken);
        }
        if self.left > 0 {
            line += &format!(", left {}", self.left);
        }
        if let Some(name) = name.filter(|_| self.stored) {
            line += &format!("; what was there is in the trash as {name}");
        }
        if let Some((run, _)) = self.home.as_ref().filter(|_| self.homed) {
            line += &format!("; what was restored is in the trash as {run} again");
        }
        tell(&line);
        if self.left > 0 {
            23
        } else {
            0
        }
    }
}

/// Give `path` the attributes it had. Another owner's needs root, and is left if refused.
fn give(path: &Path, now: Had, had: Had) -> io::Result<()> {
    if (now.uid, now.gid) != (had.uid, had.gid) {
        let _ = std::os::unix::fs::lchown(path, Some(had.uid), Some(had.gid));
    }
    set_mode(path, had.mode)?;
    crate::ffi::set_mtime(path, had.mtime, had.nanos, false)
}

pub(crate) fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

/// Move a file, link or device, to another filesystem if need be: a folder of the destination
/// may be the top of one.
pub(crate) fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    match fs::rename(from, to) {
        Err(error) if error.raw_os_error() == Some(libc::EXDEV) => {}
        result => return result,
    }
    let meta = from.symlink_metadata()?;
    if meta.is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(from)?, to)?;
    } else if meta.is_file() {
        let copied = fs::copy(from, to).and_then(|_| {
            give(to, Had::from(&to.symlink_metadata()?), Had::from(&meta))?;
            fs::File::open(to)?.sync_all()
        });
        if let Err(error) = copied {
            let _ = fs::remove_file(to);
            return Err(error);
        }
    } else {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "a device or pipe cannot move to another filesystem"));
    }
    fs::remove_file(from)
}

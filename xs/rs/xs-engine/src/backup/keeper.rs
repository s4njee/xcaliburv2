//! The end of `xs backup` that holds the backups: `xs --backup-keeper`, run beside them, over
//! ssh when they are on another computer.
//!
//! `DST/.xs-backup/` holds what is not a backup yet: a run copies into `.xs-backup/NAME/`,
//! which becomes `DST/NAME/` in one rename once everything is there and on disk. So a dated
//! folder is always a complete backup. A run never writes into a folder an earlier one began:
//! its files may be the older backups' own, linked, and setting a mode there would change them.
//! It links from that folder instead.

use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, File};
use std::io::{self, BufRead, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{symlink, DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use super::dates::{is_name, Keep};

/// The first line, which a login shell's own output may come before.
pub const HELLO: &str = "xs-backup 1";
const CONTROL: &str = ".xs-backup";
/// Folders of runs that were cut off to link from, besides the last backup.
const PARTS: usize = 3;
/// How long another run may still take to let go of the lock, as one whose connection was cut
/// does while it writes its files out.
const LOCK_WAIT: Duration = Duration::from_secs(10);
/// A line now and then keeps the connection from being dropped as idle during a long copy.
const HEARTBEAT: Duration = Duration::from_secs(30);

type Result<T> = std::result::Result<T, String>;

fn said(path: &Path, error: &io::Error) -> String {
    format!("{}: {}", path.display(), crate::errors::describe(error))
}

/// Run one action. The exit code.
pub fn serve(args: &[OsString]) -> i32 {
    // The copy beside it stops for a Ctrl-C or a hangup; this end then sees its input close
    // and puts things in order.
    // SAFETY: ignoring a signal installs no handler.
    unsafe {
        libc::signal(libc::SIGINT, libc::SIG_IGN);
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
    say(HELLO.as_bytes());
    let text = |at: usize| args.get(at).and_then(|arg| arg.to_str()).unwrap_or_default();
    let Some(dest) = args.get(1) else { return 1 };
    let result = match text(0) {
        "start" => start(dest, &args[2..]),
        "peek" => peek(dest),
        "finish" => finish_again(dest, text(2)),
        "find" => find(dest, args.get(2).map_or(OsStr::new(""), |path| path), text(3)),
        "list" => list(dest),
        "versions" => versions(dest, args.get(2).map_or(OsStr::new(""), |path| path)),
        "prune" => prune(dest, text(2), text(3) == "yes"),
        _ => Err("this xs does not know that backup action: install the same version at both ends".into()),
    };
    match result {
        Ok(()) => 0,
        Err(text) => {
            say(format!("error {}", text.replace('\n', " ")).as_bytes());
            1
        }
    }
}

fn say(line: &[u8]) {
    let mut out = io::stdout().lock();
    let _ = out.write_all(line).and_then(|()| out.write_all(b"\n")).and_then(|()| out.flush());
}

struct Place {
    /// Absolute, for the copy's own connection to find the same folder.
    root: PathBuf,
}

impl Place {
    /// The folder of backups. With `make` it is made if only it is missing, not its parents.
    fn open(dest: &OsStr, make: bool) -> Result<Place> {
        let path = match dest.as_bytes().strip_prefix(b"~") {
            Some(rest) if rest.is_empty() || rest.starts_with(b"/") => {
                let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
                let rest = rest.strip_prefix(b"/").unwrap_or_default();
                Path::new(&home).join(OsStr::from_bytes(rest))
            }
            _ => PathBuf::from(dest),
        };
        if make && !path.exists() {
            DirBuilder::new().create(&path).map_err(|error| said(&path, &error))?;
        }
        let root = path.canonicalize().map_err(|error| said(&path, &error))?;
        if !root.is_dir() {
            return Err(format!("{}: not a folder", root.display()));
        }
        if root.as_os_str().as_bytes().contains(&b'\n') {
            return Err("a path with a line break cannot hold backups".into());
        }
        Ok(Place { root })
    }

    fn control(&self) -> PathBuf {
        self.root.join(CONTROL)
    }

    /// Finished backups, oldest first.
    fn names(&self) -> Result<Vec<String>> {
        names_in(&self.root).map_err(|error| said(&self.root, &error))
    }

    /// What a new backup links to: where `latest` points, or the newest.
    fn latest(&self, names: &[String]) -> Option<String> {
        let link = fs::read_link(self.root.join("latest")).ok();
        let link = link.as_deref().and_then(Path::to_str).filter(|name| names.iter().any(|known| known == name));
        link.map(String::from).or_else(|| names.last().cloned())
    }

    fn lock(&self) -> Result<File> {
        let path = self.control().join("lock");
        let file = File::options().create(true).truncate(false).write(true).open(&path).map_err(|error| said(&path, &error))?;
        let started = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(fs::TryLockError::WouldBlock) if started.elapsed() < LOCK_WAIT => std::thread::sleep(Duration::from_millis(100)),
                Err(fs::TryLockError::WouldBlock) => return Err(format!("another backup is using {}", self.root.display())),
                Err(fs::TryLockError::Error(error)) => return Err(said(&path, &error)),
            }
        }
    }

    fn stopped(&self, name: &str) -> PathBuf {
        self.control().join(format!("stopped-{name}"))
    }

    /// Everything written so far is on disk, or an error says it is not.
    fn sync(&self) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            let root = File::open(&self.root)?;
            // SAFETY: a system call on a descriptor that is open for its length.
            if unsafe { libc::syncfs(root.as_raw_fd()) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        // SAFETY: a system call without arguments.
        #[cfg(not(target_os = "linux"))]
        unsafe {
            libc::sync()
        };
        Ok(())
    }

    /// The copy into `name` is complete: make it a backup.
    fn finish(&self, name: &str) -> Result<()> {
        self.sync().map_err(|error| format!("writing the backup out: {}", crate::errors::describe(&error)))?;
        let to = self.root.join(name);
        // A rename would replace an empty folder.
        if to.symlink_metadata().is_ok() {
            return Err(format!("{} is there already", to.display()));
        }
        move_dir(&self.control().join(name), &to).map_err(|error| said(&to, &error))?;
        let link = self.control().join("latest");
        let _ = fs::remove_file(&link);
        let latest = self.root.join("latest");
        symlink(name, &link).and_then(|()| fs::rename(&link, &latest)).map_err(|error| said(&latest, &error))?;
        let _ = File::open(&self.root).and_then(|root| root.sync_all());
        say(format!("saved {name}").as_bytes());
        // What was cut off before it has served its purpose. The caller has its answer.
        self.clear();
        Ok(())
    }

    /// Remove what earlier runs left in the control folder. Only with the lock.
    fn clear(&self) {
        let Ok(entries) = fs::read_dir(self.control()) else { return };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if is_name(name) || name.strip_prefix("removed-").is_some_and(is_name) {
                let _ = remove_tree(&entry.path());
            } else if name.strip_prefix("stopped-").is_some_and(is_name) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

fn names_in(dir: &Path) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if let Some(name) = entry.file_name().to_str().filter(|name| is_name(name)) {
            if entry.file_type()?.is_dir() {
                names.push(name.to_string());
            }
        }
    }
    names.sort();
    Ok(names)
}

/// Move a folder to another parent, which needs leave to write in the folder itself: a backup
/// has the mode its source has.
fn move_dir(from: &Path, to: &Path) -> io::Result<()> {
    let before = fs::symlink_metadata(from)?;
    let mode = before.mode() & 0o7777;
    if mode & 0o200 != 0 {
        return fs::rename(from, to);
    }
    fs::set_permissions(from, fs::Permissions::from_mode(mode | 0o700))?;
    let moved = fs::rename(from, to);
    fs::set_permissions(if moved.is_ok() { to } else { from }, before.permissions())?;
    moved
}

/// Remove a folder and what is in it, folders without write permission too. Files are only
/// unlinked: their modes belong to the other backups that share them.
fn remove_tree(path: &Path) -> io::Result<()> {
    if fs::remove_dir_all(path).is_ok() {
        return Ok(());
    }
    fn open_up(dir: &Path) -> io::Result<()> {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                open_up(&entry.path())?;
            }
        }
        Ok(())
    }
    open_up(path)?;
    fs::remove_dir_all(path)
}

/// Prepare a run, hold the lock while it copies, and finish when told that it is complete.
/// `candidates` are names for it; the first that is free is used.
fn start(dest: &OsStr, candidates: &[OsString]) -> Result<()> {
    let place = Place::open(dest, true)?;
    let latest = place.root.join("latest");
    if latest.symlink_metadata().is_ok_and(|meta| !meta.is_symlink()) {
        return Err(format!("{} is not a link, so this is not a folder of backups", latest.display()));
    }
    let control = place.control();
    match DirBuilder::new().mode(0o700).create(&control) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(said(&control, &error)),
        _ => {}
    }
    let _lock = place.lock()?;
    let names = place.names()?;
    let mut parts = names_in(&control).map_err(|error| said(&control, &error))?;
    // One whose files may not all have reached the disk (a power cut) could hold a file of
    // the right size and date with the wrong contents.
    parts.retain(|name| place.stopped(name).exists());
    let free = |name: &&str| is_name(name) && !place.root.join(name).exists() && !control.join(name).exists();
    let name = candidates.iter().filter_map(|name| name.to_str()).find(free).ok_or("a backup of this moment is there already")?;
    let work = control.join(name);
    DirBuilder::new().mode(0o700).create(&work).map_err(|error| said(&work, &error))?;

    say(&[b"root ", place.root.as_os_str().as_bytes()].concat());
    say(format!("name {name}").as_bytes());
    if let Some(latest) = place.latest(&names) {
        say(format!("base ../../{latest}").as_bytes());
    }
    for part in parts.iter().rev().take(PARTS) {
        say(format!("base ../{part}").as_bytes());
    }
    say(b"ready");

    std::thread::spawn(|| loop {
        std::thread::sleep(HEARTBEAT);
        say(b".");
    });
    let mut line = String::new();
    let _ = io::stdin().lock().read_line(&mut line);
    if line.trim_end() == "done" {
        return place.finish(name);
    }
    // Nothing was copied, or it is worth linking from once it is on disk.
    if fs::remove_dir(&work).is_err() && place.sync().is_ok() {
        let _ = File::create(place.stopped(name)).and_then(|file| file.sync_all());
    }
    Ok(())
}

/// The copy is complete, but the connection to the first keeper was lost.
fn finish_again(dest: &OsStr, name: &str) -> Result<()> {
    let place = Place::open(dest, false)?;
    if !is_name(name) {
        return Err("not a backup's name".into());
    }
    let _lock = place.lock()?;
    if !place.control().join(name).is_dir() {
        // The first one may have got this far.
        return if place.root.join(name).is_dir() {
            say(format!("saved {name}").as_bytes());
            Ok(())
        } else {
            Err("another backup has removed it".into())
        };
    }
    place.finish(name)
}

/// For a dry run: what a backup would link to, without making anything. Whole, as there is no
/// new folder to start from.
fn peek(dest: &OsStr) -> Result<()> {
    let place = Place::open(dest, false)?;
    say(&[b"root ", place.root.as_os_str().as_bytes()].concat());
    if let Some(latest) = place.latest(&place.names()?) {
        say(&[b"base ", place.root.join(latest).as_os_str().as_bytes()].concat());
    }
    say(b"ready");
    Ok(())
}

fn some_names(place: &Place) -> Result<Vec<String>> {
    let names = place.names()?;
    if names.is_empty() {
        return Err(format!("there are no backups in {}", place.root.display()));
    }
    Ok(names)
}

fn list(dest: &OsStr) -> Result<()> {
    let place = Place::open(dest, false)?;
    let names = some_names(&place)?;
    let latest = place.latest(&names);
    for name in &names {
        let mark = if latest.as_ref() == Some(name) { "  (latest)" } else { "" };
        say(format!("| {name}{mark}").as_bytes());
    }
    Ok(())
}

/// A path as given, inside a backup.
fn inside(path: &OsStr) -> Result<PathBuf> {
    let mut clean = PathBuf::new();
    for component in Path::new(path).components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::RootDir | Component::CurDir => {}
            _ => return Err(format!("{}: write the path as it is inside a backup, without ..", path.display())),
        }
    }
    Ok(clean)
}

fn versions(dest: &OsStr, path: &OsStr) -> Result<()> {
    let place = Place::open(dest, false)?;
    let names = some_names(&place)?;
    let path = inside(path)?;
    let mut previous: Option<fs::Metadata> = None;
    let mut found = false;
    for name in &names {
        let now = fs::symlink_metadata(place.root.join(name).join(&path)).ok();
        let same = match (&previous, &now) {
            (Some(a), Some(b)) => {
                (a.dev(), a.ino()) == (b.dev(), b.ino())
                    || a.file_type() == b.file_type() && (a.is_dir() || (a.len(), a.mtime(), a.mtime_nsec()) == (b.len(), b.mtime(), b.mtime_nsec()))
            }
            (None, None) => true,
            _ => false,
        };
        if !same {
            let what = match &now {
                None => "not there".to_string(),
                Some(meta) if meta.is_dir() => "folder".to_string(),
                Some(meta) => format!("{} bytes, modified {}", meta.len(), crate::ffi::local_time(meta.mtime())),
            };
            say(format!("| {name}  {what}").as_bytes());
        }
        found |= now.is_some();
        previous = now;
    }
    if found {
        Ok(())
    } else {
        Err(format!("{} is in none of the {} backups", path.display(), names.len()))
    }
}

/// The backup a restore reads: the last one at or before `moment`, or the latest.
fn find(dest: &OsStr, path: &OsStr, moment: &str) -> Result<()> {
    let place = Place::open(dest, false)?;
    let names = some_names(&place)?;
    let path = inside(path)?;
    let name = if moment.is_empty() {
        place.latest(&names)
    } else {
        names.iter().rev().find(|name| name[..moment.len().min(name.len())] <= *moment).cloned()
    };
    let name = name.ok_or_else(|| format!("the first backup is of {}", names[0]))?;
    if place.root.join(&name).join(&path).symlink_metadata().is_err() {
        return Err(format!("{} is not in the backup of {name}; `xs backup versions` shows which have it", path.display()));
    }
    say(&[b"root ", place.root.as_os_str().as_bytes()].concat());
    say(format!("name {name}").as_bytes());
    say(&[b"path ", path.as_os_str().as_bytes()].concat());
    say(b"ready");
    Ok(())
}

fn prune(dest: &OsStr, keep: &str, delete: bool) -> Result<()> {
    let keep = Keep::parse(keep)?;
    let place = Place::open(dest, false)?;
    // Also what tells a folder of backups from one that merely has folders with such names.
    if !place.control().is_dir() {
        return Err(format!("xs made no backups in {}", place.root.display()));
    }
    let _lock = place.lock()?;
    let names = some_names(&place)?;
    let latest = place.latest(&names);
    let mut going = Vec::new();
    for (name, mut reasons) in keep.reasons(&names) {
        if reasons.is_empty() && latest.as_deref() == Some(name) {
            reasons.push("latest");
        }
        if reasons.is_empty() {
            say(format!("| delete  {name}").as_bytes());
            going.push(name);
        } else {
            say(format!("| keep    {name}  ({})", reasons.join(", ")).as_bytes());
        }
    }
    if !delete {
        let next = if going.is_empty() { "nothing to delete" } else { "nothing was deleted; add --yes to delete them" };
        say(format!("| {} of {} would go: {next}", going.len(), names.len()).as_bytes());
        return Ok(());
    }
    for name in &going {
        // Out of the way first, so that a half removed one never looks like a backup.
        let (from, to) = (place.root.join(name), place.control().join(format!("removed-{name}")));
        move_dir(&from, &to).map_err(|error| said(&from, &error))?;
        remove_tree(&to).map_err(|error| said(&to, &error))?;
    }
    say(format!("| deleted {} of {} backups", going.len(), names.len()).as_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_without_write_permission_moves_and_goes() {
        let root = tempfile::tempdir().unwrap();
        let [from, to, other] = ["from/tree", "to", "other"].map(|name| root.path().join(name));
        fs::create_dir_all(from.join("inner")).unwrap();
        fs::write(&other, "kept").unwrap();
        fs::set_permissions(&other, fs::Permissions::from_mode(0o444)).unwrap();
        fs::hard_link(&other, from.join("inner/file")).unwrap();
        symlink(&other, from.join("link")).unwrap();
        for dir in [from.join("inner"), from.clone()] {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
        }
        move_dir(&from, &to).unwrap();
        assert_eq!(fs::metadata(&to).unwrap().mode() & 0o7777, 0o555);
        remove_tree(&to).unwrap();
        assert!(!to.exists());
        assert_eq!((fs::read(&other).unwrap(), fs::metadata(&other).unwrap().mode() & 0o777), (b"kept".to_vec(), 0o444));
    }

    #[test]
    fn paths_stay_inside_a_backup() {
        assert_eq!(inside(OsStr::new("/docs/./a")).unwrap(), Path::new("docs/a"));
        assert_eq!(inside(OsStr::new(".")).unwrap(), Path::new(""));
        assert!(inside(OsStr::new("docs/../../b")).is_err());
    }
}

//! Gives a finished download its name (DL-04.4), without ever replacing a file.
//!
//! Most folders hold the partial file themselves, and it is renamed. Where that isn't possible,
//! as on some shares and phones, it was kept on this computer and is copied over now.
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::publish::{NOTE, finish, publish_complete};
use crate::tree::Dir;

/// The folder of `path`, with links in its own path followed.
fn folder(path: &Path) -> io::Result<Dir> {
    let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    Dir::from_file(File::open(folder)?)
}

fn name(path: &Path) -> io::Result<&OsStr> {
    path.file_name()
        .ok_or_else(|| io::ErrorKind::InvalidInput.into())
}

/// [`finish`], once nobody else holds the stage's note: a program that is just being started can
/// do so for a moment. The note is needed for the empty file that has the name, so while it is
/// held the stage must be left alone.
fn finish_unlocked(folder: &Dir, stage: &OsStr) -> io::Result<Option<OsString>> {
    let start = Instant::now();
    loop {
        match finish(folder, stage) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if start.elapsed() > Duration::from_secs(2) {
                    return Err(io::Error::new(
                        e.kind(),
                        "Another program is still using the unfinished file. Try again in a moment",
                    ));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            done => return done,
        }
    }
}

/// Renames `staged`, whose folder is in the folder of `path`. Returns where the file is, which is
/// another name if an earlier run was cut off as it took that one.
pub(super) fn rename(staged: &Path, path: &Path) -> io::Result<PathBuf> {
    let folder = folder(path)?;
    let stage = name(staged.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    if let Some(name) = finish_unlocked(&folder, stage)? {
        folder.sync()?;
        return Ok(path.with_file_name(name));
    }
    let stage = folder.open(stage)?;
    // One that led nowhere would stand in the way.
    let _ = stage.unlink(OsStr::new(NOTE));
    publish_complete(
        stage.as_file(),
        name(staged)?,
        folder.as_file(),
        name(path)?,
    )?;
    folder.sync()?;
    Ok(path.to_path_buf())
}

/// The hidden folder a download is copied to first, beside where it goes.
fn copy_stage(id: u64) -> OsString {
    format!(".xxpart-download-{id}").into()
}

/// Copies `staged` to `path`: under a hidden name first, so that it is never there in part.
/// `complete` gets the copy before it has its name, and `stop` is asked between blocks.
pub(super) fn copy(
    staged: &Path,
    path: &Path,
    id: u64,
    complete: &dyn Fn(&File),
    stop: &dyn Fn() -> bool,
) -> io::Result<PathBuf> {
    const FILE: &str = "file";
    let folder = folder(path)?;
    let stage_name = copy_stage(id);
    // An earlier run may have been cut off at any point.
    if let Some(name) = finish_unlocked(&folder, &stage_name)? {
        folder.sync()?;
        return Ok(path.with_file_name(name));
    }
    folder.remove_private(&stage_name)?;
    if folder.stamp(name(path)?)?.is_some() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let mut from = File::open(staged)?;
    let size = from.metadata()?.len();
    let stage = folder.make(&stage_name)?;
    let result = (|| {
        let mut to = stage.create_file(OsStr::new(FILE))?;
        let mut block = vec![0; 1 << 20];
        let mut copied = 0;
        loop {
            if stop() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let n = from.read(&mut block)?;
            if n == 0 {
                break;
            }
            to.write_all(&block[..n])?;
            copied += n as u64;
        }
        complete(&to);
        #[cfg(target_os = "macos")]
        crate::tree::full_sync(&to)?;
        #[cfg(not(target_os = "macos"))]
        to.sync_all()?;
        // Some phones only say that a write failed when the file is closed, or not at all.
        drop(to);
        let there = stage.stamp(OsStr::new(FILE))?.map(|stamp| stamp.len);
        if copied != size || there != Some(size) {
            return Err(io::Error::other("the copy is not complete"));
        }
        publish_complete(
            stage.as_file(),
            OsStr::new(FILE),
            folder.as_file(),
            name(path)?,
        )
    })();
    if !crate::quirks::is_crash(&result) {
        let _ = folder.remove_private(&stage_name);
    }
    result?;
    folder.sync()?;
    Ok(path.to_path_buf())
}

/// Deletes what a copy to `path` that was cut off left there.
pub(super) fn clean(path: &Path, id: u64) -> io::Result<()> {
    match folder(path) {
        Ok(folder) => folder.remove_private(&copy_stage(id)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quirks::*;
    use crate::share_tests::with;
    use std::fs;

    /// A finished file on this computer, and the folder it is for.
    struct Place(tempfile::TempDir);

    impl Place {
        fn new() -> Self {
            let place = Self(tempfile::tempdir().unwrap());
            fs::create_dir(place.0.path().join("share")).unwrap();
            fs::write(place.staged(), b"complete").unwrap();
            place
        }

        fn staged(&self) -> PathBuf {
            self.0.path().join("payload")
        }

        fn path(&self) -> PathBuf {
            self.0.path().join("share/film.mp4")
        }

        fn copy(&self, on: u32) -> io::Result<PathBuf> {
            with(on, || {
                copy(&self.staged(), &self.path(), 7, &|_| {}, &|| false)
            })
        }

        fn there(&self) -> Vec<OsString> {
            fs::read_dir(self.0.path().join("share"))
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect()
        }
    }

    #[test]
    fn a_copy_arrives_whole_or_not_at_all() {
        for on in [0, NO_REPLACE_INVAL, NO_REPLACE_INVAL | NO_HARDLINK] {
            let place = Place::new();
            assert_eq!(place.copy(on).unwrap(), place.path());
            assert_eq!(fs::read(place.path()).unwrap(), b"complete");
            assert_eq!(place.there(), ["film.mp4"]);

            // Another file has the name.
            fs::write(place.path(), b"previous").unwrap();
            let refused = place.copy(on).unwrap_err();
            assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists);
            assert_eq!(fs::read(place.path()).unwrap(), b"previous");
            assert_eq!(place.there(), ["film.mp4"]);
        }
        // Stopped part way, and what a killed run left.
        let place = Place::new();
        let stopped = copy(&place.staged(), &place.path(), 7, &|_| {}, &|| true).unwrap_err();
        assert_eq!(stopped.kind(), io::ErrorKind::Interrupted);
        assert!(place.there().is_empty() && place.staged().exists());
        let left = place.0.path().join("share/.xxpart-download-7");
        fs::create_dir(&left).unwrap();
        fs::write(left.join("file"), b"comp").unwrap();
        place.copy(0).unwrap();
        assert_eq!(place.there(), ["film.mp4"]);
        fs::create_dir(&left).unwrap();
        clean(&place.path(), 7).unwrap();
        assert_eq!(place.there(), ["film.mp4"]);
    }

    #[test]
    fn a_crash_as_the_name_is_taken_is_finished_by_the_next_run() {
        let crash = NO_REPLACE_INVAL | NO_HARDLINK | CRASH_AFTER_CLAIM;
        let place = Place::new();
        place.copy(crash).unwrap_err();
        assert_eq!(fs::read(place.path()).unwrap(), b"");
        // While another program holds the note, it stays for the next try.
        let held = hold(&place.0.path().join("share/.xxpart-download-7"));
        assert_eq!(place.copy(0).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert_eq!(fs::read(place.path()).unwrap(), b"");
        drop(held);
        until_unlocked(|| place.copy(0));
        assert_eq!(fs::read(place.path()).unwrap(), b"complete");
        assert_eq!(place.there(), ["film.mp4"]);

        // The same for a partial file that was beside its place all along.
        let place = Place::new();
        let stage = place.0.path().join("share/.xs-download-1.part");
        fs::create_dir(&stage).unwrap();
        fs::rename(place.staged(), stage.join("payload")).unwrap();
        let again = |on| with(on, || rename(&stage.join("payload"), &place.path()));
        again(crash).unwrap_err();
        let held = hold(&stage);
        assert_eq!(again(0).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        drop(held);
        until_unlocked(|| again(0));
        assert_eq!(fs::read(place.path()).unwrap(), b"complete");
        assert_eq!(place.there(), ["film.mp4"]);
    }

    // Another test starting a program can hold a copy of the note's lock for a moment, and on a
    // busy machine that can take a while.
    fn until_unlocked(run: impl Fn() -> io::Result<PathBuf>) {
        for _ in 0..10 {
            match run() {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                done => return drop(done.unwrap()),
            }
        }
        panic!("{:?}", run());
    }

    fn hold(stage: &Path) -> File {
        let note = File::open(stage.join(NOTE)).unwrap();
        for _ in 0..2000 {
            if rustix::fs::flock(&note, rustix::fs::FlockOperation::NonBlockingLockExclusive)
                .is_ok()
            {
                return note;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the note stays locked");
    }
}

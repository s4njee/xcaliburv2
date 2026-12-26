//! No-replace publication for completed, synced files.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::time::Duration;

use rustix::fs::{FlockOperation, flock};

use crate::tree::{Dir, Kind, Stamp, component, rename_flags_unsupported};

/// In a stage: the name that its finished file is about to take.
pub(crate) const NOTE: &str = "publishing";

/// Publish a completed file as `name`, without ever replacing what is there.
///
/// exFAT, FAT and some shares have no rename that refuses to replace (MAC-F14). There the name
/// is first taken by an empty file, which the finished one then replaces. If the program dies
/// in between, a note in the stage lets [`finish_publications`] do the rest.
pub fn publish_complete(
    stage: &File,
    source: &OsStr,
    directory: &File,
    name: &OsStr,
) -> io::Result<()> {
    if !crate::quirks::has(crate::quirks::NO_REPLACE_INVAL) {
        match publish_noreplace(stage, Path::new(source), directory, Path::new(name)) {
            Err(err)
                if err
                    .raw_os_error()
                    .map(rustix::io::Errno::from_raw_os_error)
                    .is_some_and(rename_flags_unsupported) => {}
            other => return other,
        }
    }
    let (stage, directory) = (
        Dir::from_file(stage.try_clone()?)?,
        Dir::from_file(directory.try_clone()?)?,
    );
    if directory.stamp(name)?.is_some() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let mut note = stage.create_file(OsStr::new(NOTE))?;
    // Held until this returns, so that nobody finishes it for us. Where there are no locks, as on
    // our own SFTP mounts, nobody can: finishing takes the lock too.
    match flock(&note, FlockOperation::NonBlockingLockExclusive) {
        Err(err) if err != rustix::io::Errno::NOLCK && !crate::tree::unsupported(err) => {
            return Err(err.into());
        }
        _ => {}
    }
    note.write_all(&[source.as_bytes(), b"\0", name.as_bytes()].concat())?;
    note.sync_all()?;
    stage.sync()?;
    let result = stage.rename_claiming(source, &directory, name, &mut |_| Ok(()));
    if !matches!(&result, Err(err) if err.kind() == io::ErrorKind::Interrupted) {
        let _ = stage.unlink(OsStr::new(NOTE));
    }
    result
}

/// Finish what [`publish_complete`] was doing in this folder when the program died: give the
/// finished files the names that empty files are holding for them. Says how many there were.
pub fn finish_publications(directory: &File) -> io::Result<usize> {
    let directory = Dir::from_file(directory.try_clone()?)?;
    let mut finished = 0;
    for name in directory.names()? {
        // One that can't be read or finished stays as it is.
        if name.as_bytes().starts_with(b".xxpart-")
            && finish(&directory, &name).is_ok_and(|done| done.is_some())
        {
            finished += 1;
        }
    }
    if finished > 0 {
        directory.sync()?;
    }
    Ok(finished)
}

/// Finishes one stage's publication, and says which name its file has now. `None` when there was
/// nothing to finish, and `WouldBlock` when another program holds the note: it may be at work on it.
pub(crate) fn finish(directory: &Dir, stage_name: &OsStr) -> io::Result<Option<OsString>> {
    if !matches!(directory.stamp(stage_name)?, Some(stamp) if stamp.kind == Kind::Directory) {
        return Ok(None);
    }
    let stage = directory.open(stage_name)?;
    if stage.stamp(OsStr::new(NOTE))?.is_none() {
        return Ok(None);
    }
    let note = stage.open_file(OsStr::new(NOTE))?;
    match flock(&note, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => {}
        Err(err) if err == rustix::io::Errno::WOULDBLOCK => return Err(err.into()),
        Err(_) => return Ok(None),
    }
    let mut text = Vec::new();
    (&note).take(4096).read_to_end(&mut text)?;
    let mut names = text.splitn(2, |byte| *byte == 0).map(<[u8]>::to_vec);
    let (Some(source), Some(name)) = (names.next(), names.next()) else {
        return Ok(None);
    };
    let (source, name) = (OsString::from_vec(source), OsString::from_vec(name));
    for name in [&source, &name] {
        component(Path::new(name)).map_err(io::Error::other)?;
    }
    let file = |stamp: Option<Stamp>| stamp.filter(|stamp| stamp.kind == Kind::Regular);
    let (Some(complete), Some(claim)) = (
        file(stage.stamp(&source)?),
        file(directory.stamp(&name)?).filter(|claim| claim.len == 0),
    ) else {
        return Ok(None);
    };
    // Someone else's empty file isn't a claim. Ours came right after the note. FAT counts
    // in steps of two seconds.
    let noted = note.metadata()?.modified()?;
    let claimed = directory.entry_metadata(&name)?.modified()?;
    let close = match claimed.duration_since(noted) {
        Ok(after) => after < Duration::from_secs(10),
        Err(before) => before.duration() <= Duration::from_secs(2),
    };
    if complete.len == 0 || !close {
        return Ok(None);
    }
    stage.replace_claim(&source, directory, &name, claim)?;
    stage.unlink(OsStr::new(NOTE))?;
    // What else the stage holds is left alone, as after any interrupted conversion.
    let _ = directory.remove_empty(stage_name);
    Ok(Some(name))
}

/// Publish a completed staged file where the filesystem can do it in one step.
pub fn publish_noreplace(
    stage: impl AsFd,
    source: impl AsRef<Path>,
    directory: impl AsFd,
    name: impl AsRef<Path>,
) -> io::Result<()> {
    rustix::fs::renameat_with(
        stage,
        source.as_ref(),
        directory,
        name.as_ref(),
        rustix::fs::RenameFlags::NOREPLACE,
    )
    .map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quirks::*;
    use std::fs::{self, File};

    struct Place(tempfile::TempDir);

    impl Place {
        fn new() -> Self {
            let place = Self(tempfile::tempdir().unwrap());
            fs::create_dir(place.0.path().join(".xxpart-1")).unwrap();
            fs::write(place.stage().join("encoded.mp4"), b"complete").unwrap();
            place
        }

        fn stage(&self) -> std::path::PathBuf {
            self.0.path().join(".xxpart-1")
        }

        fn publish(&self, on: u32) -> io::Result<()> {
            let (stage, dir) = (File::open(self.stage())?, File::open(self.0.path())?);
            crate::share_tests::with(on, || {
                publish_complete(&stage, "encoded.mp4".as_ref(), &dir, "film.mp4".as_ref())
            })
        }

        fn finish(&self) -> usize {
            finish_publications(&File::open(self.0.path()).unwrap()).unwrap()
        }

        fn film(&self) -> Vec<u8> {
            fs::read(self.0.path().join("film.mp4")).unwrap()
        }
    }

    #[test]
    fn publishes_where_no_rename_refuses_to_replace() {
        for on in [NO_REPLACE_INVAL, NO_REPLACE_INVAL | NO_HARDLINK] {
            let place = Place::new();
            place.publish(on).unwrap();
            assert_eq!(place.film(), b"complete");
            assert_eq!(fs::read_dir(place.stage()).unwrap().count(), 0);

            let place = Place::new();
            fs::write(place.0.path().join("film.mp4"), b"previous").unwrap();
            let refused = place.publish(on).unwrap_err();
            assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists);
            assert_eq!(place.film(), b"previous");
            assert!(place.stage().join("encoded.mp4").exists());
        }
    }

    #[test]
    fn an_interrupted_publication_is_finished_and_leaves_no_empty_file() {
        let crash = NO_REPLACE_INVAL | NO_HARDLINK | CRASH_AFTER_CLAIM;
        let place = Place::new();
        place.publish(crash).unwrap_err();
        assert_eq!(place.film(), b"");
        // Another test starting a program can hold a copy of the note's lock for a moment.
        let done = (0..200).any(|_| {
            place.finish() == 1 || {
                std::thread::sleep(Duration::from_millis(10));
                false
            }
        });
        assert!(done);
        assert_eq!(place.film(), b"complete");
        assert!(!place.stage().exists());
        assert_eq!(place.finish(), 0);
    }

    #[test]
    fn only_our_own_empty_file_is_filled() {
        let crash = NO_REPLACE_INVAL | NO_HARDLINK | CRASH_AFTER_CLAIM;
        let place = Place::new();
        let film = place.0.path().join("film.mp4");
        place.publish(crash).unwrap_err();
        // Another program is still at it.
        let note = File::open(place.stage().join(NOTE)).unwrap();
        // Another test starting a program can hold a copy of the note's lock for a moment.
        let locked = (0..200).any(|_| {
            flock(&note, FlockOperation::NonBlockingLockExclusive).is_ok() || {
                std::thread::sleep(Duration::from_millis(10));
                false
            }
        });
        assert!(locked);
        assert_eq!(place.finish(), 0);
        drop(note);
        // An empty file from some other day.
        let file = File::options().write(true).open(&film).unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(3600);
        file.set_modified(old).unwrap();
        assert_eq!(place.finish(), 0);
        assert_eq!(place.film(), b"");
        // Someone has written to it.
        fs::write(&film, b"new").unwrap();
        assert_eq!(place.finish(), 0);
        assert_eq!(place.film(), b"new");
        assert!(place.stage().join("encoded.mp4").exists());
    }

    #[test]
    fn conflict_leaves_both_files_intact() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join("stage"), b"complete").unwrap();
        fs::write(root.join("final"), b"previous").unwrap();
        let dir = File::open(root).unwrap();
        assert_eq!(
            publish_noreplace(&dir, "stage", &dir, "final")
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(root.join("stage")).unwrap(), b"complete");
        assert_eq!(fs::read(root.join("final")).unwrap(), b"previous");
        publish_noreplace(&dir, "stage", &dir, "free").unwrap();
        assert_eq!(fs::read(root.join("free")).unwrap(), b"complete");
        assert!(!root.join("stage").exists());
    }
}

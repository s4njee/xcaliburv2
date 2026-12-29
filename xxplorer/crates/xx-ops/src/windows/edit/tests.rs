use std::io::Write;
use std::time::Duration;

use super::*;
use crate::windows::trash::Trash;

struct Place {
    _temp: tempfile::TempDir,
    folder: PathBuf,
    jobs: PathBuf,
    history: UndoHistory,
}

impl Place {
    fn new() -> Self {
        let temp = crate::test_tempdir();
        let root = xx_core::paths::canonicalize(temp.path()).unwrap();
        let (folder, jobs) = (root.join("music"), root.join("jobs"));
        fs::create_dir(&folder).unwrap();
        Self {
            history: UndoHistory::new(jobs.clone()),
            folder,
            jobs,
            _temp: temp,
        }
    }

    fn file(&self, name: &str, contents: &[u8]) -> PathBuf {
        let path = self.folder.join(name);
        fs::write(&path, contents).unwrap();
        let file = File::options().write(true).open(&path).unwrap();
        file.set_modified(old_date()).unwrap();
        path
    }

    fn undo(&self) -> anyhow::Result<Option<usize>> {
        self.history.undo(&Trash)
    }

    /// The names in the folder: no stage may be left.
    fn names(&self) -> Vec<OsString> {
        let entries = fs::read_dir(&self.folder).unwrap();
        let mut names: Vec<_> = entries.map(|entry| entry.unwrap().file_name()).collect();
        names.sort();
        names
    }

    fn kept(&self) -> Vec<u64> {
        let entries = fs::read_dir(&self.jobs).unwrap();
        entries
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension() == Some("old-bytes".as_ref()))
            .map(|path| fs::metadata(path).unwrap().len())
            .collect()
    }
}

fn old_date() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_nanos(1_500_000_000_123_456_700)
}

fn date(path: &Path) -> SystemTime {
    fs::metadata(path).unwrap().modified().unwrap()
}

/// A long file with a tag at the front, and an old one at the end.
fn song(front: &[u8], back: u8) -> Vec<u8> {
    let sound = (0..400_000_u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 13) as u8);
    [front.to_vec(), sound.collect(), vec![back; 128]].concat()
}

fn write(contents: Vec<u8>) -> impl FnOnce(&mut File) -> anyhow::Result<()> {
    move |file| {
        file.set_len(0)?;
        file.rewind()?;
        file.write_all(&contents)?;
        Ok(())
    }
}

/// The access rules of `path`, as Windows writes them out.
fn rules(path: &Path) -> String {
    let shown = std::process::Command::new("icacls").arg(path).output();
    let shown = shown.unwrap();
    assert!(shown.status.success());
    String::from_utf8_lossy(&shown.stdout).into_owned()
}

#[test]
fn an_edit_and_its_undo_keep_the_file_whole() {
    let place = Place::new();
    let before = song(b"old tag", 1);
    let path = place.file("song", &before);
    let zone = place.folder.join("song:Zone.Identifier");
    fs::write(&zone, "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(old_date())
        .unwrap();
    // One rule of its own beside those of the folder.
    let ruled = std::process::Command::new("icacls")
        .arg(&path)
        .args(["/grant", "*S-1-5-32-546:(R)"])
        .output();
    assert!(ruled.unwrap().status.success());
    let (ours, created) = (rules(&path), fs::metadata(&path).unwrap().created());
    let same = |path: &Path| {
        assert_eq!(date(path), old_date());
        assert_eq!(rules(path), ours);
        assert_eq!(
            fs::metadata(path).unwrap().created().unwrap(),
            *created.as_ref().unwrap()
        );
        assert!(fs::read_to_string(&zone).unwrap().contains("ZoneId=3"));
    };
    let after = song(b"a longer new tag", 2);
    let mut batch = place.history.begin_edit().unwrap();
    assert!(batch.journal().is_none());
    assert!(batch.edit(&path, true, write(after.clone())).unwrap());
    assert!(batch.journal().is_some());
    // Undo doesn't touch a batch that is still being added to.
    assert_eq!(place.undo().unwrap(), None);
    drop(batch);

    assert!(fs::read(&path).unwrap() == after);
    same(&path);
    let last = place.history.last_operation().unwrap().unwrap();
    assert_eq!((last.kind, last.count), (OperationKind::Edit, 1));
    // Only what differs is kept, not the whole song.
    assert!(place.kept().iter().sum::<u64>() < 1000);

    assert_eq!(place.undo().unwrap(), Some(1));
    assert!(fs::read(&path).unwrap() == before);
    same(&path);
    assert_eq!(place.names(), ["song"]);
    assert!(place.kept().is_empty());
    assert_eq!(place.undo().unwrap(), None);
    assert_eq!(place.history.redo(&Trash).unwrap(), None);
}

/// One file of a batch that can't be changed stops neither the others nor their Undo.
#[test]
fn a_failure_halfway_through_a_batch() {
    let place = Place::new();
    let [a, b, c] = ["a", "b", "c"].map(|name| place.file(name, name.as_bytes()));
    let mut batch = place.history.begin_edit().unwrap();
    assert!(batch.edit(&a, false, write(b"A".to_vec())).unwrap());
    let failed = batch.edit(&b, true, |file| {
        file.write_all(b"half")?;
        bail!("no room")
    });
    assert_eq!(failed.unwrap_err().to_string(), "no room");
    assert!(!batch.edit(&b, true, |_| Ok(())).unwrap());
    // Another program writes to it.
    let writer = File::options().append(true).open(&b).unwrap();
    batch.edit(&b, true, write(b"B".to_vec())).unwrap_err();
    drop(writer);
    assert!(batch.edit(&c, true, write(b"C".to_vec())).unwrap());
    drop(batch);
    let read = || [&a, &b, &c].map(|path| fs::read_to_string(path).unwrap());
    assert_eq!(read(), ["A", "b", "C"]);
    assert_ne!(date(&a), old_date());
    assert_eq!(place.names(), ["a", "b", "c"]);
    assert_eq!(place.undo().unwrap(), Some(2));
    assert_eq!(read(), ["a", "b", "c"]);
    assert_eq!(date(&a), old_date());
}

#[test]
fn a_batch_that_changes_nothing_leaves_no_journal() {
    let place = Place::new();
    let path = place.file("a", b"a");
    let mut batch = place.history.begin_edit().unwrap();
    assert!(!batch.edit(&path, true, |_| Ok(())).unwrap());
    drop(batch);
    assert_eq!(fs::read_dir(&place.jobs).unwrap().count(), 0);
}

#[test]
fn a_crash_on_either_side_of_the_swap_can_be_undone() {
    for (point, during) in [(Point::BeforeSwap, "old"), (Point::AfterSwap, "new")] {
        let place = Place::new();
        let [first, path] = ["first", "path"].map(|name| place.file(name, b"old"));
        let mut batch = place.history.begin_edit().unwrap();
        assert!(batch.edit(&first, true, write(b"new".to_vec())).unwrap());
        CRASH.set(Some(point));
        batch.edit(&path, true, write(b"new".to_vec())).unwrap_err();
        drop(batch);
        assert_eq!(fs::read_to_string(&path).unwrap(), during);
        assert_eq!(place.undo().unwrap(), Some(2));
        for path in [&first, &path] {
            assert_eq!(fs::read_to_string(path).unwrap(), "old");
        }
        assert!(place.kept().is_empty());
    }
}

#[test]
fn undo_recovers_an_original_parked_before_publication() {
    let place = Place::new();
    let path = place.file("song", b"old");
    let mut batch = place.history.begin_edit().unwrap();
    CRASH.set(Some(Point::BeforeSwap));
    assert!(batch.edit(&path, false, write(b"new".to_vec())).is_err());
    let mut edit = batch.batch.edits().next().unwrap().clone();
    drop(batch);

    let dir = edit.parent.open().unwrap();
    let stage = dir.create_stage(".xxpart-edit-recovery").unwrap();
    edit.parking = Some(Parking {
        stage: stage.pin().unwrap(),
        previous: edit.original,
    });
    stage
        .0
        .publish_from(
            &dir.0,
            path.file_name().unwrap(),
            edit.original.stamp().stamp,
            OsStr::new(EDIT_PREVIOUS_NAME),
        )
        .unwrap();
    assert!(!path.exists());

    let encoded = serde_json::to_string(&edit).unwrap();
    let mut reopened: Edited = serde_json::from_str(&encoded).unwrap();
    reopened.undo(&Past::default(), |_| Ok(())).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"old");
    assert!(reopened.restored.is_some());
}

#[test]
fn undo_that_died_after_putting_a_file_back_can_go_on() {
    let place = Place::new();
    let [a, b] = ["a", "b"].map(|name| place.file(name, b"old"));
    let mut batch = place.history.begin_edit().unwrap();
    for path in [&a, &b] {
        assert!(batch.edit(path, true, write(b"new".to_vec())).unwrap());
    }
    drop(batch);
    CRASH.set(Some(Point::AfterSwap));
    place.undo().unwrap_err();
    assert_eq!(fs::read_to_string(&b).unwrap(), "old");
    assert_eq!(fs::read_to_string(&a).unwrap(), "new");
    assert_eq!(place.undo().unwrap(), Some(2));
    assert_eq!(fs::read_to_string(&a).unwrap(), "old");
}

/// What another app saves at the last moment stays.
#[test]
fn a_file_saved_meanwhile_stays() {
    let place = Place::new();
    let path = place.file("a", b"old");
    let mut batch = place.history.begin_edit().unwrap();
    let saved = batch.edit(&path, true, |file| {
        fs::write(&path, b"saved during").unwrap();
        write(b"new".to_vec())(file)
    });
    assert!(saved.unwrap_err().to_string().contains("changed meanwhile"));
    assert_eq!(fs::read(&path).unwrap(), b"saved during");
    drop(batch);

    // The step itself looks once more.
    let dir = Dir::open_absolute(&place.folder).unwrap();
    let before = look(&dir, "a".as_ref()).unwrap().unwrap();
    fs::remove_file(&path).unwrap();
    fs::write(&path, b"saved last").unwrap();
    place.file("other", b"new");
    swap(&dir, "a".as_ref(), before, &dir, "other".as_ref(), None).unwrap_err();
    assert_eq!(fs::read(&path).unwrap(), b"saved last");
    assert_eq!(place.names(), ["a", "other"]);
    assert_eq!(place.undo().unwrap(), None);
}

#[test]
fn undo_leaves_a_file_that_changed_since() {
    let place = Place::new();
    let path = place.file("a", b"old");
    let mut batch = place.history.begin_edit().unwrap();
    assert!(batch.edit(&path, true, write(b"new".to_vec())).unwrap());
    drop(batch);
    fs::write(&path, b"newer").unwrap();
    let error = place.undo().unwrap_err();
    assert!(error.to_string().contains("changed since"), "{error:#}");
    assert_eq!(fs::read(&path).unwrap(), b"newer");
}

#[test]
fn undo_leaves_a_replacement_with_the_same_contents() {
    let place = Place::new();
    let path = place.file("song", b"old");
    let mut batch = place.history.begin_edit().unwrap();
    assert!(batch.edit(&path, true, write(b"edited".to_vec())).unwrap());
    drop(batch);
    let edited = path.with_file_name("edited original");
    fs::rename(&path, &edited).unwrap();
    fs::write(&path, b"edited").unwrap();

    let reopened = UndoHistory::new(place.jobs.clone());
    let refused = reopened.undo(&Trash).unwrap_err();
    assert!(refused.to_string().contains("changed since"), "{refused:#}");
    assert_eq!(fs::read(&path).unwrap(), b"edited");
    assert_eq!(fs::read(&edited).unwrap(), b"edited");
}

/// Each edit gives the file a new identity, and older steps still know it.
#[test]
fn a_copy_that_was_edited_twice_is_undone_in_turn() {
    let place = Place::new();
    let source = place.file("source", b"one");
    let target = place.folder.join("target");
    fs::create_dir(&target).unwrap();
    let mut job = crate::Job::create(
        &place.jobs,
        &[source],
        &target,
        crate::Transfer::Copy,
        |_| Ok(()),
    )
    .unwrap();
    assert!(job.run(|_| Ok(())).unwrap().errors.is_empty());
    drop(job);
    let path = target.join("source");
    for contents in ["two", "three"] {
        let mut batch = place.history.begin_edit().unwrap();
        assert!(batch.edit(&path, true, write(contents.into())).unwrap());
    }
    for contents in ["two", "one"] {
        assert_eq!(place.undo().unwrap(), Some(1));
        assert_eq!(fs::read_to_string(&path).unwrap(), contents);
    }
    assert_eq!(place.undo().unwrap(), Some(1));
    assert!(!path.exists(), "the copy went to the Recycle Bin");
}

#[test]
fn links_and_read_only_files_are_refused() {
    let place = Place::new();
    let path = place.file("a", b"old");
    let mut batch = place.history.begin_edit().unwrap();
    let mut refused = |path: &Path| {
        let result = batch.edit(path, true, write(b"new".to_vec()));
        result.unwrap_err().to_string()
    };
    let twin = place.folder.join("twin");
    fs::hard_link(&path, &twin).unwrap();
    assert!(refused(&path).contains("hard links"));
    fs::remove_file(twin).unwrap();
    let link = place.folder.join("link");
    // Not everyone may make one.
    if std::os::windows::fs::symlink_file("a", &link).is_ok() {
        assert_eq!(refused(&link), "It isn't a regular file");
    }
    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&path, permissions.clone()).unwrap();
    assert_eq!(refused(&path), "It is read-only");
    #[allow(clippy::permissions_set_readonly_false)] // It means nothing more on Windows.
    permissions.set_readonly(false);
    fs::set_permissions(&path, permissions).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"old");
}

use std::cell::RefCell;
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, UNIX_EPOCH};

use super::*;
use crate::patch::BLOCK;
use crate::quirks;

type Racer = Box<dyn FnOnce()>;

thread_local! {
    static RACE: RefCell<Option<Racer>> = const { RefCell::new(None) };
}

/// Runs between the last check and the swap.
pub(super) fn race() {
    if let Some(racer) = RACE.with(|race| race.borrow_mut().take()) {
        racer();
    }
}

struct Place {
    temp: tempfile::TempDir,
    history: UndoHistory,
    trash: Trash,
}

impl Place {
    fn new() -> Self {
        quirks::set(0);
        let temp = crate::test_tempdir();
        fs::create_dir(temp.path().join("music")).unwrap();
        Self {
            history: UndoHistory::new(temp.path().join("jobs")),
            trash: Trash::new(&temp.path().join("data")),
            temp,
        }
    }

    fn file(&self, name: &str, contents: &[u8]) -> PathBuf {
        let path = self.temp.path().join("music").join(name);
        fs::write(&path, contents).unwrap();
        let file = File::options().write(true).open(&path).unwrap();
        file.set_modified(old_date()).unwrap();
        path
    }

    fn undo(&self) -> anyhow::Result<Option<usize>> {
        self.history.undo(&self.trash)
    }

    /// The names in the folder: no stage may be left.
    fn names(&self) -> Vec<OsString> {
        let mut names: Vec<_> = fs::read_dir(self.temp.path().join("music"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    }

    fn kept(&self) -> usize {
        fs::read_dir(self.temp.path().join("jobs"))
            .unwrap()
            .filter(|entry| {
                let path = entry.as_ref().unwrap().path();
                path.extension() == Some("old-bytes".as_ref())
            })
            .count()
    }
}

fn old_date() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_500_000_000)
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

#[test]
fn an_edit_and_its_undo_keep_the_file_whole() {
    let place = Place::new();
    let before = song(b"old tag", 1);
    let path = place.file("song", &before);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    let after = song(b"a longer new tag", 2);
    let mut batch = place.history.begin_edit().unwrap();
    assert!(batch.journal().is_none());
    assert!(batch.edit(&path, true, write(after.clone())).unwrap());
    assert!(batch.journal().is_some());
    // Undo doesn't touch a batch that is still being added to.
    assert_eq!(place.undo().unwrap(), None);
    drop(batch);

    assert!(fs::read(&path).unwrap() == after);
    let meta = fs::metadata(&path).unwrap();
    assert_eq!(meta.modified().unwrap(), old_date());
    assert_eq!(meta.mode() & 0o777, 0o640);
    let last = place.history.last_operation().unwrap().unwrap();
    assert_eq!((last.kind, last.count), (OperationKind::Edit, 1));
    // Only what differs is kept, not the whole song.
    let jobs = fs::read_dir(place.temp.path().join("jobs")).unwrap();
    let kept = jobs.map(|entry| entry.unwrap().path());
    let kept = kept
        .filter(|path| path.extension() == Some("old-bytes".as_ref()))
        .map(|path| fs::metadata(path).unwrap().len());
    assert!(kept.sum::<u64>() < 1000);

    assert_eq!(place.undo().unwrap(), Some(1));
    assert!(fs::read(&path).unwrap() == before);
    let meta = fs::metadata(&path).unwrap();
    assert_eq!(meta.modified().unwrap(), old_date());
    assert_eq!(meta.mode() & 0o777, 0o640);
    assert_eq!(place.names(), ["song"]);
    assert_eq!(place.kept(), 0);
    assert_eq!(place.undo().unwrap(), None);
}

#[test]
fn every_shape_of_change_comes_back() {
    let long = song(b"", 0);
    for (before, after) in [
        (b"a".to_vec(), b"b".to_vec()),
        (b"".to_vec(), b"new".to_vec()),
        (b"same start".to_vec(), b"same start, more".to_vec()),
        (b"aaaaaaaa".to_vec(), b"aaaa".to_vec()),
        (vec![7; 300], vec![7; 301]),
        (long.clone(), long[..BLOCK].to_vec()),
        (long[..BLOCK * 2].to_vec(), long.clone()),
        (long.clone(), [b"x".to_vec(), long.clone()].concat()),
        (long.clone(), long[1..].to_vec()),
    ] {
        let place = Place::new();
        let path = place.file("file", &before);
        let mut batch = place.history.begin_edit().unwrap();
        assert!(batch.edit(&path, false, write(after.clone())).unwrap());
        drop(batch);
        assert!(fs::read(&path).unwrap() == after);
        assert_ne!(fs::metadata(&path).unwrap().modified().unwrap(), old_date());
        assert_eq!(place.undo().unwrap(), Some(1));
        assert!(fs::read(&path).unwrap() == before);
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), old_date());
    }
}

/// One file of a batch that can't be changed stops neither the others nor their Undo.
#[test]
fn a_failure_halfway_through_a_batch() {
    let place = Place::new();
    let [a, b, c] = ["a", "b", "c"].map(|name| place.file(name, name.as_bytes()));
    let mut batch = place.history.begin_edit().unwrap();
    assert!(batch.edit(&a, true, write(b"A".to_vec())).unwrap());
    let failed = batch.edit(&b, true, |file| {
        file.write_all(b"half")?;
        anyhow::bail!("no room")
    });
    assert_eq!(failed.unwrap_err().to_string(), "no room");
    assert!(
        !batch.edit(&b, true, |_| Ok(())).unwrap(),
        "nothing changed"
    );
    assert!(batch.edit(&c, true, write(b"C".to_vec())).unwrap());
    drop(batch);
    let read = || [&a, &b, &c].map(|path| fs::read_to_string(path).unwrap());
    assert_eq!(read(), ["A", "b", "C"]);
    assert_eq!(place.names(), ["a", "b", "c"]);
    assert_eq!(place.undo().unwrap(), Some(2));
    assert_eq!(read(), ["a", "b", "c"]);
}

#[test]
fn a_batch_that_changes_nothing_leaves_no_journal() {
    let place = Place::new();
    let path = place.file("a", b"a");
    let mut batch = place.history.begin_edit().unwrap();
    assert!(!batch.edit(&path, true, |_| Ok(())).unwrap());
    drop(batch);
    assert_eq!(
        fs::read_dir(place.temp.path().join("jobs"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn a_crash_on_either_side_of_the_swap_can_be_undone() {
    for (point, during) in [
        (quirks::CRASH_BEFORE_SWAP, "old"),
        (quirks::CRASH_AFTER_SWAP, "new"),
    ] {
        let place = Place::new();
        let [first, path] = ["first", "path"].map(|name| place.file(name, b"old"));
        let mut batch = place.history.begin_edit().unwrap();
        assert!(batch.edit(&first, true, write(b"new".to_vec())).unwrap());
        quirks::set(point);
        batch.edit(&path, true, write(b"new".to_vec())).unwrap_err();
        drop(batch);
        assert_eq!(fs::read_to_string(&path).unwrap(), during);
        assert_eq!(place.undo().unwrap(), Some(2));
        for path in [&first, &path] {
            assert_eq!(fs::read_to_string(path).unwrap(), "old");
        }
        assert_eq!(place.kept(), 0);
    }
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
    quirks::set(quirks::CRASH_AFTER_SWAP);
    place.undo().unwrap_err();
    assert_eq!(fs::read_to_string(&b).unwrap(), "old");
    assert_eq!(fs::read_to_string(&a).unwrap(), "new");
    assert_eq!(place.undo().unwrap(), Some(2));
    assert_eq!(fs::read_to_string(&a).unwrap(), "old");
}

/// What another app saves at the last moment stays, with and without a swap in one step.
#[test]
fn a_file_saved_meanwhile_stays() {
    let place = Place::new();
    let path = place.file("a", b"old");
    let other = path.clone();
    let mut batch = place.history.begin_edit().unwrap();
    let saved = batch.edit(&path, true, |file| {
        fs::write(&other, b"saved during").unwrap();
        write(b"new".to_vec())(file)
    });
    assert!(saved.unwrap_err().to_string().contains("changed meanwhile"));
    assert_eq!(fs::read(&path).unwrap(), b"saved during");

    let other = path.clone();
    RACE.with(|race| {
        *race.borrow_mut() = Some(Box::new(move || {
            fs::remove_file(&other).unwrap();
            fs::write(&other, b"saved last").unwrap();
        }));
    });
    let saved = batch.edit(&path, true, write(b"new".to_vec()));
    assert!(saved.unwrap_err().to_string().contains("changed meanwhile"));
    assert_eq!(fs::read(&path).unwrap(), b"saved last");
    drop(batch);
    assert_eq!(place.names(), ["a"]);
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

/// Each edit builds on the one before, so they come back in turn.
#[test]
fn two_edits_of_one_file_are_undone_in_turn() {
    let place = Place::new();
    let path = place.file("a", b"one");
    for contents in ["two", "three"] {
        let mut batch = place.history.begin_edit().unwrap();
        assert!(batch.edit(&path, true, write(contents.into())).unwrap());
    }
    for contents in ["two", "one"] {
        assert_eq!(place.undo().unwrap(), Some(1));
        assert_eq!(fs::read_to_string(&path).unwrap(), contents);
    }
}

#[test]
fn a_share_without_swaps_works_too() {
    let place = Place::new();
    let path = place.file("a", b"old");
    quirks::set(quirks::EXCHANGE_INVAL);
    let mut batch = place.history.begin_edit().unwrap();
    assert!(batch.edit(&path, true, write(b"new".to_vec())).unwrap());
    drop(batch);
    assert_eq!(fs::read(&path).unwrap(), b"new");
    assert_eq!(place.undo().unwrap(), Some(1));
    assert_eq!(fs::read(&path).unwrap(), b"old");
    assert_eq!(place.names(), ["a"]);
    quirks::set(0);
}

#[test]
fn links_and_read_only_files_are_refused() {
    let place = Place::new();
    let path = place.file("a", b"old");
    let folder = path.parent().unwrap();
    std::os::unix::fs::symlink("a", folder.join("link")).unwrap();
    let mut batch = place.history.begin_edit().unwrap();
    let mut refused = |path: &Path| {
        let result = batch.edit(path, true, write(b"new".to_vec()));
        result.unwrap_err().to_string()
    };
    assert_eq!(refused(&folder.join("link")), "It isn't a regular file");
    fs::hard_link(&path, folder.join("twin")).unwrap();
    assert!(refused(&path).contains("hard links"));
    fs::remove_file(folder.join("twin")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
    assert_eq!(refused(&path), "It is read-only");
    assert_eq!(fs::read(&path).unwrap(), b"old");
}

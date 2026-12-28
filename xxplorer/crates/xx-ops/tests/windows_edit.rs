//! Changing files in place on sticks and shares, on Windows. The rest is in `windows/edit/tests.rs`.
#![cfg(windows)]

use std::fs;
use std::io::{Seek, Write};
use std::time::{Duration, SystemTime};

use xx_ops::{Trash, UndoHistory};

/// In the folders that `XXPLORER_TEST_FAT` names. They can't all replace a file that is open.
#[test]
#[ignore = "needs a stick or a share"]
fn a_file_on_a_stick_is_changed_and_put_back() {
    let places = std::env::var("XXPLORER_TEST_FAT").expect("folders on sticks or a share");
    for place in places.split(';') {
        println!("{place}");
        let disk = tempfile::tempdir_in(place).unwrap();
        let jobs = tempfile::tempdir().unwrap();
        let history = UndoHistory::new(jobs.path().to_owned());
        let path = disk.path().join("song");
        fs::write(&path, "old").unwrap();
        // Even, as FAT's dates go in steps of two seconds.
        let date = SystemTime::UNIX_EPOCH + Duration::from_secs(1_500_000_000);
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(date).unwrap();
        drop(file);
        let modified = || fs::metadata(&path).unwrap().modified().unwrap();
        for contents in ["new", "newer"] {
            let mut batch = history.begin_edit().unwrap();
            let changed = batch.edit(&path, true, |file| {
                file.rewind()?;
                Ok(file.write_all(contents.as_bytes())?)
            });
            assert!(changed.unwrap());
            assert_eq!(fs::read_to_string(&path).unwrap(), contents);
            assert_eq!(modified(), date);
        }
        for contents in ["new", "old"] {
            assert_eq!(history.undo(&Trash).unwrap(), Some(1));
            assert_eq!(fs::read_to_string(&path).unwrap(), contents);
            assert_eq!(modified(), date);
        }
        for e in fs::read_dir(disk.path()).unwrap() { println!("LEFT {:?}", e.unwrap().path()); }
        assert_eq!(fs::read_dir(disk.path()).unwrap().count(), 1);
    }
}

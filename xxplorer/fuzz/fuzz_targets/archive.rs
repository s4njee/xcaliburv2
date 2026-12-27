//! Archives: their list, then a whole extraction. Nothing may appear beside the destination.
#![no_main]

use std::fs;
use std::path::Path;

use libfuzzer_sys::fuzz_target;
use xx_ops::JobControl;

/// More than this isn't extracted: it would only test the disk.
const MOST: u64 = 16 << 20;

fuzz_target!(|bytes: &[u8]| {
    let work = tempfile::tempdir().unwrap();
    let work = work.path();
    let archive = work.join("archive");
    fs::write(&archive, bytes).unwrap();
    fs::write(work.join("witness"), "untouched").unwrap();
    let control = JobControl::default();
    let Ok(entries) = xx_ops::archive::list(&archive, &control) else {
        return;
    };
    for entry in &entries {
        assert!(entry.path.is_relative(), "{:?}", entry.path);
        let mut parts = entry.path.components();
        assert!(
            parts.all(|part| matches!(part, std::path::Component::Normal(_))),
            "{:?}",
            entry.path
        );
    }
    if entries.len() > 2000 || entries.iter().map(|e| e.size.min(MOST)).sum::<u64>() >= MOST {
        return;
    }
    let done = xx_ops::archive::extract(&archive, &work.join("out"), &control, |_| Ok(()));
    let mut left = names(work);
    left.retain(|name| name != "archive" && name != "witness");
    // Either all of it is there or nothing is.
    let expected: &[&str] = if done.is_ok() { &["out"] } else { &[] };
    assert_eq!(left, expected, "{done:?}");
    assert_eq!(fs::read(work.join("witness")).unwrap(), b"untouched");
    assert_eq!(fs::read(&archive).unwrap(), bytes);
});

fn names(folder: &Path) -> Vec<String> {
    (fs::read_dir(folder).unwrap())
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect()
}

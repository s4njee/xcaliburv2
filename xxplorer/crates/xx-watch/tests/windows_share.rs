//! A share whose server goes away and comes back, and one that can't tell of changes (WIN-L03).
//! `XXPLORER_TEST_DROP` is `folder;stop;start`: a folder on a share, and command lines that stop
//! and start its server. `XXPLORER_TEST_MUTE` is a folder on a share without change notices.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use xx_watch::{Change, DirWatcher};

fn watch(folder: &Path) -> (DirWatcher, Receiver<Vec<Change>>) {
    let (tx, rx) = mpsc::channel();
    let mut watcher = DirWatcher::new(move |changes| {
        let _ = tx.send(changes);
    })
    .unwrap();
    watcher.set_dirs([folder]);
    assert!(watcher.flush(Duration::from_secs(30)));
    (watcher, rx)
}

fn until(what: &str, limit: u64, heard: &Receiver<Vec<Change>>, wanted: &Change) {
    let start = Instant::now();
    while let Some(left) = Duration::from_secs(limit).checked_sub(start.elapsed()) {
        if let Ok(changes) = heard.recv_timeout(left)
            && changes.contains(wanted)
        {
            println!("{what}: {} s", start.elapsed().as_secs());
            return;
        }
    }
    panic!("{what}: not heard");
}

fn run(line: &str) {
    let status = Command::new("cmd").args(["/c", line]).status().unwrap();
    assert!(status.success(), "{line}");
}

#[test]
#[ignore = "needs a share whose server may be stopped"]
fn a_share_that_was_gone_is_watched_again() {
    let given = std::env::var("XXPLORER_TEST_DROP").expect("XXPLORER_TEST_DROP names it");
    let [folder, stop, start] = given.splitn(3, ';').collect::<Vec<_>>()[..] else {
        panic!("three parts");
    };
    let folder = PathBuf::from(folder);
    let (_watcher, heard) = watch(&folder);
    let first = folder.join("first");
    std::fs::write(&first, "1").unwrap();
    until("A change", 10, &heard, &Change::Path(first.clone()));
    std::thread::sleep(Duration::from_secs(2));
    while heard.try_recv().is_ok() {}

    run(stop);
    until("The loss", 90, &heard, &Change::Rescan(folder.clone()));
    let asked = Instant::now();
    let listed = std::fs::read_dir(&folder).is_ok();
    println!(
        "Listed without a server: {listed}, {} s",
        asked.elapsed().as_secs()
    );
    assert!(!listed);
    run(start);
    until("The return", 90, &heard, &Change::Rescan(folder.clone()));
    let second = folder.join("second");
    std::fs::write(&second, "2").unwrap();
    until(
        "A change after it",
        10,
        &heard,
        &Change::Path(second.clone()),
    );
    std::fs::remove_file(first).unwrap();
    std::fs::remove_file(second).unwrap();
}

#[test]
#[ignore = "needs a share without change notices"]
fn a_share_that_cannot_tell_is_looked_at() {
    let folder = PathBuf::from(std::env::var_os("XXPLORER_TEST_MUTE").expect("a folder"));
    let (_watcher, heard) = watch(&folder);
    // By then it is known that nothing will be told.
    std::thread::sleep(Duration::from_secs(20));
    while heard.try_recv().is_ok() {}
    std::fs::write(folder.join("new"), "1").unwrap();
    until("A look", 40, &heard, &Change::Rescan(folder.clone()));
    assert!(
        heard.recv_timeout(Duration::from_secs(25)).is_err(),
        "nothing changed since"
    );
    std::fs::remove_file(folder.join("new")).unwrap();
}

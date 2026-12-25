//! Ejecting a disk image: `XXPLORER_TEST_EJECT` names two drives on one, `U:\;V:\`, with nothing
//! on them. They are gone afterwards. A real USB drive takes another way out, which needs one.
#![cfg(windows)]

use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Stdio};

use xx_sys::mounts::{Volume, current_volumes};

fn volume(root: &str) -> Option<Volume> {
    (current_volumes().into_iter())
        .find(|volume| volume.mount_point.as_deref() == Some(OsStr::new(root).as_ref()))
}

#[test]
#[ignore = "needs a disk image to eject"]
fn a_disk_goes_with_all_its_volumes_once_nothing_on_it_is_open() {
    let drives = std::env::var("XXPLORER_TEST_EJECT").expect("XXPLORER_TEST_EJECT names them");
    let (first, second) = drives.split_once(';').unwrap();
    let (one, two) = (volume(first).unwrap(), volume(second).unwrap());
    assert!(
        one.can_eject && one.image && two.can_eject,
        "{one:?} {two:?}"
    );
    assert_eq!(one.drive, two.drive);
    assert_eq!(one.name(), "XXONE");
    let block = one.block.unwrap();

    // Each filesystem takes another name, and the rest of the disk keeps its own.
    xx_sys::drives::rename(&block, "Other name", None).unwrap();
    xx_sys::drives::rename(two.block.as_ref().unwrap(), "", None).unwrap();
    assert_eq!(volume(first).unwrap().label, "Other name (U:)");
    assert_eq!(volume(second).unwrap().label, "Local Disk (V:)");

    // Another program works in a folder of the one that isn't asked for.
    let folder = Path::new(second).join("folder");
    std::fs::create_dir(&folder).unwrap();
    let mut child = Command::new("cmd.exe")
        .args(["/d", "/q", "/k"])
        .current_dir(&folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let refused = xx_sys::drives::eject(&block, Some(first.as_ref()));
    drop(child.stdin.take());
    child.wait().unwrap();
    let busy = refused.unwrap_err().busy.expect("it is in use");
    assert!(
        (busy.iter()).any(|(id, name)| *id == child.id() && name.eq_ignore_ascii_case("cmd.exe")),
        "{busy:?}"
    );
    assert!(volume(first).is_some() && volume(second).is_some());

    // And one that has a file open: what it prints goes there.
    let file = std::fs::File::create(Path::new(first).join("file")).unwrap();
    let mut child = Command::new("cmd.exe")
        .args(["/d", "/q", "/k"])
        .stdin(Stdio::piped())
        .stdout(file)
        .spawn()
        .unwrap();
    let refused = xx_sys::drives::eject(&block, Some(first.as_ref()));
    drop(child.stdin.take());
    child.wait().unwrap();
    let busy = refused.unwrap_err().busy.expect("it is in use");
    assert!(busy.iter().any(|(id, _)| *id == child.id()), "{busy:?}");

    xx_sys::drives::eject(&block, Some(first.as_ref())).unwrap();
    assert!(volume(first).is_none() && volume(second).is_none());
}

//! Ejecting a disk image: `XXPLORER_TEST_EJECT` names two drives on one, `U:\;V:\`, and
//! `XXPLORER_TEST_EJECT_MOUNT` names a third volume mounted only in a folder. A real USB drive
//! uses a different removal path.
#![cfg(windows)]

use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use xx_sys::mounts::{Volume, current_volumes, wait_for_change};
use xx_winapi::folder_watch::{FolderWatch, Heard};

fn volume(root: &str) -> Option<Volume> {
    (current_volumes().into_iter())
        .find(|volume| volume.mount_point.as_deref() == Some(OsStr::new(root).as_ref()))
}

/// What `find` gives. Windows lists a drive a moment after it got its letter.
fn soon(mut find: impl FnMut() -> Option<Volume>) -> Volume {
    for _ in 0..100 {
        if let Some(volume) = find() {
            return volume;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("not listed: {:?}", current_volumes());
}

/// Folders that are watched, and what is heard of them.
struct Watched {
    heard: Receiver<(String, Heard)>,
    _watches: Vec<FolderWatch>,
}

impl Watched {
    fn new(folders: &[&str]) -> Self {
        let (tx, heard) = channel();
        let watch = |folder: &&str| {
            let (name, tx) = (folder.to_string(), tx.clone());
            FolderWatch::new(folder.as_ref(), false, move |what| {
                let _ = tx.send((name.clone(), what));
            })
            .unwrap()
        };
        Self {
            heard,
            _watches: folders.iter().map(watch).collect(),
        }
    }

    fn hears(&mut self, folder: &str, wanted: impl Fn(&Heard) -> bool) {
        let start = Instant::now();
        while let Ok((from, what)) = self.heard.recv_timeout(Duration::from_secs(10)) {
            println!("{from} {what:?} after {:?}", start.elapsed());
            if from == folder && wanted(&what) {
                return;
            }
        }
        panic!("{folder}: not heard");
    }
}

/// `XXPLORER_TEST_REMOVE` names two drives, each with its disk: `N:\;SCSI\DISK…|O:\;SCSI\DISK…`. This
/// is how a USB drive goes: Windows asks everyone who has something open on it. One that was
/// refused is left alone by Windows until it starts again, so the second is another.
#[test]
#[ignore = "needs disk images to remove"]
fn a_device_goes_while_its_folder_is_watched() {
    let names = std::env::var("XXPLORER_TEST_REMOVE").expect("XXPLORER_TEST_REMOVE names them");
    let (stays, goes) = names.split_once('|').unwrap();
    let remove = |names: &str| {
        let (root, device) = names.split_once(';').unwrap();
        let mut watched = Watched::new(&[root]);
        let done = Command::new("pnputil")
            .args(["/remove-device", device])
            .output()
            .unwrap();
        println!("{done:?}");
        let gone = volume(root).is_none();
        watched.hears(root, |what| {
            *what == if gone { Heard::Ended } else { Heard::Lost }
        });
        gone
    };

    let open = std::fs::File::create(Path::new(&stays[..3]).join("open")).unwrap();
    assert!(!remove(stays), "it went while a file was open");
    drop(open);
    assert!(remove(goes), "the watch kept it");
}

#[test]
#[ignore = "needs a disk image to eject"]
fn a_disk_goes_with_all_its_volumes_once_nothing_on_it_is_open() {
    let drives = std::env::var("XXPLORER_TEST_EJECT").expect("XXPLORER_TEST_EJECT names them");
    let (first, second) = drives.split_once(';').unwrap();
    let mounted = std::env::var_os("XXPLORER_TEST_EJECT_MOUNT")
        .expect("XXPLORER_TEST_EJECT_MOUNT names the folder-only mount");
    let mounted = Path::new(&mounted);
    let (one, two) = (soon(|| volume(first)), soon(|| volume(second)));
    assert!(
        one.can_eject && one.image && two.can_eject,
        "{one:?} {two:?}"
    );
    assert_eq!(one.drive, two.drive);
    assert_eq!(one.name(), "XXONE");
    let block = one.block.as_ref().unwrap();
    // A stale sidebar row must be refused even if the new volume is on the same disk.
    let mut stale = one.clone();
    assert!(one.uuid.is_some() && two.uuid.is_some() && one.uuid != two.uuid);
    stale.uuid = two.uuid.clone();
    let error = xx_sys::drives::eject_volume(&stale).unwrap_err();
    assert!(
        error
            .message
            .contains("no longer refers to the selected volume")
    );
    assert!(volume(first).is_some() && volume(second).is_some());

    // Each filesystem takes another name, and the rest of the disk keeps its own.
    xx_sys::drives::rename(block, "Other name", None).unwrap();
    xx_sys::drives::rename(two.block.as_ref().unwrap(), "", None).unwrap();
    assert_eq!(volume(first).unwrap().label, "Other name (U:)");
    assert_eq!(volume(second).unwrap().label, "Local Disk (V:)");

    // Both are watched, as when xxplorer shows them. That must not keep the disk here, whoever
    // ejects it: this call is what other programs do too.
    let mut watched = Watched::new(&[first, second]);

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
    let refused = xx_sys::drives::eject_volume(&one);
    drop(child.stdin.take());
    child.wait().unwrap();
    let busy = refused.unwrap_err().busy.expect("it is in use");
    assert!(
        (busy.iter()).any(|(id, name)| *id == child.id() && name.eq_ignore_ascii_case("cmd.exe")),
        "{busy:?}"
    );
    assert!(volume(first).is_some() && volume(second).is_some());

    // And one that has a file open: what it prints goes there.
    // The watches go on once it is clear that the disk stays.
    watched.hears(first, |what| *what == Heard::Lost);
    std::fs::write(Path::new(first).join("new"), "").unwrap();
    watched.hears(
        first,
        |what| matches!(what, Heard::Changed(names) if names.contains(&"new".into())),
    );

    let file = std::fs::File::create(Path::new(first).join("file")).unwrap();
    let mut child = Command::new("cmd.exe")
        .args(["/d", "/q", "/k"])
        .stdin(Stdio::piped())
        .stdout(file)
        .spawn()
        .unwrap();
    let refused = xx_sys::drives::eject_volume(&one);
    drop(child.stdin.take());
    child.wait().unwrap();
    let busy = refused.unwrap_err().busy.expect("it is in use");
    assert!(busy.iter().any(|(id, _)| *id == child.id()), "{busy:?}");

    // A folder-only sibling also has to be locked, and its holder named.
    let held = mounted.join("held");
    let mut child = Command::new("cmd.exe")
        .args(["/d", "/q", "/k"])
        .stdin(Stdio::piped())
        .stdout(std::fs::File::create(&held).unwrap())
        .spawn()
        .unwrap();
    let refused = xx_sys::drives::eject_volume(&one);
    drop(child.stdin.take());
    child.wait().unwrap();
    let busy = refused
        .unwrap_err()
        .busy
        .expect("the folder-only volume is in use");
    assert!(
        busy.iter()
            .any(|(id, name)| *id == child.id() && name.eq_ignore_ascii_case("cmd.exe")),
        "{busy:?}"
    );
    assert!(volume(first).is_some() && volume(second).is_some());
    std::fs::write(&held, "still attached").unwrap();

    xx_sys::drives::eject_volume(&one).unwrap();
    assert!(volume(first).is_none() && volume(second).is_none());
    assert!(!held.exists(), "the folder-only volume stayed mounted");
    watched.hears(first, |what| *what == Heard::Ended);
    drop(watched);

    // Plugged in again, it is noticed soon and has its letters.
    let Ok(image) = std::env::var("XXPLORER_TEST_EJECT_IMAGE") else {
        return;
    };
    let script = tempfile::NamedTempFile::new().unwrap();
    let lines = format!("select vdisk file=\"{image}\"\r\nattach vdisk\r\n");
    std::fs::write(script.path(), lines).unwrap();
    let waiting = std::thread::spawn(|| {
        let noticed = wait_for_change(Duration::from_secs(60));
        (noticed, Instant::now())
    });
    let attached = Command::new("diskpart")
        .arg("/s")
        .arg(script.path())
        .output()
        .unwrap();
    let there = Instant::now();
    assert!(attached.status.success(), "{attached:?}");
    let (noticed, when) = waiting.join().unwrap();
    let late = when.saturating_duration_since(there);
    println!("the drive was noticed {late:?} after it was attached");
    assert!(noticed && late < Duration::from_secs(2), "{late:?}");
    let again = Instant::now();
    while volume(first).is_none() || volume(second).is_none() {
        assert!(again.elapsed() < Duration::from_secs(2), "its letters");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(volume(first).unwrap().name(), "Other name");
}

/// `XXPLORER_TEST_RAW` names a drive that isn't formatted, `W:\`, on a disk image.
#[test]
#[ignore = "needs a disk image that isn't formatted"]
fn a_drive_that_cannot_be_read_is_listed_and_ejected() {
    let root = std::env::var("XXPLORER_TEST_RAW").expect("XXPLORER_TEST_RAW names it");
    let find = || (current_volumes().into_iter()).find(|volume| volume.id == root);
    let volume = soon(find);
    assert!(volume.can_eject && !volume.locked, "{volume:?}");
    assert_eq!(volume.mount_point, None);
    let why = xx_sys::drives::unreadable(&volume).unwrap();
    assert!(why.contains("isn't formatted"), "{why}");
    xx_sys::drives::eject(volume.block.as_ref().unwrap(), None).unwrap();
    assert!(find().is_none());
}

/// Two disk images that Windows gives no letter: one as Linux leaves a stick with ZFS, and one with
/// a Linux partition (WIN-H08).
#[test]
#[ignore = "needs disk images with ZFS's and Linux's kinds of partition"]
fn drives_made_for_linux_are_listed_and_explained() {
    for (kind, said) in [
        ("zfs", "partition type used by ZFS"),
        ("linux", "Linux partition"),
    ] {
        let find = || (current_volumes().into_iter()).find(|volume| volume.fs_type == kind);
        let volume = soon(find);
        assert_eq!(volume.mount_point, None);
        let why = xx_sys::drives::unreadable(&volume).unwrap();
        assert!(why.contains(said), "{why}");
        assert!(why.contains("did not mount or change it"), "{why}");
        assert!(volume.read_only && volume.block.is_none(), "{volume:?}");
        // An image without a letter can only be detached where it was attached.
        assert!(!volume.can_eject && volume.image, "{volume:?}");
    }
}

/// `XXPLORER_TEST_LOCKED` names a drive that BitLocker has locked, `X:\`, on a disk image, and
/// `XXPLORER_TEST_LOCKED_KEY` has its password, made for the test.
#[test]
#[ignore = "needs a disk image locked with BitLocker"]
fn a_locked_drive_is_listed_explained_and_opens_once_it_is_unlocked() {
    use xx_core::access::{Need, Reason, WindowsReason, diagnose};
    let root = std::env::var("XXPLORER_TEST_LOCKED").expect("XXPLORER_TEST_LOCKED names it");
    let find = || (current_volumes().into_iter()).find(|volume| volume.id == root);
    let volume = soon(find);
    assert!(volume.locked && volume.can_eject, "{volume:?}");
    assert_eq!(volume.mount_point, None);
    assert_eq!(xx_sys::drives::unreadable(&volume), None);
    let found = diagnose(Path::new(&root), Need::List);
    let Reason::Windows { why, .. } = &found.reason else {
        panic!("{found:?}");
    };
    assert_eq!(*why, WindowsReason::LockedDrive);
    assert!(!wait_for_change(Duration::from_secs(1)));

    // Windows' own window asks for the password.
    xx_sys::drives::ask_to_unlock(volume.block.as_ref().unwrap()).unwrap();
    let asks = || {
        let list = Command::new("tasklist.exe")
            .args(["/fi", "imagename eq bdeunlock.exe", "/v"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&list.stdout).into_owned()
    };
    let start = Instant::now();
    while !asks().contains("BitLocker") {
        assert!(start.elapsed() < Duration::from_secs(20), "{}", asks());
        std::thread::sleep(Duration::from_millis(200));
    }
    let closed = Command::new("taskkill.exe")
        .args(["/f", "/im", "bdeunlock.exe"])
        .status();
    assert!(closed.unwrap().success());

    let unlock = "Unlock-BitLocker -MountPoint $env:XXPLORER_TEST_LOCKED.TrimEnd('\\') -Password \
        (ConvertTo-SecureString $env:XXPLORER_TEST_LOCKED_KEY -AsPlainText -Force)";
    let mut child = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", unlock])
        // A newer PowerShell above this one leaves its own modules here.
        .env_remove("PSModulePath")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    // The app waits like this, over and over.
    assert!(wait_for_change(Duration::from_secs(60)));
    assert!(child.wait().unwrap().success());
    let volume = soon(find);
    assert!(!volume.locked, "{volume:?}");
    assert_eq!(volume.mount_point.as_deref(), Some(Path::new(&root)));
    assert_eq!(volume.name(), "XXLOCKED");
    xx_sys::drives::eject(volume.block.as_ref().unwrap(), None).unwrap();
}

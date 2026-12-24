//! A share with a drive letter, on a real (or this) computer: `XX_T03_SMB` names an empty one
//! that the current user may write to.
#![cfg(windows)]

use std::ffi::OsStr;
use std::path::PathBuf;

use xx_sys::mounts::{Volume, VolumeKind, current_volumes, unmount_as_user};
use xx_sys::network::is_busy;

fn mapped(root: &str) -> Option<Volume> {
    (current_volumes().into_iter())
        .find(|volume| volume.mount_point.as_deref() == Some(OsStr::new(root).as_ref()))
}

#[test]
#[ignore = "needs a share"]
fn a_mapped_share_is_disconnected_once_nothing_on_it_is_open() {
    let share = std::env::var("XX_T03_SMB").expect("XX_T03_SMB names the share");
    let root = "Y:\\";
    assert!(mapped(root).is_none(), "Y: is taken");
    let status = std::process::Command::new("net")
        .args(["use", "Y:", &share, "/persistent:no"])
        .status()
        .unwrap();
    assert!(status.success());
    let volume = mapped(root).unwrap();
    assert_eq!(volume.kind, VolumeKind::Network);
    assert!(volume.can_unmount);

    let file = PathBuf::from(root).join("XXT03-open");
    let open = std::fs::File::create(&file).unwrap();
    let error = unmount_as_user(root.as_ref()).unwrap_err();
    assert!(is_busy(&error), "{error:#}");
    assert!(mapped(root).is_some());

    drop(open);
    std::fs::remove_file(&file).unwrap();
    unmount_as_user(root.as_ref()).unwrap();
    assert!(mapped(root).is_none());
    assert!(unmount_as_user(root.as_ref()).is_err());
    assert!(unmount_as_user("C:\\Windows".as_ref()).is_err());
}

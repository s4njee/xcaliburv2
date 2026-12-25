//! WIN-T03 native verification. Optional physical checks are scoped to marked, disposable fixtures.
#![cfg(windows)]

use std::{ffi::OsStr, fs, io, path::PathBuf};
use xx_ops::windows::{
    Dir,
    trash::delete_route::{DeleteRoute, NoRecycle, PermanentOffer, RecycleRefused},
};

fn offer(dir: &Dir, name: &OsStr, reason: NoRecycle) -> io::Result<PermanentOffer> {
    match dir.route_delete(name)? {
        DeleteRoute::Ask(offer) if offer.reason == reason => Ok(*offer),
        DeleteRoute::Recycled(_) => Err(io::Error::other(
            "Expected a permanent offer, but Windows recycled the item",
        )),
        DeleteRoute::Ask(offer) => Err(io::Error::other(format!(
            "Unexpected permanent-delete reason: {:?}",
            offer.reason
        ))),
    }
}

#[test]
fn a_normal_local_file_is_recycled_and_not_offered_for_permanent_delete() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let name = OsStr::new("small.txt");
    let path = temp.path().join(name);
    fs::write(&path, b"small disposable item")?;
    let dir = Dir::open_absolute(temp.path())?;
    let DeleteRoute::Recycled(mut entry) = dir.route_delete(name)? else {
        panic!("A small ordinary local file should recycle instead of offering permanent deletion");
    };
    xx_ops::Trash.undo_recycle(&mut entry)?;
    assert_eq!(fs::read(&path)?, b"small disposable item");
    Ok(())
}

#[test]
#[ignore = "needs the small disposable XXO04NTF volume attached for the real Windows recycle quota"]
fn real_oversize_only_deletes_after_confirming_the_exact_original() -> io::Result<()> {
    let root = PathBuf::from(std::env::var_os("XX_T03_OVERSIZE").expect("test drive supplied"));
    assert!(!root.as_os_str().to_string_lossy().starts_with(['C', 'c']));
    assert_eq!(root.components().count(), 2);
    let temp = tempfile::tempdir_in(&root)?;
    let dir = Dir::open_absolute(temp.path())?;
    let name = OsStr::new("large.bin");
    let path = temp.path().join(name);
    const SIZE: u64 = 64 * 1024 * 1024;
    fs::File::create(&path)?.set_len(SIZE)?;
    let original = dir.inspect_rename(name)?.stamp.file_id;
    let reason = NoRecycle::Shell(RecycleRefused::TooLarge);
    let cancel = offer(&dir, name, reason)?;
    assert_eq!(fs::metadata(&path)?.len(), SIZE);
    assert_eq!(dir.inspect_rename(name)?.stamp.file_id, original);
    drop(cancel);
    assert_eq!(fs::read_dir(temp.path())?.count(), 1);

    let stale = offer(&dir, name, reason)?;
    let old = temp.path().join("moved.bin");
    fs::rename(&path, &old)?;
    fs::write(&path, b"unrelated replacement")?;
    assert!(stale.confirm(|_, _| Ok(())).is_err());
    assert_eq!(fs::read(&path)?, b"unrelated replacement");
    assert_eq!(
        dir.inspect_rename("moved.bin".as_ref())?.stamp.file_id,
        original
    );

    let delete = offer(&dir, "moved.bin".as_ref(), reason)?;
    assert_eq!(
        delete
            .confirm(|_, _| Ok(()))
            .map_err(io::Error::other)?
            .removed,
        1
    );
    assert_eq!(fs::read(&path)?, b"unrelated replacement");
    assert!(!old.exists());
    eprintln!(
        "Windows rejected a {SIZE}-byte item, cancel and stale confirmation preserved it, and explicit confirmation removed only its exact original"
    );
    Ok(())
}

#[test]
#[ignore = "needs the authenticated disposable T03 SMB fixture and its marker"]
fn real_smb_only_deletes_the_held_selection_after_confirmation() -> io::Result<()> {
    let root = PathBuf::from(std::env::var_os("XX_T03_SMB").expect("SMB fixture supplied"));
    assert_eq!(
        fs::read_to_string(root.join("XXT03-SYNTHETIC"))?,
        "Disposable WIN-T03 authenticated SMB share\n"
    );
    let temp = tempfile::tempdir_in(&root)?;
    let dir = Dir::open_absolute(temp.path())?;
    assert!(dir.is_remote_delete_location()?);
    let name = OsStr::new("selected.txt");
    let path = temp.path().join(name);
    fs::write(&path, b"remote selection")?;
    fs::write(temp.path().join("sentinel.txt"), b"leave me")?;
    let reason = NoRecycle::NetworkShare;

    let cancel = offer(&dir, name, reason)?;
    assert_eq!(fs::read(&path)?, b"remote selection");
    assert!(fs::rename(&path, temp.path().join("should-not-rename")).is_err());
    drop(cancel);
    fs::rename(&path, temp.path().join("renamed"))?;
    fs::rename(temp.path().join("renamed"), &path)?;
    assert_eq!(fs::read(&path)?, b"remote selection");

    let confirm = offer(&dir, name, reason)?;
    assert_eq!(
        confirm
            .confirm(|_, _| Ok(()))
            .map_err(io::Error::other)?
            .removed,
        1
    );
    assert!(!path.exists());
    assert_eq!(fs::read(temp.path().join("sentinel.txt"))?, b"leave me");

    let tree = temp.path().join("selected-tree");
    fs::create_dir_all(tree.join("nested"))?;
    fs::write(tree.join("nested/child.txt"), b"remote child")?;
    let cancel_tree = offer(&dir, "selected-tree".as_ref(), reason)
        .map_err(|error| io::Error::other(format!("Offer to cancel remote tree: {error}")))?;
    drop(cancel_tree);
    assert_eq!(fs::read(tree.join("nested/child.txt"))?, b"remote child");
    let confirm_tree = offer(&dir, "selected-tree".as_ref(), reason)
        .map_err(|error| io::Error::other(format!("Offer to confirm remote tree: {error}")))?;
    assert_eq!(
        confirm_tree
            .confirm(|_, _| Ok(()))
            .map_err(io::Error::other)?
            .removed,
        3
    );
    assert!(!tree.exists());
    assert_eq!(fs::read(temp.path().join("sentinel.txt"))?, b"leave me");
    eprintln!(
        "SMB verified the held file and a nonempty tree, cancel preserved both, and confirm removed only the selected fixture"
    );
    Ok(())
}

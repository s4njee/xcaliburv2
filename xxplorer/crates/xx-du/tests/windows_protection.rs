//! WIN-U02 native scanner and action-policy checks. Nothing mutates the running Windows installation.
#![cfg(windows)]

use std::{
    fs, io,
    path::Path,
    process::Command,
    sync::{Arc, atomic::AtomicBool},
};
use xx_core::windows_path::resolve_folder_argument;
use xx_du::{Kind, ROOT, ScanOptions, Tree, flags, scan_path, verify};
use xx_ops::windows::{Dir, delete::ReadOnlyPolicy};
use xx_ops::{JobControl, Trash, UndoHistory, trash_disk_usage};
use xx_winapi::{
    directory::disk_usage::{self, Shape},
    file_identity::MetadataHandle,
    known_folders::KnownFolder,
};

fn scan(path: &Path, options: ScanOptions) -> Tree {
    scan_path(path, &options, &Arc::new(AtomicBool::new(false)), |_, _| {})
}

#[test]
fn installed_windows_and_volume_roots_have_no_disk_usage_delete_action() -> io::Result<()> {
    let known = resolve_folder_argument(&KnownFolder::Windows.path()?)?;
    let drive = known.ancestors().last().unwrap();
    for path in [&known, &known.join("System32"), drive] {
        assert_eq!(
            verify::check_delete_path(path).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    }
    let volume_alias = MetadataHandle::open(&known)?.volume_path()?;
    assert_eq!(
        disk_usage::check_delete_path(&volume_alias)
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );

    // Enumerate the drive's top level only. The Windows row is marked by native identity
    // even with a scan exclusion, and a protected row never offers confirmation.
    let tree = scan(
        drive,
        ScanOptions {
            exclude: vec!["*".into()],
            ..ScanOptions::default()
        },
    );
    assert!(
        tree.info.complete,
        "root {:?}, errors {:?}",
        tree.info.root, tree.errors
    );
    let windows = tree
        .children(ROOT)
        .find(|&id| tree.flags(id) & flags::WINDOWS_INSTALLATION != 0)
        .unwrap_or_else(|| {
            panic!(
                "missing Windows identity under {:?}: {:?}",
                tree.info.root,
                tree.children(ROOT)
                    .map(|id| tree.name_os(id))
                    .collect::<Vec<_>>()
            )
        });
    assert_ne!(tree.flags(windows) & flags::WINDOWS_INSTALLATION, 0);
    assert!(verify::check_displayed(&tree, windows).is_err());
    assert!(verify::check_displayed(&tree, ROOT).is_err());
    let system_area = tree
        .children(ROOT)
        .find(|&id| {
            tree.name_os(id)
                .eq_ignore_ascii_case("System Volume Information")
        })
        .expect("the installed NTFS drive has a System Volume Information row");
    assert_ne!(tree.flags(system_area) & flags::SYSTEM_AREA, 0);
    assert_eq!(tree.children(system_area).count(), 0);
    assert!(verify::check_displayed(&tree, system_area).is_err());
    Ok(())
}

#[test]
fn checked_disk_usage_actions_remove_only_the_confirmed_live_fixture() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let file = root.join("payload");
    fs::write(&file, b"old contents")?;
    let tree = scan(&root, ScanOptions::default());
    let item = tree.find(&file).unwrap();
    let prepared = verify::prepare_delete(&tree, item)?;
    fs::rename(&file, root.join("saved"))?;
    fs::write(&file, b"replacement")?;
    let failure = prepared
        .confirm(ReadOnlyPolicy::Keep, |_, _| Ok(()))
        .unwrap_err();
    assert_eq!(failure.progress.removed, 0);
    assert_eq!(fs::read(&file)?, b"replacement");
    assert_eq!(fs::read(root.join("saved"))?, b"old contents");

    let rescan = scan(&root, ScanOptions::default());
    let item = rescan.find(&file).unwrap();
    let progress = verify::prepare_delete(&rescan, item)?
        .confirm(ReadOnlyPolicy::Keep, |_, _| Ok(()))
        .map_err(io::Error::other)?;
    assert_eq!(progress.removed, 1);
    assert!(!file.exists());
    assert_eq!(fs::read(root.join("saved"))?, b"old contents");
    Ok(())
}

#[test]
fn recycle_job_rejects_a_disk_usage_selection_replaced_after_confirmation() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let selection = root.join("selected.txt");
    fs::write(&selection, b"confirmed file")?;
    let tree = scan(&root, ScanOptions::default());
    let id = tree.find(&selection).unwrap();
    let prepared = verify::prepare_delete(&tree, id)?;
    let original = root.join("original.txt");
    fs::rename(&selection, &original)?;
    fs::write(&selection, b"later occupant")?;

    let history = UndoHistory::new(root.join("jobs"));
    let result = trash_disk_usage(
        &history,
        &Trash,
        std::slice::from_ref(&selection),
        vec![prepared],
        &JobControl::default(),
        &mut |_| {},
    );
    assert_eq!(result.items, 0);
    assert_eq!(result.errors.len(), 1);
    assert_eq!(fs::read(&selection)?, b"later occupant");
    assert_eq!(fs::read(original)?, b"confirmed file");

    let tree = scan(&root, ScanOptions::default());
    let checked = verify::prepare_delete(&tree, tree.find(&selection).unwrap())?;
    let result = trash_disk_usage(
        &history,
        &Trash,
        std::slice::from_ref(&selection),
        vec![checked],
        &JobControl::default(),
        &mut |_| {},
    );
    assert_eq!(result.items, 1, "{:?}", result.errors);
    assert!(!selection.try_exists()?);
    assert_eq!(history.undo(&Trash).map_err(io::Error::other)?, Some(1));
    assert_eq!(fs::read(selection)?, b"later occupant");
    Ok(())
}

#[test]
fn scoped_delete_never_unlinks_a_junction_inside_a_selection() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let folder = tmp.path().join("selection");
    let external = tmp.path().join("outside");
    let link = folder.join("link");
    fs::create_dir(&folder)?;
    fs::create_dir(&external)?;
    fs::write(folder.join("keep.txt"), b"keep")?;
    fs::write(external.join("outside.txt"), b"outside")?;
    let output = Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/j"])
        .arg(&link)
        .arg(&external)
        .output()?;
    assert!(output.status.success(), "{:?}", output);
    let scan_root = folder.canonicalize()?;
    let tree = scan(&scan_root, ScanOptions::default());
    let boundary = tree.find(&scan_root.join("link")).unwrap();
    assert_eq!(tree.kind(boundary), Kind::Symlink);
    assert_eq!(tree.flags(boundary) & flags::OTHER_FS, 0);
    assert!(verify::prepare_delete(&tree, ROOT).is_err());

    // Exercise the backend again without the displayed tree. It stops on the boundary
    // before removing any direct sibling or unlinking the junction.
    let prepared = Dir::prepare_disk_usage_path(&folder)?;
    let failure = prepared
        .confirm(ReadOnlyPolicy::Keep, |_, _| Ok(()))
        .unwrap_err();
    assert_eq!(failure.progress.removed, 0);
    assert_eq!(failure.source.kind(), io::ErrorKind::PermissionDenied);
    assert!(fs::symlink_metadata(&link).is_ok());
    assert_eq!(fs::read(folder.join("keep.txt"))?, b"keep");
    assert_eq!(fs::read(external.join("outside.txt"))?, b"outside");
    fs::remove_dir(link)?;
    Ok(())
}

#[test]
#[ignore = "requires a disposable second NTFS volume mounted at XXDU_MOUNT_FIXTURE"]
fn mounted_ntfs_volume_is_an_opaque_boundary() -> io::Result<()> {
    let mount = resolve_folder_argument(Path::new(
        &std::env::var_os("XXDU_MOUNT_FIXTURE").expect("a disposable mounted fixture"),
    ))?;
    assert_eq!(
        fs::read(mount.join("outside.txt"))?,
        b"disposable second volume\r\n"
    );
    let metadata = disk_usage::stat_root(&mount)?;
    assert_eq!(metadata.shape, Shape::VolumeMount);
    assert_eq!(
        metadata.volume,
        disk_usage::stat_root(mount.parent().unwrap())?.volume
    );
    // Reading the reparse reports the host volume. Normal file I/O followed the mounted
    // folder to reach the sentinel above. Verify the actual target by its direct drive path.
    let target = resolve_folder_argument(Path::new(
        &std::env::var_os("XXDU_TARGET_FIXTURE")
            .expect("the direct drive letter of the disposable volume"),
    ))?;
    assert_ne!(disk_usage::stat_root(&target)?.volume, metadata.volume);
    for one_filesystem in [true, false] {
        let tree = scan(
            mount.parent().unwrap(),
            ScanOptions {
                one_filesystem,
                ..ScanOptions::default()
            },
        );
        assert!(tree.info.complete, "{:?}", tree.errors);
        let id = tree.find(&mount).unwrap();
        assert_ne!(tree.flags(id) & flags::OTHER_FS, 0);
        assert!(tree.children(id).next().is_none());
        assert!(tree.find(&mount.join("outside.txt")).is_none());
        assert!(verify::check_displayed(&tree, id).is_err());
    }
    assert_eq!(
        fs::read(target.join("outside.txt"))?,
        b"disposable second volume\r\n"
    );
    Ok(())
}

//! Folder totals on Windows: links once, junctions not followed.
#![cfg(windows)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

fn total(roots: &[PathBuf]) -> xx_core::info::DirSize {
    xx_du::total_size(roots, 2, &AtomicBool::new(false), |_| {})
}

#[test]
fn a_folder_is_counted_with_its_links_once_and_no_junction_entered() -> std::io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let folder = root.join("folder");
    fs::create_dir_all(folder.join("inner"))?;
    fs::write(folder.join("inner/a"), vec![1; 200_000])?;
    fs::hard_link(folder.join("inner/a"), folder.join("again"))?;
    fs::write(folder.join("b"), b"seven b")?;
    fs::create_dir(root.join("outside"))?;
    fs::write(root.join("outside/big"), vec![1; 900_000])?;
    let made = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/j", "link", r"..\outside"])
        .current_dir(&folder)
        .output()?;
    assert!(made.status.success(), "{made:?}");

    let size = total(std::slice::from_ref(&folder));
    assert_eq!(
        (size.files, size.dirs, size.unreadable),
        (4, 1, 0),
        "{size:?}"
    );
    assert!((400_007..500_000).contains(&size.bytes), "{size:?}");
    assert!((200_000..300_000).contains(&size.allocated), "{size:?}");
    let one = total(&[folder.join("b")]);
    assert_eq!((one.files, one.dirs, one.bytes), (1, 0, 7));
    assert_eq!(total(&[root.join("missing")]).unreadable, 1);
    Ok(())
}

#[test]
fn a_change_to_the_folder_shown_is_noticed() -> std::io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    fs::write(root.join("a"), b"one")?;
    let cancel = std::sync::Arc::new(AtomicBool::new(false));
    let tree = xx_du::scan_path(&root, &Default::default(), &cancel, |_, _| {});
    let changed = || xx_du::verify::contents_changed(&tree, xx_du::ROOT, |name| name == "left out");
    assert!(!changed());
    fs::write(root.join("left out"), b"")?;
    assert!(!changed());
    fs::write(root.join("a"), b"longer")?;
    assert!(changed());
    Ok(())
}

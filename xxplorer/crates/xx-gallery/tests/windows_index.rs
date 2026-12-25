//! C01. Inspect the actual Windows cache and reopen files by raw native spelling.
#![cfg(windows)]

use std::{
    ffi::OsString,
    fs, io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
};
use xx_gallery::{Cache, Item};

const INDEX: &str = "gallery.windows-v2.idx";

fn item(path: PathBuf) -> Item {
    Item {
        path,
        taken: 42,
        size: 17,
        mtime: 9,
        video: false,
        dated: true,
        online_only: false,
    }
}

fn check(cache_dir: &Path, root: &Path, file: PathBuf) -> io::Result<()> {
    let expected = item(file);
    Cache::save_in(cache_dir, std::slice::from_ref(&expected))?;
    let cache = Cache::load_in(cache_dir);
    let rows = cache.items(&[root.to_owned()]);
    assert_eq!(rows, [expected]);
    assert_eq!(fs::read(&rows[0].path)?, b"original contents");
    assert!(fs::read(cache_dir.join(INDEX))?.starts_with(b"xxgallery2\n"));
    Ok(())
}

#[test]
fn gallery_reopens_a_jpeg_with_a_lone_surrogate_and_trailing_space() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let file = root.join(OsString::from_wide(&[
        0xd83d, 0xdc31, 0xd800, 46, 106, 112, 103, 32,
    ]));
    fs::write(&file, b"original contents")?;
    fs::write(root.join("gallery.idx"), b"xxgallery1\nold cache untouched")?;
    check(&root, &root, file)?;
    assert_eq!(
        fs::read(root.join("gallery.idx"))?,
        b"xxgallery1\nold cache untouched"
    );
    Ok(())
}

#[test]
fn windows_gallery_rejects_entire_unknown_or_damaged_files_and_keeps_prior_data_on_failed_save()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let good = item(root.join("valid.jpg"));
    Cache::save_in(&root, std::slice::from_ref(&good))?;
    let file = root.join(INDEX);
    let bytes = fs::read(&file)?;
    assert!(Cache::save_in(&root, &[good, item("relative.jpg".into())]).is_err());
    assert_eq!(fs::read(&file)?, bytes);
    let mut damaged = bytes.clone();
    damaged.extend_from_slice(&[1, 2, 3]);
    fs::write(&file, &damaged)?;
    assert!(Cache::load_in(&root).is_empty());
    let mut foreign = bytes;
    foreign[b"xxgallery2\n".len() + 4 + 4] = 1;
    fs::write(file, foreign)?;
    assert!(Cache::load_in(&root).is_empty());
    Ok(())
}

#[test]
#[ignore = "creates a disposable 32k-class verbatim path on native NTFS"]
fn the_gallery_index_reopens_a_real_32k_class_native_path() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let mut root = base.clone();
    let component = "long".repeat(60);
    while root.as_os_str().encode_wide().count() < 31_800 {
        root.push(&component);
        fs::create_dir(&root)?;
    }
    let file = root.join("photo.jpg");
    fs::write(&file, b"original contents")?;
    check(&base, &root, file)?;
    let mut folder = root;
    fs::remove_file(folder.join("photo.jpg"))?;
    while folder != base {
        fs::remove_dir(&folder)?;
        assert!(folder.pop());
    }
    Ok(())
}

/// The shared tests are for the Mac and Linux, whose index is another.
#[test]
fn photos_are_found_and_a_hidden_folder_is_not_entered() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    fs::create_dir_all(root.join("Trip"))?;
    fs::create_dir_all(root.join(".hidden"))?;
    fs::write(root.join("Trip").join("a.JPG"), b"no date inside")?;
    fs::write(root.join(".hidden").join("b.jpg"), b"x")?;
    fs::write(root.join("notes.txt"), b"x")?;
    let zone = jiff::tz::TimeZone::UTC;
    let cancel = false.into();
    let found = |cache: &Cache| {
        xx_gallery::scan(std::slice::from_ref(&root), cache, &zone, &cancel, &|_| {})
    };
    let items = found(&Cache::default());
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].path, root.join("Trip").join("a.JPG"));
    assert_eq!((items[0].size, items[0].dated), (14, false));
    let dir = temp.path().join("cache");
    Cache::save_in(&dir, &items)?;
    assert_eq!(found(&Cache::load_in(&dir)), items);
    Ok(())
}

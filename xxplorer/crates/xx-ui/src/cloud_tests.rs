//! Nothing xxplorer reads by itself may download an online-only file (MAC-C1). The same steps run
//! on files that pretend to be online only, and on request on a real cloud folder, where macOS
//! itself says afterwards whether anything was downloaded.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use xx_core::cloud::{self, ONLINE_ONLY, downloads_off, online_only, pretend_online_only};
use xx_core::fs::{ListOptions, count_visible, stat_entry};

const FLAVOR: xx_thumb::Flavor = xx_thumb::Flavor::Normal;

fn search(root: &Path, text: &str, gitignore: bool) -> Vec<PathBuf> {
    let query = xx_search::Query::parse(text, &xx_search::now()).unwrap();
    let options = xx_search::Options {
        gitignore,
        ..Default::default()
    };
    let hits = Mutex::new(Vec::new());
    xx_search::search(root, &query, &options, &AtomicBool::new(false), &|batch| {
        hits.lock()
            .unwrap()
            .extend(batch.into_iter().map(|hit| hit.path))
    })
    .unwrap();
    let mut hits = hits.into_inner().unwrap();
    hits.sort();
    hits
}

/// Everything that reads the items of a folder without being asked to open them.
fn look_around(root: &Path, files: &[PathBuf], folders: &[PathBuf]) {
    let never = Arc::new(AtomicBool::new(false));
    let options = ListOptions::default();
    for folder in folders {
        assert_eq!(count_visible(folder, &options), None, "{folder:?}");
        assert!(xx_core::folder_tree::has_subfolders(folder, &options));
    }
    search(root, "content:xxplorer", false);
    search(root, "content:xxplorer", true);
    xx_du::total_size(&[root.to_owned()], 0, &never, |_| {});
    xx_du::scan_path(root, &xx_du::ScanOptions::default(), &never, |_, _| {});
    xx_core::info::dir_size(root, &never, |_| {});
    let zone = jiff::tz::TimeZone::UTC;
    xx_gallery::scan(
        &[root.to_owned()],
        &xx_gallery::Cache::default(),
        &zone,
        &never,
        &|_| {},
    );
    let cache = tempfile::tempdir().unwrap();
    for file in files {
        assert!(stat_entry(file).unwrap().online_only, "{file:?}");
        let said = |result: Result<(), String>| assert_eq!(result.unwrap_err(), ONLINE_ONLY);
        said(
            xx_core::info::checksums(file, &never, |_| {})
                .map(|_| ())
                .map_err(|e| e.to_string()),
        );
        said(
            xx_desktop::magic::read_head(file, 16)
                .map(|_| ())
                .map_err(|e| e.to_string()),
        );
        said(
            xx_preview::read_limited(file)
                .map(|_| ())
                .map_err(|e| e.to_string()),
        );
        said(xx_preview::sqlite::open(file).map(|_| ()));
        said(xx_preview::sqlite::rows(file, "t", 1).map(|_| ()));
        said(xx_preview::model::load(file, xx_preview::model::Format::Stl).map(|_| ()));
        assert_eq!(xx_gallery::exif_taken(file, &zone), None);
        for format in [
            xx_meta::Format::Image,
            xx_meta::Format::Audio,
            xx_meta::Format::Video,
            xx_meta::Format::Pdf,
            xx_meta::Format::Office,
        ] {
            assert_eq!(xx_meta::read(file, format), xx_core::Media::default());
        }
        let source = xx_thumb::Source::of(file).unwrap();
        for mime in ["image/png", "video/mp4"] {
            let thumb = xx_thumb::helper::generate(cache.path(), FLAVOR, &[mime.into()], file);
            assert_eq!(thumb.unwrap_err().to_string(), ONLINE_ONLY);
        }
        assert_eq!(
            xx_thumb::cache::lookup(cache.path(), FLAVOR, &source),
            xx_thumb::Lookup::Missing,
            "a thumbnail is tried again once the file is here"
        );
    }
    assert!(!downloads_off(), "every guard is gone");
}

fn items_below(root: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let (mut files, mut folders, mut left) = (Vec::new(), Vec::new(), vec![root.to_owned()]);
    let _local = cloud::no_downloads();
    while let Some(folder) = left.pop() {
        for item in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let Ok(kind) = item.file_type() else { continue };
            let online = !kind.is_symlink() && online_only(&item.path());
            match (kind.is_dir(), online) {
                (true, true) => folders.push(item.path()),
                (true, false) => left.push(item.path()),
                (false, true) => files.push(item.path()),
                _ => {}
            }
        }
    }
    (files, folders)
}

#[test]
fn looking_around_reads_nothing_that_is_online_only() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    for name in ["photo.png", "film.mp4", "notes.txt", "data.sqlite"] {
        std::fs::write(root.join(name), "xxplorer").unwrap();
    }
    std::fs::write(root.join("here.txt"), "xxplorer").unwrap();
    std::fs::create_dir(root.join("away")).unwrap();
    std::fs::write(root.join("away/inside.txt"), "xxplorer").unwrap();
    let files: Vec<_> = ["photo.png", "film.mp4", "notes.txt", "data.sqlite"]
        .map(|name| root.join(name))
        .into();
    let folders = vec![root.join("away")];
    let pretend: Vec<_> = files
        .iter()
        .chain(&folders)
        .map(|path| pretend_online_only(path))
        .collect();
    assert_eq!(items_below(&root).0.len(), files.len());

    look_around(&root, &files, &folders);
    assert_eq!(
        search(&root, "content:xxplorer", false),
        [root.join("here.txt")]
    );
    assert_eq!(search(&root, "away", false), folders, "names still match");
    let never = Arc::new(AtomicBool::new(false));
    let total = xx_du::total_size(std::slice::from_ref(&root), 0, &never, |_| {});
    assert_eq!((total.files, total.dirs, total.unreadable), (5, 1, 1));
    let tree = xx_du::scan_path(&root, &Default::default(), &never, |_, _| {});
    let errors: Vec<_> = tree.errors.iter().map(|e| e.message.as_str()).collect();
    assert_eq!(errors, [ONLINE_ONLY]);

    // Downloaded: everything is read again, and nothing empty was remembered.
    drop(pretend);
    assert_eq!(search(&root, "content:xxplorer", false).len(), 6);
    assert!(!stat_entry(&files[0]).unwrap().online_only);
    assert!(xx_preview::read_limited(&files[2]).is_ok());
}

#[test]
fn ignore_rules_that_are_online_only_are_not_fetched() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    for folder in ["one", "two"] {
        std::fs::create_dir(root.join(folder)).unwrap();
        std::fs::write(root.join(folder).join("note.txt"), "").unwrap();
        std::fs::write(root.join(folder).join(".gitignore"), "note.txt\n").unwrap();
    }
    assert!(search(&root, "note", true).is_empty());
    let _pretend = pretend_online_only(&root.join("one/.gitignore"));
    assert_eq!(search(&root, "note", true), [root.join("one/note.txt")]);
    assert_eq!(search(&root, "one", true), [root.join("one")]);
}

#[test]
fn a_photo_gets_its_date_and_thumbnail_once_it_is_here() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let photo = root.join("photo.png");
    image::RgbaImage::new(8, 4).save(&photo).unwrap();
    let cache = tempfile::tempdir().unwrap();
    let thumb = |path: &Path, mime: &str| {
        xx_thumb::helper::generate(cache.path(), FLAVOR, &[mime.into()], path)
    };
    let size = || {
        let media = xx_meta::Cache::global().get(&photo, xx_meta::Format::Image);
        *media.unwrap() == xx_core::Media::default()
    };
    let pretend = pretend_online_only(&photo);
    assert!(size());
    assert!(thumb(&photo, "image/png").is_err());
    assert!(thumb(&root, xx_thumb::generate::DIRECTORY).is_err());
    drop(pretend);
    assert!(!size(), "its empty details were not remembered");
    assert!(thumb(&photo, "image/png").is_ok());
    assert!(thumb(&root, xx_thumb::generate::DIRECTORY).is_ok());
}

/// The same steps on files that Windows itself keeps online only, with this test as the provider.
/// Windows asks it for whatever is read, so nothing can go unnoticed (T-CLOUD-01).
#[cfg(windows)]
#[test]
fn looking_around_a_windows_cloud_folder_downloads_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("cloud");
    std::fs::create_dir(&root).unwrap();
    let cloud = xx_winapi::test_cloud::Cloud::new(&root).unwrap();
    let files = [
        "photo.png",
        "film.mp4",
        "notes.txt",
        "data.sqlite",
        ".hidden",
        ".directory",
        ".gitignore",
    ]
    .map(|name| cloud.file(name, b"xxplorer").unwrap());
    let listed = cloud.folder("listed").unwrap();
    let inside = cloud.file("listed/inside.txt", b"xxplorer").unwrap();
    look_around(&root, &files, &[]);
    look_around(&listed, &[inside], &[]);
    for folder in [&root, &listed] {
        assert_eq!(xx_desktop::folder_look::read(folder), None);
        xx_core::fs::list_dir(folder, &ListOptions::default()).unwrap();
    }
    assert_eq!((cloud.downloads(), cloud.listings()), (0, 0));

    // A folder whose list isn't here either.
    let unlisted = cloud.unlisted_folder("unlisted").unwrap();
    println!("its metadata: {:?}", std::fs::symlink_metadata(&unlisted));
    look_around(&root, &[], &[unlisted]);
    assert_eq!((cloud.downloads(), cloud.listings()), (0, 0));

    assert_eq!(std::fs::read(&files[2]).unwrap(), b"xxplorer");
    assert_eq!(cloud.downloads(), 1, "the count works");
}

/// Try it on the real thing:
/// `XXPLORER_CLOUD_FOLDER=… cargo test -p xx-ui a_real_cloud_folder -- --ignored --nocapture`
#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs a cloud folder with online-only files in XXPLORER_CLOUD_FOLDER"]
fn a_real_cloud_folder_stays_online_only() {
    let root = std::env::var_os("XXPLORER_CLOUD_FOLDER").expect("XXPLORER_CLOUD_FOLDER");
    let root = PathBuf::from(root).canonicalize().unwrap();
    let before = items_below(&root);
    assert!(!before.0.is_empty(), "no online-only files in {root:?}");
    look_around(&root, &before.0, &before.1);
    // A download takes a moment to show.
    std::thread::sleep(std::time::Duration::from_secs(5));
    assert_eq!(items_below(&root), before, "something was downloaded");
    println!(
        "{} files and {} folders stayed online only",
        before.0.len(),
        before.1.len()
    );
}

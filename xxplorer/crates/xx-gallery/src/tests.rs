use super::*;
use std::time::{Duration, SystemTime};

fn utc() -> TimeZone {
    TimeZone::UTC
}

/// A JPEG whose EXIF says it was taken at `when` ("YYYY:MM:DD HH:MM:SS").
fn jpeg_taken(when: &str) -> Vec<u8> {
    // TIFF, little-endian: IFD0 with one entry pointing at the Exif IFD, which holds
    // DateTimeOriginal (ASCII, 20 bytes with the NUL).
    let mut tiff = b"II*\0".to_vec();
    tiff.extend(8u32.to_le_bytes());
    // IFD0 at 8: one entry.
    tiff.extend(1u16.to_le_bytes());
    tiff.extend(0x8769u16.to_le_bytes()); // ExifIFDPointer
    tiff.extend(4u16.to_le_bytes()); // LONG
    tiff.extend(1u32.to_le_bytes());
    tiff.extend(26u32.to_le_bytes()); // Exif IFD offset
    tiff.extend(0u32.to_le_bytes()); // no next IFD
    // Exif IFD at 26: one entry.
    tiff.extend(1u16.to_le_bytes());
    tiff.extend(0x9003u16.to_le_bytes()); // DateTimeOriginal
    tiff.extend(2u16.to_le_bytes()); // ASCII
    tiff.extend(20u32.to_le_bytes());
    tiff.extend(44u32.to_le_bytes()); // value offset
    tiff.extend(0u32.to_le_bytes());
    assert_eq!(tiff.len(), 44);
    tiff.extend(when.as_bytes());
    tiff.push(0);
    let mut app1 = b"Exif\0\0".to_vec();
    app1.extend(&tiff);
    let mut jpeg = vec![0xff, 0xd8, 0xff, 0xe1];
    jpeg.extend(((app1.len() + 2) as u16).to_be_bytes());
    jpeg.extend(app1);
    jpeg.extend([0xff, 0xd9]);
    jpeg
}

fn touch(path: &Path, bytes: &[u8], days_ago: u64) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
    let t = SystemTime::now() - Duration::from_secs(days_ago * 86_400);
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(t)
        .unwrap();
}

#[test]
fn photos_and_videos_by_extension() {
    assert_eq!(media(Path::new("/a/IMG_1.JPG")), Some(false));
    assert_eq!(media(Path::new("/a/x.heic")), Some(false));
    assert_eq!(media(Path::new("/a/x.CR3")), Some(false));
    assert_eq!(media(Path::new("/a/clip.MOV")), Some(true));
    assert_eq!(media(Path::new("/a/notes.txt")), None);
    assert_eq!(media(Path::new("/a/jpg")), None);
}

#[test]
fn previews_and_hidden_folders_are_skipped() {
    let lib = Path::new("/p/Photos Library.photoslibrary");
    assert!(!skip_dir(&lib.join("originals")));
    assert!(skip_dir(&lib.join("resources")));
    assert!(skip_dir(&lib.join("private")));
    assert!(
        !skip_dir(&lib.join("originals/0")),
        "inside originals, everything"
    );
    assert!(!skip_dir(Path::new("/p/Old.photoslibrary/Masters")));
    assert!(skip_dir(Path::new("/p/LightCraft Library/thumbs")));
    assert!(skip_dir(Path::new("/p/cat/cat Previews.lrdata")));
    assert!(skip_dir(Path::new("/p/.cache")));
    assert!(skip_dir(Path::new("/nas/photos/@eaDir")));
    assert!(!skip_dir(Path::new("/p/Trip to Tofino")));
    assert!(
        !skip_dir(Path::new("/p/Previews of the house")),
        "albums may say previews"
    );
}

#[test]
fn exif_times_parse_in_their_offset_or_the_local_zone() {
    let t = parse_exif_time("2024:07:15 18:30:00", None, &utc()).unwrap();
    assert_eq!(t, 1_721_068_200);
    let east = parse_exif_time("2024:07:15 18:30:00", Some("+02:00"), &utc()).unwrap();
    assert_eq!(t - east, 7200);
    let west = parse_exif_time("2024:07:15 18:30:00\0", Some("-05:30"), &utc()).unwrap();
    assert_eq!(west - t, 19_800);
    assert_eq!(parse_exif_time("0000:00:00 00:00:00", None, &utc()), None);
    assert_eq!(parse_exif_time("    :  :     :  :  ", None, &utc()), None);
}

#[test]
fn a_jpeg_is_dated_by_its_exif_and_others_by_their_time() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Pictures");
    touch(
        &root.join("trip/a.jpg"),
        &jpeg_taken("2020:01:02 03:04:05"),
        1,
    );
    touch(&root.join("trip/b.png"), b"not really a png", 3);
    touch(&root.join("clip.mp4"), b"video", 2);
    touch(&root.join("notes.txt"), b"skip me", 0);
    touch(&root.join("Lib.photoslibrary/originals/c.jpg"), b"jpeg?", 4);
    touch(
        &root.join("Lib.photoslibrary/resources/derivatives/c_1.jpg"),
        b"preview",
        4,
    );
    touch(&root.join("Viewer Library/thumbs/aa/c.jpg"), b"thumb", 4);
    let cancel = AtomicBool::new(false);
    let items = scan(
        std::slice::from_ref(&root),
        &Cache::default(),
        &utc(),
        &cancel,
        &|_| {},
    );
    let names: Vec<_> = items
        .iter()
        .map(|i| i.path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names,
        ["clip.mp4", "b.png", "c.jpg", "a.jpg"],
        "newest first"
    );
    let a = items.iter().find(|i| i.path.ends_with("a.jpg")).unwrap();
    assert!(a.dated && !a.video);
    assert_eq!(a.taken, 1_577_934_245);
    let clip = items.iter().find(|i| i.video).unwrap();
    assert!(!clip.dated);
}

#[test]
fn the_cache_round_trips_and_spares_unchanged_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Pictures");
    touch(&root.join("a.jpg"), &jpeg_taken("2020:01:02 03:04:05"), 1);
    let cancel = AtomicBool::new(false);
    let mut items = scan(
        std::slice::from_ref(&root),
        &Cache::default(),
        &utc(),
        &cancel,
        &|_| {},
    );
    // A cached date wins while size and time are unchanged: no file is opened again.
    items[0].taken = 42;
    let file = dir.path().join("cache/gallery.idx");
    Cache::save(&file, &items).unwrap();
    let cache = Cache::load(&file);
    assert_eq!(cache.len(), 1);
    assert_eq!(cache.items(std::slice::from_ref(&root)), items);
    assert!(cache.items(&[dir.path().join("elsewhere")]).is_empty());
    let again = scan(
        std::slice::from_ref(&root),
        &cache,
        &utc(),
        &cancel,
        &|_| {},
    );
    assert_eq!(again[0].taken, 42);
    // A changed file is read again.
    touch(&root.join("a.jpg"), &jpeg_taken("2021:01:02 03:04:05"), 0);
    let fresh = scan(
        std::slice::from_ref(&root),
        &cache,
        &utc(),
        &cancel,
        &|_| {},
    );
    assert_eq!(fresh[0].taken, 1_609_556_645);
    // A damaged cache is an empty one.
    std::fs::write(&file, b"xxgallery1\n\x05\x00").unwrap();
    assert!(Cache::load(&file).is_empty());
}

#[test]
fn linux_gallery_index_retains_the_v1_raw_byte_layout() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("gallery.idx");
    let raw = b"/photos/xxp:\xff.jpg";
    let legacy = Item {
        path: std::ffi::OsString::from_vec(raw.to_vec()).into(),
        taken: 41,
        size: 12,
        mtime: 29,
        video: false,
        dated: true,
        online_only: false,
    };
    Cache::save(&file, std::slice::from_ref(&legacy))?;
    let mut bytes = b"xxgallery1\n".to_vec();
    bytes.extend_from_slice(&(raw.len() as u32).to_le_bytes());
    bytes.extend_from_slice(raw);
    bytes.extend_from_slice(&12u64.to_le_bytes());
    bytes.extend_from_slice(&29i64.to_le_bytes());
    bytes.extend_from_slice(&41i64.to_le_bytes());
    bytes.push(1);
    assert_eq!(std::fs::read(&file)?, bytes);
    assert_eq!(Cache::load(&file).items(&["/photos".into()]), [legacy]);
    Ok(())
}

#[test]
fn nested_roots_are_walked_once() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Pictures");
    touch(&root.join("trip/a.jpg"), b"a", 1);
    let cancel = AtomicBool::new(false);
    let items = scan(
        &[root.clone(), root.join("trip"), root.clone()],
        &Cache::default(),
        &utc(),
        &cancel,
        &|_| {},
    );
    assert_eq!(items.len(), 1);
}

fn item(path: &str, taken: i64) -> Item {
    Item {
        path: PathBuf::from(path),
        taken,
        size: 1,
        mtime: taken,
        video: false,
        dated: true,
        online_only: false,
    }
}

#[test]
fn albums_are_subfolders_with_their_newest_as_cover() {
    let items = vec![
        item("/p/Trip/beach/1.jpg", 50),
        item("/p/loose.jpg", 40),
        item("/p/Trip/2.jpg", 30),
        item("/p/family/3.jpg", 20),
        item("/elsewhere/4.jpg", 10),
    ];
    let top = albums(&items, Path::new("/p"));
    assert_eq!(
        top,
        [
            Album {
                path: "/p/family".into(),
                count: 1,
                cover: 3
            },
            Album {
                path: "/p/Trip".into(),
                count: 2,
                cover: 0
            },
        ]
    );
    let trip = albums(&items, Path::new("/p/Trip"));
    assert_eq!(trip.len(), 1, "beach; 2.jpg sits in Trip itself");
    assert_eq!(trip[0].path, PathBuf::from("/p/Trip/beach"));
}

#[test]
fn months_group_newest_first() {
    let day = 86_400;
    let jan = 1_704_067_200; // 2024-01-01 UTC
    let items = vec![
        item("/a", jan + 40 * day),
        item("/b", jan + 35 * day),
        item("/c", jan + 2 * day),
        item("/d", jan - day),
    ];
    let shown: Vec<usize> = (0..items.len()).collect();
    let m = months(&items, &shown, &utc());
    assert_eq!(
        m.iter()
            .map(|m| (m.year, m.month, m.start, m.end))
            .collect::<Vec<_>>(),
        [(2024, 2, 0, 2), (2024, 1, 2, 3), (2023, 12, 3, 4)]
    );
}

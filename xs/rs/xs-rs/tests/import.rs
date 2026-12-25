//! `xs import` (UX-U16): photos by date, none twice, none replaced, and off the card only once
//! the copy is checked.

use std::fs;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, UNIX_EPOCH};

mod support;

/// 2020-09-13 12:26:40 UTC.
const OLD: u64 = 1_600_000_000;

struct Place {
    root: tempfile::TempDir,
}

/// A JPEG taken at `when`, padded with `fill` to more than 64 KB.
fn photo(when: &str, fill: u8) -> Vec<u8> {
    let mut exif = b"Exif\0\0II*\0\x08\0\0\0".to_vec();
    exif.extend([1, 0, 0x69, 0x87, 4, 0, 1, 0, 0, 0, 26, 0, 0, 0, 0, 0, 0, 0]);
    exif.extend([1, 0, 0x03, 0x90, 2, 0, 20, 0, 0, 0, 44, 0, 0, 0, 0, 0, 0, 0]);
    exif.extend(when.as_bytes());
    exif.push(0);
    let mut data = vec![0xff, 0xd8, 0xff, 0xe1];
    data.extend((exif.len() as u16 + 2).to_be_bytes());
    data.extend(exif);
    data.extend([0xff, 0xda]);
    data.resize(100_000, fill);
    data
}

impl Place {
    fn new() -> Place {
        let place = Place { root: tempfile::tempdir().unwrap() };
        for folder in ["card/DCIM/100", "card/DCIM/101", "pictures"] {
            fs::create_dir_all(place.path(folder)).unwrap();
        }
        place
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn put(&self, name: &str, data: &[u8]) {
        fs::create_dir_all(self.path(name).parent().unwrap()).unwrap();
        fs::write(self.path(name), data).unwrap();
        fs::File::open(self.path(name)).unwrap().set_modified(UNIX_EPOCH + Duration::from_secs(OLD)).unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut command = Command::new(support::xs_rs());
        command.arg("import").args(args).current_dir(self.root.path());
        command.env("XSYNC_CONFIG", "").env("HOME", self.root.path()).env("TZ", "UTC");
        command.stdin(Stdio::null()).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        let said = support_text(&output);
        assert_eq!(output.status.code(), Some(0), "{said}");
        said
    }

    /// Every file under `name`, sorted.
    fn files(&self, name: &str) -> Vec<String> {
        fn walk(dir: &std::path::Path, found: &mut Vec<PathBuf>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.symlink_metadata().unwrap().is_dir() {
                    walk(&path, found);
                } else {
                    found.push(path);
                }
            }
        }
        let mut found = Vec::new();
        walk(&self.path(name), &mut found);
        let mut names: Vec<String> =
            found.iter().map(|path| path.strip_prefix(self.path(name)).unwrap().to_str().unwrap().into()).collect();
        names.sort();
        names
    }
}

fn support_text(output: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))
}

const DAY: &str = "2026:12:08 23:30:00";

#[test]
fn files_go_to_the_day_they_were_taken() {
    let place = Place::new();
    place.put("card/DCIM/100/IMG_1.JPG", &photo(DAY, 1));
    place.put("card/DCIM/100/IMG_1.WAV", b"a note");
    place.put("card/DCIM/100/IMG_1.JPG.xmp", b"stars");
    place.put("card/DCIM/101/MOV_2.MP4", b"a video");
    place.put("card/DCIM/101/.hidden", b"");
    symlink("MOV_2.MP4", place.path("card/DCIM/101/link")).unwrap();
    fs::set_permissions(place.path("card/DCIM/100/IMG_1.JPG"), fs::Permissions::from_mode(0o777)).unwrap();

    let would = place.ok(&["-n", "card", "pictures"]);
    assert!(would.contains("would import 4 files") && would.contains("2026/12/08/IMG_1.JPG"), "{would}");
    assert_eq!(place.files("pictures"), [""; 0]);

    let said = place.ok(&["card", "pictures"]);
    assert!(said.contains("imported 4 files") && said.contains("left out 2 hidden files, folders or links"), "{said}");
    let all = ["2020/09/13/MOV_2.MP4", "2026/12/08/IMG_1.JPG", "2026/12/08/IMG_1.JPG.xmp", "2026/12/08/IMG_1.WAV"];
    assert_eq!(place.files("pictures"), all);
    let copy = place.path("pictures/2026/12/08/IMG_1.JPG");
    assert_eq!(fs::read(&copy).unwrap(), photo(DAY, 1));
    let meta = copy.metadata().unwrap();
    assert_eq!((meta.mtime(), meta.mode() & 0o111), (OLD as i64, 0));

    let again = place.ok(&["card", "pictures"]);
    assert!(again.contains("imported 0 files") && again.contains("4 there already"), "{again}");
    assert_eq!(place.files("pictures"), all);
    assert_eq!(place.files("card").len(), 6);

    place.ok(&["--by=month", "card/DCIM/100/IMG_1.JPG", "months"]);
    place.ok(&["--by", "year", "card/DCIM/100/IMG_1.JPG", "years"]);
    assert_eq!((place.files("months"), place.files("years")), (vec!["2026/12/IMG_1.JPG".into()], vec!["2026/IMG_1.JPG".into()]));
}

#[test]
fn a_name_that_is_taken_gets_a_number_and_nothing_is_replaced() {
    let place = Place::new();
    place.put("pictures/2026/12/08/IMG_1.JPG", &photo(DAY, 1));
    place.put("card/DCIM/100/IMG_1.JPG", &photo(DAY, 2));
    place.put("card/DCIM/100/IMG_1.CR2", &photo(DAY, 3));
    place.put("card/DCIM/101/IMG_1.JPG", &photo(DAY, 4));
    for _ in 0..2 {
        place.ok(&["card", "pictures"]);
        let names = ["IMG_1-1.CR2", "IMG_1-1.JPG", "IMG_1-2.JPG", "IMG_1.JPG"];
        assert_eq!(place.files("pictures/2026/12/08"), names);
        let last = |name: &str| *fs::read(place.path("pictures/2026/12/08").join(name)).unwrap().last().unwrap();
        assert_eq!(names.map(last), [3, 2, 4, 1]);
    }
}

#[test]
fn what_is_there_under_any_name_is_not_copied_again() {
    let place = Place::new();
    place.put("pictures/trip/beach.jpg", &photo(DAY, 1));
    place.put("card/DCIM/100/IMG_1.JPG", &photo(DAY, 1));
    place.put("card/DCIM/100/IMG_2.JPG", &photo(DAY, 2));
    place.put("card/DCIM/101/COPY.JPG", &photo(DAY, 2));
    // Equal notes beside two photos are two notes.
    place.put("card/DCIM/100/IMG_1.xmp", b"none");
    place.put("card/DCIM/100/IMG_2.xmp", b"none");
    let would = place.ok(&["-n", "card", "pictures"]);
    assert!(would.contains("would import 3 files") && would.contains("2 there already"), "{would}");
    place.ok(&["card", "pictures"]);
    // The notes go by the photo's day, not by their own.
    let all = ["2026/12/08/IMG_1.xmp", "2026/12/08/IMG_2.JPG", "2026/12/08/IMG_2.xmp", "trip/beach.jpg"];
    assert_eq!(place.files("pictures"), all);
}

#[test]
fn a_file_leaves_the_card_once_its_copy_is_checked() {
    let place = Place::new();
    place.put("pictures/old.jpg", &photo(DAY, 1));
    place.put("card/DCIM/100/IMG_1.JPG", &photo(DAY, 1));
    place.put("card/DCIM/100/IMG_2.JPG", &photo(DAY, 2));
    place.put("card/DCIM/.keep", b"");
    let said = place.ok(&["-n", "--then-delete", "card", "pictures"]);
    assert!(!said.contains("removed"), "{said}");
    assert_eq!(place.files("card").len(), 3);
    let said = place.ok(&["--then-delete", "card", "pictures"]);
    assert!(said.contains("removed 2 files"), "{said}");
    assert_eq!(place.files("card"), ["DCIM/.keep"]);
    assert!(place.path("card/DCIM/101").is_dir());
    assert_eq!(place.files("pictures"), ["2026/12/08/IMG_2.JPG", "old.jpg"]);
}

#[test]
fn a_file_that_cannot_be_copied_stays_and_is_named() {
    let place = Place::new();
    place.put("card/DCIM/100/IMG_1.JPG", &photo(DAY, 1));
    place.put("card/DCIM/100/IMG_2.JPG", &photo("2026:12:09 10:00:00", 2));
    // A file is where the day's folder would go.
    place.put("pictures/2026/12/08", b"in the way");
    let output = place.run(&["--then-delete", "card", "pictures"]);
    let said = support_text(&output);
    assert_eq!(output.status.code(), Some(23), "{said}");
    assert!(said.contains("IMG_1.JPG") && said.contains("not everything was imported"), "{said}");
    assert_eq!(place.files("card"), ["DCIM/100/IMG_1.JPG"]);
    assert_eq!(place.files("pictures"), ["2026/12/08", "2026/12/09/IMG_2.JPG"]);
}

#[test]
fn the_only_copy_is_never_taken_for_a_second_one() {
    let place = Place::new();
    place.put("pictures/new/IMG_1.JPG", &photo(DAY, 1));
    for (from, to) in [("pictures/new", "pictures"), ("pictures", "pictures/new"), ("pictures", "pictures")] {
        let output = place.run(&["--then-delete", from, to]);
        assert_eq!(output.status.code(), Some(1), "{}", support_text(&output));
        assert!(support_text(&output).contains("inside one another"));
    }
    // By way of a link it is still the same file.
    symlink(place.path("pictures"), place.path("link")).unwrap();
    assert_eq!(place.run(&["--then-delete", "pictures/new", "link"]).status.code(), Some(1));
    // Another name of one file is no copy.
    place.put("card/DCIM/100/IMG_2.JPG", &photo(DAY, 2));
    fs::hard_link(place.path("card/DCIM/100/IMG_2.JPG"), place.path("pictures/IMG_2.JPG")).unwrap();
    place.ok(&["--then-delete", "card", "pictures"]);
    assert_eq!(place.files("pictures"), ["2026/12/08/IMG_2.JPG", "IMG_2.JPG", "new/IMG_1.JPG"]);
}

#[test]
fn what_cannot_be_imported_from_or_to_is_refused() {
    let place = Place::new();
    place.put("card/a", b"a");
    for (args, why) in [
        (["host:DCIM", "pictures"].as_slice(), "on this computer"),
        (&["card", "host:pictures"], "on this computer"),
        (&["card"], "where to put them"),
        (&["card", "card/a"], "not a folder"),
        (&["--delete", "card", "pictures"], "does not know --delete"),
    ] {
        let output = place.run(args);
        assert!(output.status.code() == Some(1) && support_text(&output).contains(why), "{args:?}: {}", support_text(&output));
    }
    assert_eq!(place.run(&["missing", "pictures"]).status.code(), Some(23));
    assert_eq!(place.files("pictures"), [""; 0]);
}

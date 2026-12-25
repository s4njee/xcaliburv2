use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use jiff::civil::{Date, date};

use super::*;

struct Card {
    _dir: tempfile::TempDir,
    card: PathBuf,
    pictures: PathBuf,
    ledger: PathBuf,
}

impl Card {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let card = dir.path().join("card");
        let pictures = dir.path().join("Pictures");
        fs::create_dir_all(card.join("DCIM")).unwrap();
        fs::create_dir(&pictures).unwrap();
        Self {
            ledger: dir.path().join("jobs/imported.jsonl"),
            _dir: dir,
            card,
            pictures,
        }
    }

    /// A file on the card whose bytes are its own name, repeated.
    fn shoot(&self, path: &str) {
        let path = self.card.join("DCIM").join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            path.file_name().unwrap().as_encoded_bytes().repeat(1000),
        )
        .unwrap();
    }

    fn options(&self, delete_after: bool) -> ImportOptions {
        ImportOptions {
            card: self.card.clone(),
            device: "CARD-UUID".into(),
            destination: self.pictures.clone(),
            layout: Layout::YearMonth,
            delete_after,
        }
    }

    fn run(&self, delete_after: bool) -> ImportReport {
        self.run_with(&self.ledger, delete_after)
    }

    fn run_with(&self, ledger: &Path, delete_after: bool) -> ImportReport {
        let options = self.options(delete_after);
        let mut ledger = Ledger::open(ledger).unwrap();
        let plan = plan(find(&self.card).unwrap(), &ledger, &options, taken);
        import(plan, &mut ledger, &options, &AtomicBool::new(false), |_| {})
    }

    /// Every file under Pictures, by its path inside.
    fn imported(&self) -> Vec<String> {
        let mut found = Vec::new();
        let mut folders = vec![self.pictures.clone()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else {
                    let inside = path.strip_prefix(&self.pictures).unwrap();
                    found.push(inside.to_string_lossy().replace('\\', "/"));
                }
            }
        }
        found.sort();
        found
    }
}

/// Pictures named `…_06…` were taken in June 2026, the rest in December.
fn taken(path: &Path) -> Option<Date> {
    let name = path.file_name()?.to_string_lossy();
    Some(if name.contains("_06") {
        date(2026, 6, 3)
    } else {
        date(2026, 12, 15)
    })
}

fn names(groups: &[Group]) -> Vec<Vec<String>> {
    (groups.iter())
        .map(|g| {
            (g.files.iter())
                .map(|f| f.file_name().unwrap().to_string_lossy().into_owned())
                .collect()
        })
        .collect()
}

#[test]
fn a_cards_photos_are_found_in_groups_that_stay_together() {
    let card = Card::new();
    for file in [
        "100CANON/IMG_0001.CR3",
        "100CANON/IMG_0001.JPG",
        "100CANON/IMG_0002.JPG",
        "100CANON/IMG_9999.THM",
        "100CANON/notes.txt",
        "100CANON/.hidden.JPG",
        "101APPLE/IMG_1234.MOV",
        "101APPLE/IMG_1234.AAE",
        "101APPLE/IMG_E1234.HEIC",
        "101APPLE/IMG_1234.HEIC",
    ] {
        card.shoot(file);
    }
    // Outside DCIM: not the camera's.
    fs::write(card.card.join("README.JPG"), b"x").unwrap();
    assert_eq!(
        names(&find(&card.card).unwrap()),
        [
            vec!["IMG_0001.JPG", "IMG_0001.CR3"],
            vec!["IMG_0002.JPG"],
            vec![
                "IMG_1234.HEIC",
                "IMG_E1234.HEIC",
                "IMG_1234.AAE",
                "IMG_1234.MOV"
            ],
        ]
    );
}

#[test]
fn importing_a_card_twice_copies_only_new_photos() {
    let card = Card::new();
    card.shoot("100CANON/IMG_0001.JPG");
    card.shoot("100CANON/IMG_0001.CR3");
    card.shoot("100CANON/IMG_0602.JPG");
    let first = card.run(false);
    assert_eq!(
        (first.imported, first.already, first.errors.len()),
        (2, 0, 0),
        "{first:?}"
    );
    assert_eq!(
        card.imported(),
        [
            "2026/06/IMG_0602.JPG",
            "2026/12/IMG_0001.CR3",
            "2026/12/IMG_0001.JPG"
        ]
    );
    // Copies are the same bytes, with the card's dates.
    let (original, copy) = (
        card.card.join("DCIM/100CANON/IMG_0001.CR3"),
        card.pictures.join("2026/12/IMG_0001.CR3"),
    );
    assert_eq!(fs::read(&original).unwrap(), fs::read(&copy).unwrap());
    let modified = |p: &Path| fs::metadata(p).unwrap().modified().unwrap();
    assert_eq!(modified(&original), modified(&copy));

    let again = card.run(false);
    assert_eq!(
        (again.imported, again.found, again.already),
        (0, 0, 2),
        "{again:?}"
    );

    for file in ["IMG_0003.JPG", "IMG_0004.JPG", "IMG_0005.JPG"] {
        card.shoot(&format!("100CANON/{file}"));
    }
    let three = card.run(false);
    assert_eq!((three.imported, three.already), (3, 2), "{three:?}");
    assert_eq!(card.imported().len(), 6);
}

#[test]
fn a_name_taken_by_another_photo_numbers_the_whole_group() {
    let card = Card::new();
    card.shoot("100CANON/IMG_0001.JPG");
    card.shoot("100CANON/IMG_0001.CR3");
    // Another camera's IMG_0001.JPG, imported last year into the same month.
    fs::create_dir_all(card.pictures.join("2026/12")).unwrap();
    fs::write(card.pictures.join("2026/12/IMG_0001.JPG"), b"another photo").unwrap();
    let report = card.run(false);
    assert_eq!(report.imported, 1, "{report:?}");
    assert_eq!(
        card.imported(),
        [
            "2026/12/IMG_0001 (2).CR3",
            "2026/12/IMG_0001 (2).JPG",
            "2026/12/IMG_0001.JPG"
        ]
    );
    assert_eq!(
        fs::read(card.pictures.join("2026/12/IMG_0001.JPG")).unwrap(),
        b"another photo"
    );
}

#[test]
fn a_crash_before_the_ledger_is_written_copies_nothing_twice() {
    let card = Card::new();
    card.shoot("100CANON/IMG_0001.JPG");
    card.shoot("100CANON/IMG_0002.JPG");
    // Imported with a ledger that is then lost: the copies are there, the notes aren't.
    let lost = card.ledger.with_file_name("lost.jsonl");
    card.run_with(&lost, false);
    let report = card.run(false);
    assert_eq!((report.imported, report.found), (0, 2), "{report:?}");
    assert_eq!(card.imported().len(), 2);
    // A line cut short by a crash is ignored, and the next notes still read.
    let mut text = fs::read(&card.ledger).unwrap();
    text.extend_from_slice(b"{\"device\":\"CARD-UU");
    fs::write(&card.ledger, text).unwrap();
    card.shoot("100CANON/IMG_0003.JPG");
    assert_eq!(card.run(false).imported, 1);
    let again = card.run(false);
    assert_eq!((again.imported, again.already), (0, 3), "{again:?}");
}

#[test]
fn photos_are_deleted_from_the_card_only_when_asked_and_their_copies_match() {
    let card = Card::new();
    card.shoot("100CANON/IMG_0001.JPG");
    card.shoot("100CANON/IMG_0002.JPG");
    let kept = card.run(false);
    assert_eq!(kept.deleted, 0);
    assert!(card.card.join("DCIM/100CANON/IMG_0001.JPG").exists());

    // One copy is changed since: its original stays on the card.
    fs::write(card.pictures.join("2026/12/IMG_0002.JPG"), b"edited").unwrap();
    card.shoot("100CANON/IMG_0003.JPG");
    let report = card.run(true);
    assert_eq!((report.imported, report.deleted), (1, 2), "{report:?}");
    assert!(!card.card.join("DCIM/100CANON/IMG_0001.JPG").exists());
    assert!(card.card.join("DCIM/100CANON/IMG_0002.JPG").exists());
    assert!(!card.card.join("DCIM/100CANON/IMG_0003.JPG").exists());
    assert_eq!(
        fs::read(card.pictures.join("2026/12/IMG_0003.JPG")).unwrap(),
        b"IMG_0003.JPG".repeat(1000)
    );
}

#[test]
fn a_cancelled_import_notes_nothing_and_leaves_no_partial_file() {
    let card = Card::new();
    card.shoot("100CANON/IMG_0001.JPG");
    let options = card.options(true);
    let mut ledger = Ledger::open(&card.ledger).unwrap();
    let plan = plan(find(&card.card).unwrap(), &ledger, &options, taken);
    let report = import(plan, &mut ledger, &options, &AtomicBool::new(true), |_| {});
    assert!(report.cancelled && report.imported == 0 && report.deleted == 0);
    assert!(card.imported().is_empty());
    assert!(!card.ledger.exists());
    assert!(card.card.join("DCIM/100CANON/IMG_0001.JPG").exists());
}

// Windows has no mode that keeps an owner from reading.
#[cfg(unix)]
#[test]
fn a_file_that_cant_be_read_is_reported_and_tried_again_next_time() {
    use std::os::unix::fs::PermissionsExt;
    let card = Card::new();
    card.shoot("100CANON/IMG_0001.JPG");
    card.shoot("100CANON/IMG_0001.CR3");
    let raw = card.card.join("DCIM/100CANON/IMG_0001.CR3");
    fs::set_permissions(&raw, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(&raw).is_ok() {
        return; // root reads anything
    }
    let report = card.run(false);
    assert_eq!((report.imported, report.errors.len()), (0, 1), "{report:?}");
    assert!(
        !card.imported().iter().any(|f| f.contains(".xxpart")),
        "{:?}",
        card.imported()
    );
    fs::set_permissions(&raw, fs::Permissions::from_mode(0o644)).unwrap();
    let report = card.run(false);
    assert_eq!(report.imported + report.found, 1, "{report:?}");
    assert_eq!(card.imported().len(), 2);
}

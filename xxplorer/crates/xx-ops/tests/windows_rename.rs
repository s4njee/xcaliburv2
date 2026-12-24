//! WIN-O13. Each native operation is scoped to a disposable Windows fixture.

#![cfg(windows)]

use std::{
    ffi::{OsStr, OsString},
    fs, io,
    os::windows::ffi::OsStringExt,
    path::Path,
    process::Command,
};
use xx_ops::windows::{
    Dir,
    rename::{NameCase, RenameCheckpoint, RenameChoice, RenameJob, replace_name},
};

fn fixture() -> io::Result<(tempfile::TempDir, Dir, Dir)> {
    let temp = tempfile::tempdir()?;
    let root = Dir::open_absolute(temp.path())?;
    let dir = root.claim_folder(OsStr::new("items"))?;
    let jobs = root.claim_folder(OsStr::new("jobs"))?;
    Ok((temp, dir, jobs))
}

fn exact_names(directory: &Path) -> io::Result<Vec<OsString>> {
    fs::read_dir(directory)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect()
}

fn choice(dir: &Dir, old: impl AsRef<OsStr>, new: impl AsRef<OsStr>) -> io::Result<RenameChoice> {
    Ok(RenameChoice {
        source: old.as_ref().to_owned(),
        target: new.as_ref().to_owned(),
        observed: dir.inspect_rename(old.as_ref())?,
    })
}

#[test]
fn case_only_rename_preserves_id_and_changes_exact_enumerated_spelling() -> io::Result<()> {
    let (temp, dir, jobs) = fixture()?;
    let items = temp.path().join("items");
    fs::write(items.join("report.txt"), b"same data")?;
    assert_eq!(dir.name_case()?, NameCase::Insensitive);
    assert!(
        dir.name_case()?
            .same_name("report.txt".as_ref(), "Report.txt".as_ref())?
    );
    assert!(
        !dir.name_case()?
            .same_name("Straße".as_ref(), "STRASSE".as_ref())?
    );
    assert!(dir.inspect_rename("Report.txt".as_ref()).is_err());
    let request = choice(&dir, "report.txt", "Report.txt")?;
    let before = request.observed;
    let result = RenameJob::begin(&jobs, "case", &dir, &[request])?.resume(|_| Ok(()))?;
    assert_eq!(result.renamed, 1);
    assert!(result.cleanup_error.is_none(), "{result:?}");
    assert_eq!(exact_names(&items)?, [OsString::from("Report.txt")]);
    let after = dir.inspect_rename("Report.txt".as_ref())?;
    assert_eq!(after.stamp.file_id, before.stamp.file_id);
    assert_eq!(fs::read(items.join("Report.txt"))?, b"same data");
    Ok(())
}

#[test]
fn batch_swaps_files_and_renames_a_populated_folder() -> io::Result<()> {
    let (temp, dir, jobs) = fixture()?;
    let items = temp.path().join("items");
    fs::write(items.join("alpha.txt"), b"first")?;
    fs::write(items.join("beta.txt"), b"second")?;
    fs::create_dir(items.join("Folder"))?;
    fs::write(items.join("Folder/payload"), b"subtree")?;
    let choices = [
        choice(&dir, "alpha.txt", "beta.txt")?,
        choice(&dir, "beta.txt", "alpha.txt")?,
        choice(&dir, "Folder", "FOLDER")?,
    ];
    let result = RenameJob::begin(&jobs, "swap", &dir, &choices)?.resume(|_| Ok(()))?;
    assert_eq!(result.renamed, 3);
    assert!(result.cleanup_error.is_none(), "{result:?}");
    assert_eq!(fs::read(items.join("alpha.txt"))?, b"second");
    assert_eq!(fs::read(items.join("beta.txt"))?, b"first");
    assert_eq!(fs::read(items.join("FOLDER/payload"))?, b"subtree");
    for request in &choices {
        assert_eq!(
            dir.inspect_rename(&request.target)?.stamp.file_id,
            request.observed.stamp.file_id
        );
    }
    assert_eq!(exact_names(&items)?.len(), 3);
    Ok(())
}

#[test]
fn preflight_rejects_collisions_and_stale_selection_before_renaming_anything() -> io::Result<()> {
    let (temp, dir, jobs) = fixture()?;
    let items = temp.path().join("items");
    for name in ["one", "two", "Other"] {
        fs::write(items.join(name), name)?;
    }
    for choices in [
        [choice(&dir, "one", "THREE")?, choice(&dir, "two", "three")?],
        [choice(&dir, "one", "fresh")?, choice(&dir, "two", "oTHER")?],
    ] {
        assert_eq!(
            RenameJob::begin(&jobs, "collision", &dir, &choices)
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
    }
    let stale = choice(&dir, "two", "second")?;
    fs::rename(items.join("two"), items.join("quarantined"))?;
    fs::write(items.join("two"), b"replacement")?;
    assert!(
        RenameJob::begin(
            &jobs,
            "stale",
            &dir,
            &[choice(&dir, "one", "first")?, stale]
        )
        .is_err()
    );
    assert_eq!(fs::read(items.join("one"))?, b"one");
    assert_eq!(fs::read(items.join("Other"))?, b"Other");
    assert_eq!(fs::read(items.join("two"))?, b"replacement");
    assert_eq!(fs::read(items.join("quarantined"))?, b"two");
    assert_eq!(exact_names(&items)?.len(), 4);
    assert!(exact_names(&temp.path().join("jobs"))?.is_empty());
    Ok(())
}

#[test]
fn raw_windows_units_survive_batch_replacement_and_native_publication() -> io::Result<()> {
    let (temp, dir, jobs) = fixture()?;
    let items = temp.path().join("items");
    let old = OsString::from_wide(&[0xd800, 0x61, 0x61, 0x61, 0x61]);
    let new = OsString::from_wide(&[0xd800, 0x62, 0x62]);
    assert_eq!(replace_name(&old, "aa", "b").as_ref(), Some(&new));
    assert!(replace_name(&old, "", "b").is_none());
    assert!(replace_name(&old, "A", "b").is_none());
    fs::write(items.join(&old), b"literal")?;
    let request = choice(&dir, &old, &new)?;
    let result = RenameJob::begin(&jobs, "raw", &dir, &[request])?.resume(|_| Ok(()))?;
    assert!(result.cleanup_error.is_none(), "{result:?}");
    assert_eq!(exact_names(&items)?, std::slice::from_ref(&new));
    assert_eq!(fs::read(items.join(new))?, b"literal");
    Ok(())
}

#[test]
fn resume_after_parking_and_publishing_before_the_next_durable_record() -> io::Result<()> {
    let (temp, dir, jobs) = fixture()?;
    let items = temp.path().join("items");
    fs::write(items.join("a"), b"first")?;
    fs::write(items.join("b"), b"second")?;
    let choices = [choice(&dir, "a", "b")?, choice(&dir, "b", "a")?];
    let interrupt = |when| {
        move |step| {
            if when == step {
                Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "simulated interruption",
                ))
            } else {
                Ok(())
            }
        }
    };
    let id = "interrupted";
    assert_eq!(
        RenameJob::begin(&jobs, id, &dir, &choices)?
            .resume(interrupt(RenameCheckpoint::ParkedItem(0)))
            .unwrap_err()
            .kind(),
        io::ErrorKind::Interrupted
    );
    assert_eq!(
        fs::read(items.join(".xxpart-rename-interrupted/entry-0"))?,
        b"first"
    );
    assert_eq!(
        RenameJob::open(&jobs, id)?
            .resume(interrupt(RenameCheckpoint::PublishedItem(0)))
            .unwrap_err()
            .kind(),
        io::ErrorKind::Interrupted
    );
    assert_eq!(fs::read(items.join("b"))?, b"first");
    {
        let reopened = RenameJob::open(&jobs, id)?;
        assert_eq!(
            RenameJob::candidate_id(".xxpart-rename-interrupted".as_ref()),
            Some(id)
        );
        assert_eq!(
            reopened.pending_selection(&dir.pin()?)?,
            Some(OsString::from("b"))
        );
        assert_eq!(reopened.pending_selection(&jobs.pin()?)?, None);
    }
    let result = RenameJob::open(&jobs, id)?.resume(|_| Ok(()))?;
    assert_eq!(result.renamed, 2);
    assert!(result.cleanup_error.is_none(), "{result:?}");
    assert_eq!(fs::read(items.join("a"))?, b"second");
    assert_eq!(fs::read(items.join("b"))?, b"first");
    assert_eq!(exact_names(&items)?.len(), 2);
    Ok(())
}

#[test]
fn a_late_colliding_file_stays_untouched_and_the_batch_can_resume() -> io::Result<()> {
    let (temp, dir, jobs) = fixture()?;
    let items = temp.path().join("items");
    fs::write(items.join("before"), b"original")?;
    let request = choice(&dir, "before", "after")?;
    let created = request.observed.stamp.created;
    let id = "late";
    let error = RenameJob::begin(&jobs, id, &dir, &[request])?
        .resume(|step| {
            if step == RenameCheckpoint::Parked {
                fs::write(items.join("AFTER"), b"external")?;
            }
            Ok(())
        })
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(items.join("AFTER"))?, b"external");
    assert_eq!(
        fs::read(items.join(".xxpart-rename-late/entry-0"))?,
        b"original"
    );
    fs::rename(items.join("AFTER"), items.join("kept"))?;
    let result = RenameJob::open(&jobs, id)?.resume(|_| Ok(()))?;
    assert!(result.cleanup_error.is_none(), "{result:?}");
    assert_eq!(fs::read(items.join("after"))?, b"original");
    assert_eq!(dir.inspect_rename("after".as_ref())?.stamp.created, created);
    assert_eq!(fs::read(items.join("kept"))?, b"external");
    Ok(())
}

#[test]
fn a_junction_renames_as_a_link_and_never_traverses_its_target() -> io::Result<()> {
    let (temp, dir, jobs) = fixture()?;
    let items = temp.path().join("items");
    let target = temp.path().join("outside");
    fs::create_dir(&target)?;
    fs::write(target.join("sentinel"), b"outside unchanged")?;
    // Native cmd supports junctions without enabling Developer Mode or symlink privilege.
    let link = items.join("link");
    let output = Command::new("cmd")
        .args(["/d", "/c", "mklink", "/j"])
        .arg(&link)
        .arg(&target)
        .output()?;
    assert!(output.status.success(), "{output:?}");
    let request = choice(&dir, "link", "renamed")?;
    assert!(request.observed.reparse_tag.is_some());
    let id = request.observed.stamp.file_id;
    let outcome = RenameJob::begin(&jobs, "junction", &dir, &[request])?.resume(|_| Ok(()))?;
    assert!(outcome.cleanup_error.is_none(), "{outcome:?}");
    let renamed = dir.inspect_rename("renamed".as_ref())?;
    assert_eq!(renamed.stamp.file_id, id);
    assert!(renamed.reparse_tag.is_some());
    assert_eq!(fs::read(target.join("sentinel"))?, b"outside unchanged");
    assert_eq!(exact_names(&items)?, [OsString::from("renamed")]);
    Ok(())
}

#[test]
#[ignore = "needs a Windows account permitted to enable case sensitivity on a disposable folder"]
fn sensitive_directory_keeps_differently_cased_destinations_distinct() -> io::Result<()> {
    let (temp, dir, jobs) = fixture()?;
    let items = temp.path().join("items");
    let output = Command::new("fsutil")
        .args(["file", "setCaseSensitiveInfo"])
        .arg(&items)
        .arg("enable")
        .output()?;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(dir.name_case()?, NameCase::Sensitive);
    assert!(!dir.name_case()?.same_name("a".as_ref(), "A".as_ref())?);
    fs::write(items.join("a"), b"lower")?;
    fs::write(items.join("A"), b"upper")?;
    let request = [choice(&dir, "a", "dest")?, choice(&dir, "A", "DEST")?];
    let result = RenameJob::begin(&jobs, "sensitive", &dir, &request)?.resume(|_| Ok(()))?;
    assert!(result.cleanup_error.is_none(), "{result:?}");
    assert_eq!(fs::read(items.join("dest"))?, b"lower");
    assert_eq!(fs::read(items.join("DEST"))?, b"upper");
    assert_eq!(exact_names(&items)?.len(), 2);
    Ok(())
}

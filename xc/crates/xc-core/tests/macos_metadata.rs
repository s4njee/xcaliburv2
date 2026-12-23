#![cfg(all(target_os = "macos", feature = "libarchive"))]

use std::fs;
use std::process::Command;
use xc_core::browse::ArchiveIndex;
use xc_core::job::{CreateMapped, Engine, Extract, Request, SourceMapping};

#[test]
fn zip_appledouble_restores_quarantine_resource_fork_and_acl() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("input");
    let archive = temp.path().join("metadata.zip");
    let output = temp.path().join("out");
    let quarantine = b"0083;00000000;xc fixture;";
    let fork = b"resource fork";
    fs::write(&input, b"data fork").unwrap();
    xattr::set(&input, "com.apple.quarantine", quarantine).unwrap();
    xattr::set(&input, "com.apple.ResourceFork", fork).unwrap();
    assert!(
        Command::new("/bin/chmod")
            .args(["+a", "everyone allow read"])
            .arg(&input)
            .status()
            .unwrap()
            .success()
    );

    let engine = Engine::new().with_appledouble_metadata(true);
    let created = engine.run(Request::CreateMapped(CreateMapped {
        archive: archive.clone(),
        sources: vec![SourceMapping {
            source: input,
            member: "docs/file".into(),
        }],
        excludes: vec![],
        follow_symlinks: false,
        one_file_system: false,
        encoding: Default::default(),
        overwrite: Default::default(),
    }));
    assert!(created.succeeded(), "{created:?}");
    let index = ArchiveIndex::open(&archive).unwrap();
    assert!(
        index.entries().any(|e| e.name == "__MACOSX/docs/._file"),
        "an ordinary ZIP index exposes the portable metadata member"
    );

    let extraction = Extract {
        archive,
        destination: output.clone(),
        conflicts: Default::default(),
        limits: Default::default(),
        strip_components: 0,
        members: vec![],
        keep_going: false,
    };
    let plan = engine.plan(Request::Extract(extraction.clone())).unwrap();
    let extracted = engine.start_planned(plan).unwrap().wait();
    assert!(extracted.succeeded(), "{extracted:?}");
    let file = output.join("docs/file");
    assert_eq!(fs::read(&file).unwrap(), b"data fork");
    // macOS may rewrite the flags and agent when it copies a quarantine record.
    assert!(
        xattr::get(&file, "com.apple.quarantine").unwrap().is_some(),
        "the file is still quarantined"
    );
    assert_eq!(
        xattr::get(&file, "com.apple.ResourceFork")
            .unwrap()
            .as_deref(),
        Some(fork.as_slice())
    );
    let acl = Command::new("/bin/ls")
        .arg("-le")
        .arg(&file)
        .output()
        .unwrap();
    assert!(acl.status.success());
    assert!(String::from_utf8_lossy(&acl.stdout).contains("everyone allow read"));
    assert!(!output.join("__MACOSX").exists());

    let plain = temp.path().join("portable");
    let extracted = Engine::new().run(Request::Extract(Extract {
        destination: plain.clone(),
        ..extraction
    }));
    assert!(extracted.succeeded(), "{extracted:?}");
    assert!(plain.join("__MACOSX/docs/._file").is_file());
}

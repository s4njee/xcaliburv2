use std::fs::{self, File};
use std::path::Path;
use xc_core::ErrorKind;
use xc_core::archive::Format;
use xc_core::codec::Filter;
use xc_core::job::{
    Create, DestinationChoice, Engine, Extract, ExtractSelected, MemberSelector, Outcome,
    PlannedAction, Request, Status,
};
use xc_core::progress::Event;
use xc_core::questions::{Answer, FileKind, OnConflict, QuestionKind, Resolution, Scope};

fn append(archive: &mut tar::Builder<File>, path: &str, data: &[u8]) {
    let mut header = tar::Header::new_gnu();
    header.set_size(data.len() as u64);
    header.set_mode(0o644);
    archive.append_data(&mut header, path, data).unwrap();
}

fn fixture(path: &Path, members: &[(&str, &[u8])]) {
    let mut archive = tar::Builder::new(File::create(path).unwrap());
    for (name, data) in members {
        append(&mut archive, name, data);
    }
    archive.finish().unwrap();
}

fn request(archive: &Path, destination: &Path, conflicts: OnConflict) -> Extract {
    Extract {
        archive: archive.into(),
        destination: destination.into(),
        conflicts,
        limits: Default::default(),
        strip_components: 0,
        members: Vec::new(),
        keep_going: false,
    }
}

#[test]
fn preflight_matches_extraction_for_supported_fixture_formats() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("payload");
    fs::write(&input, "payload").unwrap();
    let engine = Engine::new();
    let formats = [
        ("tar", Format::Tar(Filter::None)),
        ("tar.gz", Format::Tar(Filter::Gzip)),
        ("tar.zst", Format::Tar(Filter::Zstd)),
        #[cfg(feature = "libarchive")]
        ("zip", Format::Zip),
        #[cfg(feature = "libarchive")]
        ("7z", Format::SevenZip),
    ];
    for (suffix, format) in formats {
        let archive = temp.path().join(format!("fixture.{suffix}"));
        engine
            .run(Request::Create(Create {
                archive: archive.clone(),
                sources: vec![input.clone()],
                format: Some(format),
                level: None,
                overwrite: false,
            }))
            .into_outcome()
            .unwrap();
        let destination = temp.path().join(format!("out/{suffix}"));
        let mut extract = request(&archive, &destination, OnConflict::Fail);
        extract.strip_components = input.components().count() - 2;
        let plan = engine.plan(Request::Extract(extract)).unwrap();
        assert!(!temp.path().join("out").exists());
        let preview = plan.preview();
        assert_eq!(preview.write_entries, 1);
        assert_eq!(preview.write_bytes, 7);
        assert_eq!(preview.required_bytes, preview.write_bytes);
        assert_eq!(preview.staging_bytes, 7);
        assert!(preview.available_bytes > 0);
        assert!(!preview.omitted_metadata.is_empty());
        let path = preview.entries[0].destination.clone().unwrap();
        assert!(matches!(
            engine
                .start_planned(plan)
                .unwrap()
                .wait()
                .into_outcome()
                .unwrap(),
            Outcome::Extracted { entries: 1 }
        ));
        assert_eq!(fs::read(destination.join(path)).unwrap(), b"payload");
        fs::remove_dir_all(temp.path().join("out")).unwrap();
    }
}

#[test]
fn reports_conflict_kinds_and_selected_destinations() {
    let temp = tempfile::tempdir().unwrap();
    let archive = temp.path().join("bundle.tar");
    fixture(
        &archive,
        &[("src/a.txt", b"new a"), ("src/b.txt", b"new b")],
    );
    let out = temp.path().join("out");
    fs::create_dir_all(out.join("a.txt")).unwrap();
    fs::write(out.join("b.txt"), "old b").unwrap();
    let engine = Engine::new();
    for policy in [OnConflict::Skip, OnConflict::KeepBoth] {
        let plan = engine
            .plan(Request::ExtractSelected(ExtractSelected {
                extract: request(&archive, &out, policy),
                selection: vec![
                    MemberSelector::Path("src/a.txt".into()),
                    MemberSelector::Path("src/b.txt".into()),
                ],
                re_root: true,
                flatten: false,
                special_permissions: Default::default(),
                matching: Default::default(),
            }))
            .unwrap();
        let preview = plan.preview();
        assert_eq!(preview.conflicts.len(), 2);
        assert_eq!(preview.conflicts[0].kind().existing, FileKind::Directory);
        assert_eq!(preview.conflicts[0].kind().incoming, FileKind::File);
        assert_eq!(preview.conflicts[1].kind().existing, FileKind::File);
        let expected = if policy == OnConflict::Skip {
            assert!(
                preview
                    .entries
                    .iter()
                    .all(|entry| matches!(entry.action, PlannedAction::Skip(_)))
            );
            0
        } else {
            assert!(
                preview
                    .entries
                    .iter()
                    .all(|entry| entry.action == PlannedAction::KeepBoth)
            );
            assert_eq!(preview.conflicts[1].keep_both_name, Path::new("b (2).txt"));
            2
        };
        assert_eq!(preview.write_entries, expected);
        let result = engine.start_planned(plan).unwrap().wait();
        assert!(
            matches!(result.into_outcome().unwrap(), Outcome::Extracted { entries } if entries == expected)
        );
    }
    assert!(out.join("a.txt").is_dir());
    assert_eq!(fs::read(out.join("b.txt")).unwrap(), b"old b");
    assert_eq!(fs::read(out.join("a (2).txt")).unwrap(), b"new a");
    assert_eq!(fs::read(out.join("b (2).txt")).unwrap(), b"new b");
}

#[test]
fn changed_member_and_replaced_parent_require_a_new_plan() {
    let temp = tempfile::tempdir().unwrap();
    let archive = temp.path().join("two.tar");
    fixture(&archive, &[("first", b"first"), ("second", b"second")]);
    let engine = Engine::new();
    let parent = temp.path().join("parent");
    let out = parent.join("out");
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join("second"), "old").unwrap();

    let extract = request(&archive, &out, OnConflict::Replace);
    let plan = engine.plan(Request::Extract(extract.clone())).unwrap();
    fs::write(out.join("second"), "changed in place").unwrap();
    let result = engine.start_planned(plan).unwrap().wait();
    assert_eq!(result.error.unwrap().kind, ErrorKind::Conflict);
    assert!(!out.join("first").exists());
    assert_eq!(fs::read(out.join("second")).unwrap(), b"changed in place");

    let missing = parent.join("missing");
    let plan = engine
        .plan(Request::Extract(request(
            &archive,
            &missing,
            OnConflict::Replace,
        )))
        .unwrap();
    fs::rename(&parent, temp.path().join("old-parent")).unwrap();
    fs::create_dir(&parent).unwrap();
    let result = engine.start_planned(plan).unwrap().wait();
    assert_eq!(result.error.unwrap().kind, ErrorKind::Conflict);
    assert!(!missing.exists());

    let plan = engine.plan(Request::Extract(extract)).unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(&archive)
        .unwrap()
        .set_len(5)
        .unwrap();
    let result = engine.start_planned(plan).unwrap().wait();
    assert_eq!(result.error.unwrap().kind, ErrorKind::SourceChanged);
    assert!(!out.exists());
}

#[test]
fn archive_layout_is_reported_without_reserving_the_destination() {
    let temp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    // Plans name the resolved destination, and macOS keeps temporary files behind a link.
    let root = temp.path().canonicalize().unwrap();
    let base = root.join("out");
    fs::create_dir(&base).unwrap();
    fs::write(base.join("bundle"), "existing").unwrap();
    type LayoutCase<'a> = (&'a [(&'a str, &'a [u8])], DestinationChoice, &'a str);
    let cases: &[LayoutCase<'_>] = &[
        (
            &[("root/a", b"a"), ("root/b", b"b")],
            DestinationChoice::ArchiveRoot("root".into()),
            "",
        ),
        (
            &[("one/a", b"a"), ("two/b", b"b")],
            DestinationChoice::Wrapper,
            "bundle-2",
        ),
        (&[("a", b"a")], DestinationChoice::Wrapper, "bundle-2"),
        (&[], DestinationChoice::Wrapper, "bundle-2"),
    ];
    let archive = temp.path().join("bundle.tar");
    for (members, choice, suffix) in cases {
        fixture(&archive, members);
        let plan = engine
            .plan_here(Request::Extract(request(&archive, &base, OnConflict::Fail)))
            .unwrap();
        assert_eq!(&plan.preview().choice, choice);
        let expected = if suffix.is_empty() {
            base.clone()
        } else {
            base.join(suffix)
        };
        assert_eq!(plan.preview().destination, expected);
        assert_eq!(fs::read_dir(&base).unwrap().count(), 1);
    }

    let plan = engine
        .plan_here(Request::Extract(request(&archive, &base, OnConflict::Fail)))
        .unwrap();
    fs::create_dir(base.join("bundle-2")).unwrap();
    assert_eq!(
        engine
            .start_planned(plan)
            .unwrap()
            .wait()
            .error
            .unwrap()
            .kind,
        ErrorKind::Conflict
    );
}

#[test]
fn rejects_unsafe_links_before_any_writes() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("links.tar");
    let mut archive = tar::Builder::new(File::create(&path).unwrap());
    append(&mut archive, "good", b"good");
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Symlink);
    header.set_size(0);
    header.set_mode(0o777);
    archive
        .append_link(&mut header, "bad", "../outside")
        .unwrap();
    archive.finish().unwrap();
    let out = temp.path().join("out");
    let engine = Engine::new();
    let plan = engine
        .plan(Request::Extract(request(&path, &out, OnConflict::Replace)))
        .unwrap();
    assert!(matches!(
        &plan.preview().entries[1].action,
        PlannedAction::Reject(report) if matches!(report.kind, ErrorKind::UnsafePath { .. })
    ));
    assert_eq!(
        engine.start_planned(plan).unwrap().wait().status,
        Status::Failed
    );
    assert!(!out.exists());
}

#[test]
fn planned_conflicts_can_be_answered_through_the_job_handle() {
    let temp = tempfile::tempdir().unwrap();
    let archive = temp.path().join("one.tar");
    fixture(&archive, &[("file", b"new")]);
    let out = temp.path().join("out");
    fs::create_dir(&out).unwrap();
    fs::write(out.join("file"), "old").unwrap();
    let engine = Engine::new();
    let plan = engine
        .plan(Request::Extract(request(&archive, &out, OnConflict::Ask)))
        .unwrap();
    assert!(matches!(
        plan.preview().entries[0].action,
        PlannedAction::Ask
    ));
    let planned_conflict = plan.preview().conflicts[0].clone();
    let job = engine.start_planned(plan).unwrap();
    while let Some(event) = job.events().recv() {
        if let Event::Question(question) = event {
            assert_eq!(
                question.kind,
                QuestionKind::Conflict(planned_conflict.clone())
            );
            job.answer(
                question.id,
                Answer::Conflict {
                    resolution: Resolution::Skip,
                    scope: Scope::Item,
                },
            )
            .unwrap();
        }
    }
    let result = job.wait();
    assert_eq!(result.status, Status::Succeeded);
    assert_eq!(result.skipped.len(), 1);
    assert_eq!(fs::read(out.join("file")).unwrap(), b"old");
}

#[test]
fn planned_conflict_questions_distinguish_both_directory_collisions() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("conflicts.tar");
    let mut archive = tar::Builder::new(File::create(&source).unwrap());
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Directory);
    header.set_mode(0o755);
    header.set_size(0);
    archive
        .append_data(&mut header, "incoming-dir", &b""[..])
        .unwrap();
    append(&mut archive, "incoming-dir/child", b"child");
    append(&mut archive, "incoming-file", b"file");
    archive.finish().unwrap();

    let out = temp.path().join("out");
    fs::create_dir_all(out.join("incoming-file")).unwrap();
    fs::write(
        out.join("incoming-file/original"),
        "original directory member",
    )
    .unwrap();
    fs::write(out.join("incoming-dir"), "original file").unwrap();
    fs::create_dir(out.join("incoming-dir (2)")).unwrap();
    let engine = Engine::new();
    let plan = engine
        .plan(Request::Extract(request(&source, &out, OnConflict::Ask)))
        .unwrap();
    let preview = plan.preview();
    assert_eq!(preview.conflicts[0].kind().existing, FileKind::File);
    assert_eq!(preview.conflicts[0].kind().incoming, FileKind::Directory);
    assert_eq!(
        preview.conflicts[0].keep_both_name,
        Path::new("incoming-dir (3)")
    );
    assert_eq!(preview.conflicts[1].kind().existing, FileKind::Directory);
    assert_eq!(preview.conflicts[1].kind().incoming, FileKind::File);

    let job = engine.start_planned(plan).unwrap();
    let mut seen = 0;
    while let Some(event) = job.events().recv() {
        let Event::Question(question) = event else {
            continue;
        };
        let QuestionKind::Conflict(conflict) = question.kind else {
            panic!("unexpected question")
        };
        let resolution = if seen == 0 {
            assert_eq!(conflict.keep_both_name, Path::new("incoming-dir (3)"));
            Resolution::KeepBoth
        } else {
            Resolution::Skip
        };
        seen += 1;
        job.answer(
            question.id,
            Answer::Conflict {
                resolution,
                scope: Scope::Item,
            },
        )
        .unwrap();
    }
    assert_eq!(seen, 2);
    assert_eq!(job.wait().status, Status::Succeeded);
    assert_eq!(
        fs::read(out.join("incoming-dir (3)/child")).unwrap(),
        b"child"
    );
    assert_eq!(
        fs::read(out.join("incoming-dir")).unwrap(),
        b"original file"
    );
    assert_eq!(
        fs::read(out.join("incoming-file/original")).unwrap(),
        b"original directory member"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn macos_volume_reports_conflicts_between_case_and_unicode_aliases() {
    let temp = tempfile::tempdir().unwrap();
    let probe = temp.path().join("Café");
    fs::write(&probe, b"probe").unwrap();
    if !temp.path().join("CAFE\u{301}").exists() {
        return; // This test needs a volume that aliases both spellings.
    }
    let source = temp.path().join("aliases.tar");
    fixture(
        &source,
        &[("Café.txt", b"first"), ("CAFE\u{301}.txt", b"second")],
    );
    let out = temp.path().join("out");
    let engine = Engine::new();
    let plan = engine
        .plan(Request::Extract(request(
            &source,
            &out,
            OnConflict::KeepBoth,
        )))
        .unwrap();
    let conflicts = &plan.preview().conflicts;
    assert_eq!(conflicts.len(), 1);
    assert_eq!(
        conflicts[0].keep_both_name,
        Path::new("CAFE\u{301} (2).txt")
    );
    engine
        .start_planned(plan)
        .unwrap()
        .wait()
        .into_outcome()
        .unwrap();
    assert_eq!(fs::read(out.join("Café.txt")).unwrap(), b"first");
    assert_eq!(
        fs::read(out.join("CAFE\u{301} (2).txt")).unwrap(),
        b"second"
    );
}

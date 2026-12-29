use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use xc_core::ErrorKind;
use xc_core::archive::Format;
use xc_core::browse::{ArchiveIndex, EntryKind};
use xc_core::capabilities::Solid;
use xc_core::codec::Filter;
use xc_core::job::{
    CreateEncoding, CreateMapped, Engine, Outcome, OverwritePolicy, Request, SourceMapping, Status,
};
use xc_core::progress::Event;
use xc_core::questions::{Action, Answer, QuestionKind};

fn mapped(archive: PathBuf, source: &Path, member: &str) -> CreateMapped {
    CreateMapped {
        archive,
        sources: vec![SourceMapping {
            source: source.into(),
            member: member.into(),
        }],
        excludes: Vec::new(),
        follow_symlinks: false,
        one_file_system: false,
        encoding: CreateEncoding::default(),
        overwrite: OverwritePolicy::Refuse,
    }
}

fn members(archive: &Path) -> BTreeMap<String, String> {
    let index = ArchiveIndex::open(archive).unwrap();
    index
        .entries()
        .filter(|entry| matches!(entry.kind, EntryKind::File | EntryKind::Hardlink))
        .map(|entry| {
            let mut data = String::new();
            index
                .read(entry.id)
                .unwrap()
                .read_to_string(&mut data)
                .unwrap();
            (entry.name, data)
        })
        .collect()
}

fn formats() -> impl Iterator<Item = Format> {
    [
        Format::Tar(Filter::None),
        Format::Tar(Filter::Gzip),
        Format::Tar(Filter::Bzip2),
        Format::Tar(Filter::Bzip3),
        Format::Tar(Filter::Xz),
        Format::Tar(Filter::Zstd),
        Format::Zip,
        Format::SevenZip,
        Format::Rar,
    ]
    .into_iter()
    .filter(|format| format.support().create.is_available())
}

#[test]
fn mapped_zip_and_7z_create_readable_numbered_sets_without_replacing_any_part() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let data = (0..4096)
        .map(|n| format!("record {n:04} value {}\n", (n * 7919) % 65537))
        .collect::<String>();
    let source = root.join("input.txt");
    fs::write(&source, &data).unwrap();
    let engine = Engine::new();
    for format in [Format::Zip, Format::SevenZip] {
        if !format.support().create_volumes() {
            continue;
        }
        let whole = root.join(format!("Sélection{}", format.suffixes()[0]));
        let mut request = mapped(whole.clone(), &source, "nested/日本語.txt");
        request.encoding.verify = true;
        request.encoding.volume_size = NonZeroU64::new(4096);
        let occupied = root.join(format!("SéLECTION{}.009", format.suffixes()[0]));
        fs::write(&occupied, b"old part").unwrap();
        let result = engine.run(Request::CreateMapped(request.clone()));
        assert_eq!(result.error.unwrap().kind, ErrorKind::Conflict);
        assert!(result.written.is_empty());
        assert_eq!(fs::read(&occupied).unwrap(), b"old part");
        fs::remove_file(occupied).unwrap();

        let result = engine.run(Request::CreateMapped(request.clone()));
        let written = result.written.clone();
        assert_eq!(result.into_outcome().unwrap(), Outcome::Created { format });
        assert!(written.len() > 1);
        assert!(!whole.exists());
        for (i, piece) in written.iter().enumerate() {
            assert_eq!(
                *piece,
                xc_core::browse::volumes::piece_name(&whole, i as u64 + 1)
            );
            let size = fs::metadata(piece).unwrap().len();
            assert!(size <= 4096);
            if i + 1 != written.len() {
                assert_eq!(size, 4096);
            }
        }
        assert_eq!(members(written.last().unwrap())["nested/日本語.txt"], data);

        if let Some(seven_zip) = std::env::var_os("XXTRACT_TEST_7ZIP") {
            let folder = tempfile::tempdir_in(root).unwrap();
            let mut output = std::ffi::OsString::from("-o");
            output.push(folder.path());
            let extracted = std::process::Command::new(seven_zip)
                .args(["x", "-y"])
                .arg(output)
                .arg(&written[0])
                .output()
                .unwrap();
            assert!(
                extracted.status.success(),
                "{}",
                String::from_utf8_lossy(&extracted.stdout)
            );
            assert_eq!(
                fs::read_to_string(folder.path().join("nested/日本語.txt")).unwrap(),
                data
            );
        }

        let first = fs::read(&written[0]).unwrap();
        let retry = engine.run(Request::CreateMapped(request));
        assert_eq!(retry.error.unwrap().kind, ErrorKind::Conflict);
        assert!(retry.written.is_empty());
        assert_eq!(fs::read(&written[0]).unwrap(), first);
    }
}

#[test]
fn mapped_names_and_exclusions_round_trip_in_each_available_format() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let source = root.join("original");
    let tree = root.join("tree");
    fs::write(&source, "mapped file").unwrap();
    fs::create_dir_all(tree.join("private")).unwrap();
    fs::write(tree.join("keep.txt"), "kept").unwrap();
    fs::write(tree.join("discard.tmp"), "excluded extension").unwrap();
    fs::write(tree.join("private/data"), "excluded subtree").unwrap();
    let engine = Engine::new();
    for format in formats() {
        let archive = root.join(format!("out{}", format.suffixes()[0]));
        let mut job = mapped(archive.clone(), &source, "renamed/notes[1].txt");
        job.sources.push(SourceMapping {
            source: tree.clone(),
            member: "content".into(),
        });
        job.excludes = vec!["**/*.tmp".into(), "content/private".into()];
        job.one_file_system = true;
        job.encoding.solid = Some(matches!(format.support().solid, Solid::Always));
        if format == Format::Zip {
            job.encoding.method = Some("store".into());
        }
        if format == Format::Tar(Filter::Xz) {
            job.encoding.dictionary_bytes = Some(256 << 10);
        }
        if format == Format::Tar(Filter::Bzip3) {
            job.encoding.block_bytes = Some(2 << 20);
        }
        if format == Format::Tar(Filter::Zstd) {
            job.encoding.threads = Some(1);
        }
        let result = engine.run(Request::CreateMapped(job));
        assert_eq!(result.into_outcome().unwrap(), Outcome::Created { format });
        assert_eq!(
            members(&archive),
            BTreeMap::from([
                ("content/keep.txt".into(), "kept".into()),
                ("renamed/notes[1].txt".into(), "mapped file".into()),
            ]),
            "{format:?}"
        );
    }
}

#[test]
fn invalid_options_and_mapped_collisions_are_refused() {
    let temp = tempfile::tempdir().unwrap();
    let archive = temp.path().join("out.tar");
    let missing = temp.path().join("missing");
    for format in formats() {
        let support = format.support();
        let mut job = mapped(archive.clone(), &missing, "item");
        job.encoding.format = Some(format);
        job.encoding.method = Some("unavailable-test-method".into());
        let error = Request::CreateMapped(job.clone()).validate().unwrap_err();
        assert!(matches!(error.kind(), ErrorKind::UnsupportedMethod { .. }));

        job.encoding.method = None;
        job.encoding.level = Some(support.levels.map_or(1, |levels| levels.max + 1));
        let error = Request::CreateMapped(job.clone()).validate().unwrap_err();
        assert_eq!(error.kind(), &ErrorKind::InvalidRequest, "{format:?} level");

        job.encoding.level = None;
        job.encoding.solid = Some(!matches!(support.solid, Solid::Always));
        let error = Request::CreateMapped(job.clone()).validate().unwrap_err();
        assert_eq!(error.kind(), &ErrorKind::InvalidRequest, "{format:?} solid");

        job.encoding.solid = None;
        job.encoding.dictionary_bytes = Some(1);
        let error = Request::CreateMapped(job.clone()).validate().unwrap_err();
        assert_eq!(
            error.kind(),
            &ErrorKind::InvalidRequest,
            "{format:?} dictionary"
        );

        job.encoding.dictionary_bytes = None;
        job.encoding.block_bytes = Some(1);
        let error = Request::CreateMapped(job.clone()).validate().unwrap_err();
        assert_eq!(error.kind(), &ErrorKind::InvalidRequest, "{format:?} block");

        job.encoding.block_bytes = None;
        job.encoding.threads = Some(0);
        let error = Request::CreateMapped(job).validate().unwrap_err();
        assert_eq!(
            error.kind(),
            &ErrorKind::InvalidRequest,
            "{format:?} threads"
        );
    }

    let mut job = mapped(archive.clone(), &missing, "one");
    job.sources.push(SourceMapping {
        source: missing,
        member: "./one".into(),
    });
    assert_eq!(
        Request::CreateMapped(job).validate().unwrap_err().kind(),
        &ErrorKind::InvalidRequest
    );

    let tree = temp.path().join("tree");
    fs::create_dir(&tree).unwrap();
    let file = tree.join("item");
    fs::write(&file, "data").unwrap();
    let mut job = mapped(archive.clone(), &tree, "mapped");
    job.sources.push(SourceMapping {
        source: file,
        member: "mapped/item".into(),
    });
    let result = Engine::new().run(Request::CreateMapped(job));
    assert_eq!(result.error.unwrap().kind, ErrorKind::InvalidRequest);
    assert!(!archive.exists());
}

#[test]
#[cfg(unix)]
fn follows_symlinks_only_when_requested_and_omits_its_output() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("tree");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("target"), "contents").unwrap();
    symlink("target", source.join("link")).unwrap();
    let archive = source.join("out.tar");
    let engine = Engine::new();

    let mut request = mapped(archive.clone(), &source, "renamed");
    engine
        .run(Request::CreateMapped(request.clone()))
        .into_outcome()
        .unwrap();
    let index = ArchiveIndex::open(&archive).unwrap();
    assert_eq!(index.len(), 3);
    let link = index
        .entries()
        .find(|entry| entry.name == "renamed/link")
        .unwrap();
    assert_eq!(link.kind, EntryKind::Symlink);

    request.follow_symlinks = true;
    request.overwrite = OverwritePolicy::Replace;
    engine
        .run(Request::CreateMapped(request))
        .into_outcome()
        .unwrap();
    assert_eq!(
        members(&archive),
        BTreeMap::from([
            ("renamed/link".into(), "contents".into()),
            ("renamed/target".into(), "contents".into()),
        ])
    );
}

#[test]
fn overwrite_confirmation_tracks_the_destination_revision() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    fs::write(&source, "new payload").unwrap();
    let archive = temp.path().join("out.tar");
    fs::write(&archive, "old revision").unwrap();
    let engine = Engine::new();
    let mut request = mapped(archive.clone(), &source, "item");
    let refused = engine.run(Request::CreateMapped(request.clone()));
    assert_eq!(refused.error.unwrap().kind, ErrorKind::Conflict);
    assert_eq!(fs::read_to_string(&archive).unwrap(), "old revision");

    request.overwrite = OverwritePolicy::Ask;
    let job = engine
        .start(Request::CreateMapped(request.clone()))
        .unwrap();
    let mut questions = 0;
    while let Some(event) = job.events().recv() {
        let Event::Question(question) = event else {
            continue;
        };
        assert!(matches!(
            question.kind,
            QuestionKind::Confirmation {
                action: Action::ReplaceArchive,
                ..
            }
        ));
        questions += 1;
        if questions == 1 {
            fs::write(&archive, "a different revision").unwrap();
        }
        job.answer(
            question.id,
            Answer::Confirm {
                yes: questions == 1,
            },
        )
        .unwrap();
    }
    assert_eq!(questions, 2);
    assert_eq!(job.wait().status, Status::Cancelled);
    assert_eq!(
        fs::read_to_string(&archive).unwrap(),
        "a different revision"
    );

    let job = engine.start(Request::CreateMapped(request)).unwrap();
    while let Some(event) = job.events().recv() {
        if let Event::Question(question) = event {
            job.answer(question.id, Answer::Confirm { yes: true })
                .unwrap();
        }
    }
    assert_eq!(job.wait().status, Status::Succeeded);
    assert_eq!(
        members(&archive),
        BTreeMap::from([("item".into(), "new payload".into())])
    );
}

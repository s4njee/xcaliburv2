use std::{
    fs,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};
use xt_core::{
    caps::{Caps, Feature},
    engine::{
        archive::Format,
        job::{Create, Engine, Extract, List, Open, Request, Status, Test},
        questions::{
            Answer, OnConflict, Question, QuestionId, QuestionKind, Resolution, Scope, Secret,
        },
    },
    jobs::{FakeRunner, FakeScript, FakeStep, JobRunner, JobView, LogTag, XcRunner},
};

fn collect(
    runner: &mut impl JobRunner,
    id: xt_core::engine::job::JobId,
    timeout: Duration,
) -> JobView {
    let start = Instant::now();
    let mut view = JobView::new(start);
    loop {
        view.apply(runner.drain(id), Instant::now());
        if view.status().is_some() {
            return view;
        }
        assert!(
            start.elapsed() < timeout,
            "job {} did not finish in {timeout:?}",
            id.0
        );
        thread::sleep(Duration::from_millis(1));
    }
}

fn create(archive: &Path, source: PathBuf, format: Option<Format>) -> Request {
    Request::Create(Create {
        archive: archive.into(),
        sources: vec![source],
        format,
        level: None,
        overwrite: false,
    })
}

#[test]
fn real_create_list_extract_test() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("hello.txt");
    fs::write(&src, b"hello from xxtract").unwrap();
    let archive = dir.path().join("hello.zip");
    let destination = dir.path().join("out");
    let mut runner = XcRunner::default();
    for request in [
        create(&archive, src, None),
        Request::List(List {
            archive: archive.clone(),
            print_names: false,
        }),
        Request::Extract(Extract {
            archive: archive.clone(),
            destination: destination.clone(),
            conflicts: Default::default(),
            strip_components: 0,
            members: Vec::new(),
            keep_going: false,
            limits: Default::default(),
        }),
        Request::Test(Test {
            archive: archive.clone(),
        }),
    ] {
        let id = runner.start(request).unwrap();
        let view = collect(&mut runner, id, Duration::from_secs(5));
        assert_eq!(view.status(), Some(Status::Succeeded), "{:?}", view.log());
        assert_eq!(view.result.as_ref().unwrap().entries, 1);
        assert_eq!(view.log().back().unwrap().tag, LogTag::Ok);
        assert!(view.current_entry().is_none());
    }
    let caps = Caps::load(Some(&archive)).unwrap();
    assert_eq!(caps.archive.as_ref().unwrap().format, Format::Zip);
    assert!(caps.why_not(Format::Zip, Feature::Extract).is_none());
    let result = Engine::new().run(Request::List(List {
        archive,
        print_names: false,
    }));
    let Some(xt_core::engine::job::Outcome::Listed { members: listing }) = result.outcome else {
        panic!("could not read back the test archive");
    };
    assert_eq!(listing.len(), 1);
    assert_eq!(
        fs::read(destination.join(&listing[0].path)).unwrap(),
        b"hello from xxtract"
    );
}

#[test]
fn finishing_extraction_can_be_cancelled_and_retried() {
    use std::{
        io,
        sync::Arc,
        time::{Duration, UNIX_EPOCH},
    };
    use xt_core::engine::{
        cancel::{self, CancelToken},
        job,
        progress::{Event, Phase, Progress},
    };

    for (with_links, existing_links) in [(false, false), (true, false), (true, true)] {
        let scratch = tempfile::tempdir().unwrap();
        let archive = scratch.path().join("deferred.tar");
        let destination = scratch.path().join("output");
        let folder = destination.join("tree");
        let member = folder.join("member");
        let link = folder.join("link");
        let middle = folder.join("middle");
        if existing_links {
            fs::create_dir_all(&folder).unwrap();
            fs::write(&member, b"from a previous extraction").unwrap();
            fs::hard_link(&member, &link).unwrap();
            fs::hard_link(&member, &middle).unwrap();
        }
        let restored_time = 946_684_800;
        let mut fixture = tar::Builder::new(fs::File::create(&archive).unwrap());
        let mut directory = tar::Header::new_gnu();
        directory.set_entry_type(tar::EntryType::Directory);
        directory.set_mtime(restored_time);
        directory.set_mode(0o750);
        directory.set_size(0);
        fixture
            .append_data(&mut directory, "tree", io::empty())
            .unwrap();
        if with_links {
            for (alias, target) in [("tree/link", "tree/middle"), ("tree/middle", "tree/member")] {
                let mut header = tar::Header::new_gnu();
                header.set_entry_type(tar::EntryType::Link);
                header.set_size(0);
                fixture.append_link(&mut header, alias, target).unwrap();
            }
        }
        let mut file = tar::Header::new_gnu();
        let contents = b"read before finalization";
        file.set_mode(0o640);
        file.set_size(contents.len() as u64);
        fixture
            .append_data(&mut file, "tree/member", &contents[..])
            .unwrap();
        fixture.into_inner().unwrap();

        let extraction = Extract {
            archive,
            destination,
            conflicts: OnConflict::Replace,
            strip_components: 0,
            members: Vec::new(),
            keep_going: false,
            limits: Default::default(),
        };
        let token = CancelToken::new();
        let observed = token.clone();
        let progress = Progress::new(Arc::new(move |event| match event {
            Event::Phase(Phase::FinishingExtraction) => observed.cancel(),
            Event::Finished(_) => panic!("cancelled extraction emitted Finished"),
            _ => {}
        }));
        let result = cancel::scope(&token, || {
            job::run(&Request::Extract(extraction.clone()), None, &progress)
        });
        assert!(token.is_cancelled());
        assert!(result.unwrap_err().is_cancelled());

        // Everything is as it was before the job.
        for path in [&member, &link, &middle] {
            if existing_links {
                assert_eq!(fs::read(path).unwrap(), b"from a previous extraction");
            } else {
                assert!(!path.exists());
            }
        }
        assert_eq!(folder.exists(), existing_links);

        let retry = Engine::new().run(Request::Extract(extraction));
        assert_eq!(retry.status, Status::Succeeded, "{:?}", retry.error);
        assert_eq!(fs::read(&member).unwrap(), contents);
        assert_eq!(
            fs::metadata(&folder).unwrap().modified().unwrap(),
            UNIX_EPOCH + Duration::from_secs(restored_time)
        );
        if with_links {
            fs::write(&member, b"updated through a hardlink").unwrap();
            assert_eq!(fs::read(&link).unwrap(), b"updated through a hardlink");
            assert_eq!(fs::read(&middle).unwrap(), b"updated through a hardlink");
        }
    }
}

#[test]
fn entry_log_survives_an_absent_foreground_consumer() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("many.tar");
    let destination = dir.path().join("output");
    let count = 768;
    let mut fixture = tar::Builder::new(fs::File::create(&archive).unwrap());
    let payload = [b'x'; 4096];
    for index in 0..count {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(payload.len() as u64);
        fixture
            .append_data(&mut header, format!("entry-{index}.bin"), &payload[..])
            .unwrap();
    }
    fixture.finish().unwrap();

    let mut runner = XcRunner::default();
    let id = runner
        .start(Request::Extract(Extract {
            archive,
            destination: destination.clone(),
            conflicts: OnConflict::Ask,
            strip_components: 0,
            members: Vec::new(),
            keep_going: false,
            limits: Default::default(),
        }))
        .unwrap();
    // Do not poll the runner while the engine creates the entries. Their
    // start/finish pairs alone exceed xc's 1,024-event progress queue.
    let last = destination.join(format!("entry-{}.bin", count - 1));
    let deadline = Instant::now() + Duration::from_secs(5);
    while fs::metadata(&last).map_or(true, |file| file.len() != payload.len() as u64) {
        assert!(
            Instant::now() < deadline,
            "extraction stalled before polling"
        );
        thread::sleep(Duration::from_millis(1));
    }
    let view = collect(&mut runner, id, Duration::from_secs(5));
    assert_eq!(view.status(), Some(Status::Succeeded));
    assert_eq!(view.log().len(), count + 2);
    for (index, line) in view.log().iter().skip(1).take(count).enumerate() {
        assert_eq!(line.tag, LogTag::Ok);
        assert_eq!(line.text, format!("entry-{index}.bin"));
    }
}

#[test]
fn fake_password_round_trip() {
    let request = Request::Open(Open {
        archive: "sample.zip".into(),
    });
    let result = Engine::new().run(request.clone());
    let question = Question {
        id: QuestionId(7),
        kind: QuestionKind::Password {
            archive: "sample.zip".into(),
            member: None,
            attempt: 1,
            headers_encrypted: true,
        },
    };
    let mut runner = FakeRunner::default();
    runner.enqueue(FakeScript { steps: vec![FakeStep::Question {
        question: question.clone(),
        accepts: |answer| matches!(answer, Answer::Password { password } if password.expose() == b"test-only"),
    }], result: result.clone(), cancelled: result });
    let id = runner.start(request).unwrap();
    let now = Instant::now();
    let mut view = JobView::new(now);
    view.apply(runner.drain(id), now);
    assert_eq!(view.pending_question.as_ref(), Some(&question));
    assert!(runner.answer(id, question.id, Answer::Skip).is_err());
    runner
        .answer(
            id,
            question.id,
            Answer::Password {
                password: Secret::new(b"test-only".to_vec()),
            },
        )
        .unwrap();
    view.apply(runner.drain(id), now);
    assert!(view.pending_question.is_none());
    assert!(view.result.is_some());
}

#[test]
fn cancel_large_create_within_250_ms() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("large.dat");
    // Written out, because a tar leaves out holes.
    fs::write(&src, vec![b'x'; 512 * 1024 * 1024]).unwrap();
    let archive = dir.path().join("cancelled.tar.gz");
    let mut runner = XcRunner::default();
    let id = runner.start(create(&archive, src, None)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut view = JobView::new(Instant::now());
    while view.current_entry().is_none() {
        view.apply(runner.drain(id), Instant::now());
        assert!(
            view.result.is_none() && Instant::now() < deadline,
            "create did not start"
        );
        thread::sleep(Duration::from_millis(1));
    }
    let start = Instant::now();
    runner.cancel(id).unwrap();
    let view = collect(&mut runner, id, Duration::from_millis(250));
    assert_eq!(view.status(), Some(Status::Cancelled));
    assert_eq!(view.log().back().unwrap().text, "Cancelled");
    assert!(start.elapsed() <= Duration::from_millis(250));
    assert!(!archive.exists());
}

#[test]
fn cancellation_after_payload_starts_keeps_the_existing_extract_and_stream_outputs() {
    use std::sync::Arc;
    use xt_core::engine::{
        cancel::{self, CancelToken},
        job::{self, Compress, Decompress},
        progress::{Event, Progress},
    };

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("member.dat");
    fs::write(&source, vec![b'x'; 1024 * 1024]).unwrap();
    let archive = dir.path().join("source.tar");
    let stream = dir.path().join("source.gz");
    let extract_dir = dir.path().join("extract");
    let stream_dir = dir.path().join("stream");
    fs::create_dir(&extract_dir).unwrap();
    fs::create_dir(&stream_dir).unwrap();
    let existing_member = extract_dir.join("member.dat");
    let existing_stream_output = stream_dir.join("source");
    for item in [&existing_member, &existing_stream_output] {
        fs::write(item, b"original").unwrap();
    }
    // An absolute Create source keeps its leading path components in the
    // archive. Use a known relative member so this exercises replacement.
    let mut input = fs::File::open(&source).unwrap();
    let mut header = tar::Header::new_ustar();
    header.set_mode(0o644);
    header.set_size(input.metadata().unwrap().len());
    let mut writer = tar::Builder::new(fs::File::create(&archive).unwrap());
    writer
        .append_data(&mut header, "member.dat", &mut input)
        .unwrap();
    writer.finish().unwrap();
    assert_eq!(
        Engine::new()
            .run(Request::Compress(Compress {
                input: source,
                output: stream.clone(),
                format: None,
                level: None,
                overwrite: false,
            }))
            .status,
        Status::Succeeded
    );

    for (request, output) in [
        (
            Request::Extract(Extract {
                archive,
                destination: extract_dir,
                conflicts: OnConflict::Replace,
                strip_components: 0,
                members: Vec::new(),
                keep_going: false,
                limits: Default::default(),
            }),
            existing_member,
        ),
        (
            Request::Decompress(Decompress {
                input: stream,
                output: existing_stream_output.clone(),
                overwrite: true,
            }),
            existing_stream_output,
        ),
    ] {
        let token = CancelToken::new();
        let observed = token.clone();
        let extracting = matches!(request, Request::Extract(_));
        // Cancel at the engine event, even if the entire job would finish
        // before the next UI polling interval.
        let progress = Progress::new(Arc::new(move |event| {
            // Archive extraction reports archive input while stream
            // decompression also reports bytes written.
            if matches!(event, Event::Bytes { input, output }
                if (extracting && input >= 64 * 1024) || (!extracting && output > 0))
            {
                observed.cancel();
            }
        }));
        let result = cancel::scope(&token, || job::run(&request, None, &progress));
        assert!(token.is_cancelled(), "no output event for {request:?}");
        let error = result.expect_err("cancellation must stop the job");
        assert!(error.is_cancelled(), "{request:?}: {error:#}");
        assert_eq!(fs::read(&output).unwrap(), b"original");
        let names: Vec<_> = fs::read_dir(output.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1, "{request:?} left {names:?}");
    }
}

#[test]
fn sparse_tar_cancellation_keeps_the_existing_member_and_allows_retry() {
    use std::io::{Cursor, Read, Seek, SeekFrom};
    use std::sync::Arc;
    use xt_core::engine::{
        cancel::{self, CancelToken},
        job,
        progress::{Event, Progress},
    };

    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("sparse.tar");
    let destination = dir.path().join("out");
    fs::create_dir(&destination).unwrap();
    let member = destination.join("holes.img");
    fs::write(&member, b"original").unwrap();

    let mut header = tar::Header::new_gnu();
    header.set_path("holes.img").unwrap();
    header.set_entry_type(tar::EntryType::GNUSparse);
    header.set_mode(0o600);
    // One block of data, a hole, 128 KiB of data, and a trailing hole.
    let first_len = 4096;
    let later_len = 128 * 1024;
    let later_offset = 8 << 20;
    let logical_len = 16 << 20;
    header.set_size((first_len + later_len) as u64);
    let gnu = header.as_gnu_mut().unwrap();
    gnu.set_real_size(logical_len);
    for (slot, offset, size) in [(0, 0, first_len), (1, later_offset, later_len)] {
        gnu.sparse[slot].set_offset(offset);
        gnu.sparse[slot].set_length(size as u64);
    }
    header.set_cksum();
    let bytes = [vec![b'A'; first_len], vec![b'B'; later_len]].concat();
    let mut tar = tar::Builder::new(fs::File::create(&archive).unwrap());
    tar.append(&header, Cursor::new(bytes)).unwrap();
    tar.finish().unwrap();

    let request = Request::Extract(Extract {
        archive,
        destination: destination.clone(),
        conflicts: OnConflict::Replace,
        strip_components: 0,
        members: Vec::new(),
        keep_going: false,
        limits: Default::default(),
    });
    let token = CancelToken::new();
    let observed = token.clone();
    let progress = Progress::new(Arc::new(move |event| {
        if matches!(event, Event::Bytes { input, .. } if input >= 64 * 1024) {
            observed.cancel();
        }
    }));
    let result = cancel::scope(&token, || job::run(&request, None, &progress));
    assert!(
        token.is_cancelled(),
        "the second sparse extent was never read"
    );
    let error = result.expect_err("cancellation must stop the sparse extraction");
    assert!(error.is_cancelled(), "{error:#}");
    assert_eq!(fs::read(&member).unwrap(), b"original");
    assert_eq!(fs::read_dir(&destination).unwrap().count(), 1);

    let retry = Engine::new().run(request);
    assert_eq!(retry.status, Status::Succeeded, "{:?}", retry.error);
    let mut restored = fs::File::open(&member).unwrap();
    assert_eq!(restored.metadata().unwrap().len(), logical_len);
    let mut byte = [0];
    for (offset, expected) in [
        (0, b'A'),
        (first_len as u64, 0),
        (later_offset, b'B'),
        (logical_len - 1, 0),
    ] {
        restored.seek(SeekFrom::Start(offset)).unwrap();
        restored.read_exact(&mut byte).unwrap();
        assert_eq!(byte[0], expected, "offset {offset}");
    }
}

#[test]
fn cancel_at_create_verify_and_convert_phase_boundaries() {
    use std::sync::Arc;
    use xt_core::engine::{
        cancel::{self, CancelToken},
        job::{self, Convert},
        progress::{Event, Phase, Progress},
    };

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("input");
    fs::write(&source, b"original contents").unwrap();
    let archive = dir.path().join("source.zip");
    Engine::new()
        .run(create(&archive, source.clone(), None))
        .into_outcome()
        .unwrap();
    let archive_bytes = fs::read(&archive).unwrap();
    let output = dir.path().join("destination.tar.gz");
    fs::write(&output, b"previous output").unwrap();
    let creation = Request::Create(Create {
        archive: output.clone(),
        sources: vec![source.clone()],
        format: None,
        level: None,
        overwrite: true,
    });
    let verify = Request::Test(Test {
        archive: archive.clone(),
    });
    let convert = Request::Convert(Convert {
        rar: None,
        archive: archive.clone(),
        output: output.clone(),
        format: None,
        level: None,
        overwrite: true,
    });
    let mut cases = vec![
        (&creation, Phase::Compressing),
        (&creation, Phase::FinalizingArchive),
        (&creation, Phase::FinishingCompression),
        (&verify, Phase::Reading),
        (&convert, Phase::Scanning),
        (&convert, Phase::FinalizingArchive),
    ];
    let rar = Request::Create(Create {
        archive: output.clone(),
        sources: vec![source.clone()],
        format: Some(Format::Rar),
        level: None,
        overwrite: true,
    });
    if Caps::load(None)
        .unwrap()
        .why_not(Format::Rar, Feature::Create)
        .is_none()
    {
        cases.extend([
            (&rar, Phase::StagingForRar),
            (&rar, Phase::CompressingWithRar),
            (&rar, Phase::VerifyingRar),
        ]);
    }
    for (request, stage) in cases {
        let token = CancelToken::new();
        let observed = token.clone();
        let progress = Progress::new(Arc::new(move |event| {
            if matches!(event, Event::Phase(phase) if phase == stage) {
                observed.cancel();
            }
        }));
        let result = cancel::scope(&token, || job::run(request, None, &progress));
        assert!(token.is_cancelled(), "missing {stage:?} event: {request:?}");
        let error = result.expect_err("cancellation must stop the job");
        assert!(error.is_cancelled(), "{stage:?} in {request:?}: {error:#}");
        assert_eq!(fs::read(&output).unwrap(), b"previous output");
        assert_eq!(fs::read(&archive).unwrap(), archive_bytes);
        assert_eq!(fs::read(&source).unwrap(), b"original contents");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
    }
}

#[test]
fn real_conflict_waits_for_an_answer() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("entry");
    fs::write(&src, b"new").unwrap();
    let archive = dir.path().join("conflict.tar");
    let destination = dir.path().join("out");
    let mut runner = XcRunner::default();
    let id = runner.start(create(&archive, src, None)).unwrap();
    assert_eq!(
        collect(&mut runner, id, Duration::from_secs(5)).status(),
        Some(Status::Succeeded)
    );
    let id = runner
        .start(Request::List(List {
            archive: archive.clone(),
            print_names: false,
        }))
        .unwrap();
    let result = collect(&mut runner, id, Duration::from_secs(5))
        .result
        .unwrap();
    let Some(xt_core::engine::job::Outcome::Listed { members }) = &result.outcome else {
        panic!("expected a listing");
    };
    let target = destination.join(&members[0].path);
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(&target, b"old").unwrap();

    let id = runner
        .start(Request::Extract(Extract {
            archive,
            destination,
            conflicts: OnConflict::Ask,
            strip_components: 0,
            members: vec![],
            keep_going: false,
            limits: Default::default(),
        }))
        .unwrap();
    let start = Instant::now();
    let mut view = JobView::new(start);
    while view.pending_question.is_none() {
        view.apply(runner.drain(id), Instant::now());
        assert!(
            view.result.is_none() && start.elapsed() < Duration::from_secs(5),
            "no conflict prompt"
        );
        thread::sleep(Duration::from_millis(1));
    }
    let question = view.pending_question.as_ref().unwrap();
    assert!(matches!(question.kind, QuestionKind::Conflict(_)));
    assert!(
        runner
            .answer(id, QuestionId(question.id.0 + 1), Answer::Skip)
            .is_err()
    );
    runner
        .answer(
            id,
            question.id,
            Answer::Conflict {
                resolution: Resolution::Skip,
                scope: Scope::Item,
            },
        )
        .unwrap();
    let view = collect(&mut runner, id, Duration::from_secs(5));
    assert_eq!(view.status(), Some(Status::Succeeded));
    assert_eq!(view.result.unwrap().skipped.len(), 1);
    assert_eq!(fs::read(target).unwrap(), b"old");
}

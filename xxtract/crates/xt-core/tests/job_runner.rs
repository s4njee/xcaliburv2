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
    // Sparse on disk, expensive to read and compress as part of a tar.gz.
    fs::File::create(&src)
        .unwrap()
        .set_len(512 * 1024 * 1024)
        .unwrap();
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

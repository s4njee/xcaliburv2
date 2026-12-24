use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use xc_core::ErrorKind;
use xc_core::job::{Engine, Extract, ExtractPublication, Request, Status};
use xc_core::progress::Event;
use xc_core::questions::{Answer, OnConflict, Resolution, Scope};

fn fixture(path: &Path, members: &[&str]) {
    let mut archive = tar::Builder::new(File::create(path).unwrap());
    for name in members {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(3);
        archive.append_data(&mut header, name, &b"new"[..]).unwrap();
    }
    archive.finish().unwrap();
}

fn request(root: &Path, conflicts: OnConflict) -> Request {
    Request::Extract(Extract {
        archive: root.join("fixture.tar"),
        destination: root.join("out"),
        conflicts,
        limits: Default::default(),
        strip_components: 0,
        members: Vec::new(),
        keep_going: false,
    })
}

fn assert_no_stage(root: &Path) {
    assert!(fs::read_dir(root).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".xc-extract-")
    }));
}

#[test]
fn cancellation_rolls_back_replacements_or_keeps_committed_members() {
    for (publication, expected) in [
        (ExtractPublication::Transactional, b"old".as_slice()),
        (ExtractPublication::PerFile, b"new".as_slice()),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fixture(&root.join("fixture.tar"), &["replace", "ask", "later"]);
        let out = root.join("out");
        fs::create_dir(&out).unwrap();
        fs::write(out.join("replace"), "old").unwrap();
        fs::write(out.join("ask"), "old").unwrap();
        let engine = Engine::new();
        let plan = engine
            .plan_with(request(root, OnConflict::Ask), false, publication)
            .unwrap();
        let job = engine.start_planned(plan).unwrap();
        let mut questions = 0;
        while let Some(event) = job.events().recv() {
            if let Event::Question(question) = event {
                questions += 1;
                if questions == 1 {
                    job.answer(
                        question.id,
                        Answer::Conflict {
                            resolution: Resolution::Replace,
                            scope: Scope::Item,
                        },
                    )
                    .unwrap();
                } else {
                    assert_eq!(fs::read(out.join("replace")).unwrap(), b"new");
                    job.cancel();
                }
            }
        }
        let result = job.wait();
        assert_eq!(questions, 2);
        assert_eq!(result.status, Status::Cancelled);
        assert_eq!(fs::read(out.join("replace")).unwrap(), expected);
        assert_eq!(fs::read(out.join("ask")).unwrap(), b"old");
        assert!(!out.join("later").exists());
        assert_no_stage(root);
    }
}

#[test]
fn a_planned_extraction_past_a_limit_is_rolled_back() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fixture(&root.join("fixture.tar"), &["replace", "second", "third"]);
    let out = root.join("out");
    fs::create_dir(&out).unwrap();
    fs::write(out.join("replace"), "old").unwrap();
    let Request::Extract(mut extract) = request(root, OnConflict::Replace) else {
        unreachable!()
    };
    extract.limits.members = Some(2);
    let engine = Engine::new();
    let plan = engine.plan(Request::Extract(extract)).unwrap();
    let error = engine.start_planned(plan).unwrap().wait().error.unwrap();
    assert!(
        matches!(error.kind, ErrorKind::LimitExceeded { .. }),
        "{error:?}"
    );
    assert_eq!(fs::read(out.join("replace")).unwrap(), b"old");
    assert_eq!(fs::read_dir(&out).unwrap().count(), 1);
    assert_no_stage(root);
}

#[test]
fn recover_after_process_kill_before_reviewing_again() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fixture(&root.join("fixture.tar"), &["new", "ask"]);
    let out = root.join("out");
    fs::create_dir(&out).unwrap();
    fs::write(out.join("ask"), "old").unwrap();

    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "kill_child_waiting_on_second_member",
            "--nocapture",
        ])
        .env("XC_TEST_KILL_EXTRACT_AT", root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !root.join("ready").exists() {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("transaction child exited before publishing the first member: {status}");
        }
        if start.elapsed() > Duration::from_secs(15) {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("transaction child never reached its question");
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(fs::read(out.join("new")).unwrap(), b"new");
    child.kill().unwrap();
    child.wait().unwrap();

    let engine = Engine::new();
    let plan = engine.plan(request(root, OnConflict::Replace)).unwrap();
    let recovered = engine.start_planned(plan).unwrap().wait();
    assert_eq!(recovered.error.unwrap().kind, ErrorKind::Conflict);
    assert!(!out.join("new").exists());
    assert_eq!(fs::read(out.join("ask")).unwrap(), b"old");
    assert_no_stage(root);

    let revised = engine.plan(request(root, OnConflict::Replace)).unwrap();
    engine
        .start_planned(revised)
        .unwrap()
        .wait()
        .into_outcome()
        .unwrap();
    assert_eq!(fs::read(out.join("new")).unwrap(), b"new");
    assert_eq!(fs::read(out.join("ask")).unwrap(), b"new");
    assert_no_stage(root);
}

#[test]
fn kill_child_waiting_on_second_member() {
    let Some(root) = std::env::var_os("XC_TEST_KILL_EXTRACT_AT").map(PathBuf::from) else {
        return;
    };
    let engine = Engine::new();
    let plan = engine.plan(request(&root, OnConflict::Ask)).unwrap();
    let job = engine.start_planned(plan).unwrap();
    while let Some(event) = job.events().recv() {
        if matches!(event, Event::Question(_)) {
            fs::write(root.join("ready"), b"").unwrap();
        }
    }
    panic!("child exits only when the parent kills it");
}

#[test]
fn a_plain_job_is_undone_unless_it_keeps_going() {
    for keep_going in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fixture(&root.join("fixture.tar"), &["replace", "second", "third"]);
        let out = root.join("out");
        fs::create_dir(&out).unwrap();
        fs::write(out.join("replace"), "old").unwrap();
        let Request::Extract(mut extract) = request(root, OnConflict::Replace) else {
            unreachable!()
        };
        extract.limits.members = Some(2);
        extract.keep_going = keep_going;
        let result = Engine::new().run(Request::Extract(extract));
        let error = result.error.unwrap();
        assert!(matches!(error.kind, ErrorKind::LimitExceeded { .. }));
        let (contents, count) = if keep_going {
            (&b"new"[..], 2)
        } else {
            (&b"old"[..], 1)
        };
        assert_eq!(fs::read(out.join("replace")).unwrap(), contents);
        assert_eq!(fs::read_dir(&out).unwrap().count(), count);
    }
}

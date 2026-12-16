//! EXT-4, TRUST-2: a job whose limits ask sends a question before going past one, and the
//! answer decides.

use std::fs;
use xc_core::ErrorKind;
use xc_core::job::{Create, Engine, Extract, Limits, Request, Status, limit_name};
use xc_core::progress::Event;
use xc_core::questions::{Action, Answer, OnConflict, QuestionKind};

/// Extract a three-file archive allowed two members, answering each question with `yes`.
/// Returns how the job ended, the questions' messages, and the files written.
fn extract(ask: bool, yes: bool) -> (Status, Vec<String>, usize) {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("p");
    fs::create_dir(&source).unwrap();
    for name in ["one", "two", "three"] {
        fs::write(source.join(name), name).unwrap();
    }
    let archive = dir.path().join("p.tar");
    let engine = Engine::new();
    engine
        .run(Request::Create(Create {
            archive: archive.clone(),
            sources: vec![source],
            format: None,
            level: None,
            overwrite: false,
        }))
        .into_outcome()
        .unwrap();
    let out = dir.path().join("out");
    let job = engine
        .start(Request::Extract(Extract {
            archive,
            destination: out.clone(),
            conflicts: OnConflict::Fail,
            strip_components: dir.path().components().count() - 1,
            members: vec![],
            keep_going: false,
            limits: Limits {
                members: Some(2),
                ask,
                ..Limits::default()
            },
        }))
        .unwrap();
    let mut asked = Vec::new();
    while let Some(event) = job.events().recv() {
        if let Event::Question(question) = event {
            let QuestionKind::Confirmation {
                action, message, ..
            } = &question.kind
            else {
                panic!("{question:?}");
            };
            assert_eq!(*action, Action::ExceedLimit);
            asked.push(message.clone());
            job.answer(question.id, Answer::Confirm { yes }).unwrap();
        }
    }
    let result = job.wait();
    if result.status == Status::Failed {
        let error = result.error.as_ref().unwrap();
        assert_eq!(
            error.kind,
            ErrorKind::LimitExceeded {
                limit: limit_name::MEMBERS.into()
            }
        );
    }
    let written = fs::read_dir(out.join("p")).map_or(0, Iterator::count);
    (result.status, asked, written)
}

#[test]
fn yes_lifts_the_limit_for_the_rest_of_the_job() {
    let (status, asked, written) = extract(true, true);
    assert_eq!(status, Status::Succeeded);
    assert_eq!(asked, ["the archive has more than 2 members"]);
    assert_eq!(written, 3);
}

#[test]
fn no_fails_the_job_at_the_limit() {
    let (status, asked, written) = extract(true, false);
    assert_eq!(status, Status::Failed);
    assert_eq!(asked.len(), 1);
    assert!(written < 3);
}

#[test]
fn limits_that_do_not_ask_fail_without_a_question() {
    let (status, asked, _) = extract(false, true);
    assert_eq!(status, Status::Failed);
    assert!(asked.is_empty());
}

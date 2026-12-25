use serde::{Serialize, de::DeserializeOwned};
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::sync::mpsc;
use std::time::Duration;
use xb_core::engine::CheckOptions;
use xb_core::job::*;
use xb_core::prune::PruneOptions;
use xb_core::restore::{Overwrite, RestoreOptions};

const TIMEOUT: Duration = Duration::from_secs(10);

fn backup() -> Request {
    Request::Backup {
        repo: "vault".into(),
        sources: vec!["home".into()],
        dry_run: false,
        options: Box::default(),
    }
}

fn confirm() -> QuestionKind {
    QuestionKind::Confirmation {
        message: "Continue?".into(),
    }
}

fn question(job: &JobHandle) -> Question {
    let Some(Event::Question(question)) = job.events().recv_timeout(TIMEOUT) else {
        panic!("missing question");
    };
    question
}

fn json<T: Serialize + DeserializeOwned>(value: &T) -> String {
    let line = serde_json::to_string(value).unwrap();
    let decoded: T = serde_json::from_str(&line).unwrap();
    assert_eq!(serde_json::to_string(&decoded).unwrap(), line);
    line
}

#[test]
fn job_types_cross_thread_boundaries() {
    fn check<T: Send + Sync>() {}
    check::<Request>();
    check::<JobHandle>();
    check::<JobControl>();
    check::<JobContext>();
    check::<Receiver>();
    check::<Event>();
    check::<Question>();
    check::<Answer>();
    check::<Secret>();
    check::<JobResult>();
    check::<ErrorKind>();
    check::<Error>();
}

#[test]
fn requests_round_trip_including_raw_path_bytes() {
    let raw = JobPath::from(OsString::from_vec(vec![b'a', 0xff]));
    let requests = [
        Request::Init {
            repo: "vault".into(),
        },
        Request::Backup {
            repo: "vault".into(),
            sources: vec![raw.clone(), "docs".into()],
            dry_run: true,
            options: Box::default(),
        },
        Request::Snapshots {
            repo: "vault".into(),
        },
        Request::Restore {
            repo: "vault".into(),
            snapshot: "latest".into(),
            target: raw,
            filter: Box::default(),
            options: Box::new(RestoreOptions {
                overwrite: Overwrite::IfChanged,
                ..RestoreOptions::default()
            }),
        },
        Request::Check {
            repo: "vault".into(),
            read_data: true,
            options: CheckOptions::default(),
        },
        Request::Forget {
            repo: "vault".into(),
            snapshots: vec!["s1".into()],
        },
        Request::Prune {
            repo: "vault".into(),
            dry_run: true,
            options: PruneOptions::default(),
        },
        Request::Copy {
            repo: "vault".into(),
            destination: "mirror".into(),
            snapshots: vec![],
        },
        Request::Unlock {
            repo: "vault".into(),
        },
    ];
    for request in &requests {
        request.validate().unwrap();
        assert_eq!(
            &serde_json::from_str::<Request>(&json(request)).unwrap(),
            request
        );
    }
    insta::assert_snapshot!(
        "requests",
        requests.iter().map(json).collect::<Vec<_>>().join("\n")
    );
    assert_eq!(
        serde_json::from_str::<Request>(r#"{"op":"backup","repo":"vault","sources":["home"]}"#)
            .unwrap(),
        backup()
    );
}

#[test]
fn fake_job_streams_every_event_and_round_trips_the_transcript() {
    let job = start(backup(), |request, ctx| {
        assert_eq!(request, backup());
        ctx.emit(Event::Phase(Phase::Scanning))?;
        ctx.emit(Event::Scan {
            files: 1,
            bytes: 100,
        })?;
        ctx.emit(Event::Totals {
            entries: Some(1),
            bytes: Some(100),
        })?;
        ctx.emit(Event::EntryStarted {
            id: 1,
            path: "home/a".into(),
            size: Some(100),
        })?;
        ctx.emit(Event::Bytes {
            input: 100,
            output: 40,
        })?;
        ctx.emit(Event::Dedup {
            chunks_reused: 1,
            bytes_saved: 60,
        })?;
        ctx.emit(Event::EntryFinished {
            id: 1,
            entries_done: 1,
            outcome: EntryOutcome::Done,
        })?;
        ctx.emit(Event::Warning(Warning {
            path: Some("home/a".into()),
            message: "source changed, retried".into(),
        }))?;
        assert!(matches!(ctx.ask(confirm())?, Answer::Confirm { yes: true }));
        ctx.emit(Event::PartSealed {
            part: "p1".into(),
            bytes: 40,
        })?;
        ctx.emit(Event::PartUploaded {
            part: "p1".into(),
            bytes: 40,
        })?;
        ctx.emit(Event::SnapshotCommitted {
            snapshot: "s1".into(),
        })
    })
    .unwrap();

    let mut transcript = Vec::new();
    while let Some(event) = job.events().recv_timeout(TIMEOUT) {
        transcript.push(json(&event));
        if let Event::Question(q) = event {
            let answer = Answer::Confirm { yes: true };
            transcript.push(json(&answer));
            job.answer(q.id, answer).unwrap();
        }
    }
    assert_eq!(job.events().dropped(), 0);
    let result = job.wait();
    assert!(result.succeeded());
    assert_eq!(result.snapshot.as_deref(), Some("s1"));
    assert_eq!(result.warnings.len(), 1);
    assert_eq!(
        transcript.last(),
        Some(&json(&Event::Finished(result.summary)))
    );
    transcript.push(json(&result));
    insta::assert_snapshot!("transcript", transcript.join("\n"));
}

#[test]
fn progress_saturates_without_blocking_or_losing_decisions_and_completion() {
    let (ready, full) = mpsc::channel();
    let job = start(backup(), move |_, ctx| {
        for n in 1..=2 {
            ctx.emit(Event::Bytes {
                input: n,
                output: n,
            })?;
        }
        for n in 1..=2 {
            ctx.emit(Event::Dedup {
                chunks_reused: n,
                bytes_saved: n,
            })?;
        }
        for id in 1..=QUEUE_CAPACITY as u64 {
            ctx.emit(Event::EntryFinished {
                id,
                outcome: EntryOutcome::Done,
                entries_done: id,
            })?;
        }
        ctx.emit(Event::Bytes {
            input: 500,
            output: 400,
        })?;
        ready.send(()).unwrap();
        assert!(matches!(ctx.ask(confirm())?, Answer::Confirm { yes: true }));
        // Fill the queue again before publishing the last milestones.
        for files in 1..=QUEUE_CAPACITY as u64 {
            ctx.emit(Event::Scan {
                files,
                bytes: files,
            })?;
        }
        ctx.emit(Event::SnapshotCommitted {
            snapshot: "s1".into(),
        })
    })
    .unwrap();
    full.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(job.events().dropped(), 3);
    assert_eq!(
        job.events().try_recv(),
        Some(Event::Bytes {
            input: 2,
            output: 2
        })
    );
    assert_eq!(
        job.events().try_recv(),
        Some(Event::Dedup {
            chunks_reused: 2,
            bytes_saved: 2
        })
    );
    for _ in 2..QUEUE_CAPACITY {
        assert!(matches!(
            job.events().try_recv(),
            Some(Event::EntryFinished { .. })
        ));
    }
    let q = question(&job);
    job.answer(q.id, Answer::Confirm { yes: true }).unwrap();
    let deadline = std::time::Instant::now() + TIMEOUT;
    while !job.is_finished() {
        assert!(
            std::time::Instant::now() < deadline,
            "worker blocked on a full queue"
        );
        std::thread::yield_now();
    }
    for _ in 0..QUEUE_CAPACITY {
        assert!(matches!(job.events().try_recv(), Some(Event::Scan { .. })));
    }
    assert!(matches!(
        job.events().recv(),
        Some(Event::SnapshotCommitted { .. })
    ));
    let expected = Summary {
        input: 500,
        output: 400,
        entries: QUEUE_CAPACITY as u64,
    };
    assert_eq!(job.events().recv(), Some(Event::Finished(expected)));
    assert_eq!(job.events().recv(), None);
    assert_eq!(job.wait().summary, expected);
}

#[test]
fn stale_duplicate_wrong_and_unsafe_answers_leave_the_question_intact() {
    let file = FileState {
        kind: FileKind::File,
        size: 42,
        modified: None,
    };
    let job = start(backup(), move |_, ctx| {
        let conflict = QuestionKind::Conflict {
            path: "a".into(),
            existing: file,
            incoming: file,
            keep_both_name: "a (1)".into(),
        };
        assert!(matches!(
            ctx.ask(conflict)?,
            Answer::Conflict {
                resolution: Resolution::KeepBoth,
                ..
            }
        ));
        assert!(matches!(
            ctx.ask(confirm())?,
            Answer::Confirm { yes: false }
        ));
        Ok(())
    })
    .unwrap();
    let control = job.control();
    let first = question(&job);
    let rename = |name: &str, scope| Answer::Conflict {
        resolution: Resolution::Rename { name: name.into() },
        scope,
    };
    for wrong in [
        Answer::Skip,
        rename("../escape", Scope::Item),
        rename("x", Scope::Job),
    ] {
        assert_eq!(
            control.answer(first.id, wrong).unwrap_err().code(),
            "invalid_request"
        );
    }
    let answer = Answer::Conflict {
        resolution: Resolution::KeepBoth,
        scope: Scope::Item,
    };
    insta::assert_snapshot!("conflict", format!("{}\n{}", json(&first), json(&answer)));
    control.answer(first.id, answer).unwrap();
    let second = question(&job);
    assert_ne!(first.id, second.id);
    assert!(
        control
            .answer(first.id, Answer::Confirm { yes: true })
            .is_err()
    );
    let waiter = std::thread::spawn(move || job.wait());
    control
        .answer(second.id, Answer::Confirm { yes: false })
        .unwrap();
    assert!(
        control
            .answer(second.id, Answer::Confirm { yes: true })
            .is_err()
    );
    assert!(waiter.join().unwrap().succeeded());
}

#[test]
fn secrets_only_travel_in_process() {
    let job = start(backup(), |_, ctx| {
        let Answer::Password { password } = ctx.ask(QuestionKind::Password {
            repo: "vault".into(),
            attempt: 1,
        })?
        else {
            panic!("expected password");
        };
        assert_eq!(password.expose(), b"test-secret");
        Ok(())
    })
    .unwrap();
    let q = question(&job);
    insta::assert_snapshot!(
        "password_prompt",
        format!("{}\n{}", json(&q), json(&Answer::Skip))
    );
    let answer = Answer::Password {
        password: Secret::new(b"test-secret"),
    };
    assert!(serde_json::to_string(&answer).is_err());
    assert!(
        serde_json::from_str::<Answer>(r#"{"answer":"password","password":"test-secret"}"#)
            .is_err()
    );
    job.answer(q.id, answer).unwrap();
    assert!(job.wait().succeeded());
}

#[test]
fn cancellation_and_loss_of_last_control_wake_questions() {
    for cancel in [true, false] {
        let job = start(backup(), |_, ctx| {
            ctx.ask(confirm())?;
            Ok(())
        })
        .unwrap();
        let q = question(&job);
        if cancel {
            job.cancel();
            assert!(job.answer(q.id, Answer::Confirm { yes: true }).is_err());
            assert_eq!(job.events().recv(), None);
        }
        let result = job.wait();
        assert_eq!(result.status, Status::Cancelled);
        assert_eq!(result.error.unwrap().code(), "cancelled");
    }
}

#[test]
fn failure_partial_and_panic_are_distinct_from_success() {
    let job = start(backup(), |_, _| {
        Err(Error::new(ErrorKind::NoSpace, "repository full"))
    })
    .unwrap();
    assert_eq!(job.events().recv(), None);
    let failure = job.wait();
    assert_eq!(failure.status, Status::Failed);
    assert_eq!(failure.error.as_ref().unwrap().code(), "no_space");
    let job = start(backup(), |_, ctx| {
        ctx.emit(Event::EntryFinished {
            id: 1,
            entries_done: 1,
            outcome: EntryOutcome::Failed,
        })
    })
    .unwrap();
    let partial = job.wait();
    assert_eq!(partial.status, Status::Partial);
    assert!(!partial.succeeded());
    let cancelled = start(backup(), |_, ctx| {
        ctx.ask(confirm())?;
        Ok(())
    })
    .unwrap()
    .wait();
    assert_eq!(cancelled.status, Status::Cancelled);
    insta::assert_snapshot!(
        "results",
        [failure, partial, cancelled]
            .iter()
            .map(json)
            .collect::<Vec<_>>()
            .join("\n")
    );
    let job = start(backup(), |_, _| panic!("test worker")).unwrap();
    assert_eq!(job.events().recv(), None);
    assert_eq!(job.wait().status, Status::Failed);
}

#[test]
fn invalid_request_never_starts_work() {
    let request = Request::Backup {
        repo: "vault".into(),
        sources: vec![],
        dry_run: false,
        options: Box::default(),
    };
    let Err(error) = start(request, |_, _| panic!("invalid request reached worker")) else {
        panic!("invalid job started");
    };
    assert_eq!(error.code(), "invalid_request");
}

#[test]
fn cancellation_reaches_xc_and_stays_local_to_the_job() {
    let (ready, started) = mpsc::channel();
    let (resume, paused) = mpsc::channel();
    let job = start(backup(), move |_, _| {
        ready.send(()).unwrap();
        paused.recv_timeout(TIMEOUT).unwrap();
        // An archive operation on this thread sees the same cancellation.
        xc_core::cancel::check()?;
        panic!("xc missed cancellation");
    })
    .unwrap();
    started.recv_timeout(TIMEOUT).unwrap();
    job.control().cancel();
    resume.send(()).unwrap();
    assert_eq!(job.wait().status, Status::Cancelled);
    assert!(
        start(backup(), |_, _| {
            xc_core::cancel::check()?;
            Ok(())
        })
        .unwrap()
        .wait()
        .succeeded()
    );
}

#[test]
fn late_cancel_does_not_hide_a_published_snapshot() {
    let (resume, paused) = mpsc::channel();
    let job = start(backup(), move |_, ctx| {
        ctx.emit(Event::SnapshotCommitted {
            snapshot: "published".into(),
        })?;
        paused.recv_timeout(TIMEOUT).unwrap();
        Ok(())
    })
    .unwrap();
    assert!(matches!(
        job.events().recv_timeout(TIMEOUT),
        Some(Event::SnapshotCommitted { .. })
    ));
    job.cancel();
    resume.send(()).unwrap();
    assert!(matches!(
        job.events().recv_timeout(TIMEOUT),
        Some(Event::Finished(_))
    ));
    let result = job.wait();
    assert!(result.succeeded());
    assert_eq!(result.snapshot.as_deref(), Some("published"));
}

#[test]
fn only_the_runtime_can_publish_questions_and_completion() {
    let job = start(backup(), |_, ctx| {
        for event in [
            Event::Question(Question {
                id: QuestionId(1),
                kind: confirm(),
            }),
            Event::Finished(Summary {
                input: 10,
                output: 5,
                entries: 1,
            }),
        ] {
            assert_eq!(ctx.emit(event).unwrap_err().code(), "invalid_request");
        }
        Ok(())
    })
    .unwrap();
    assert!(matches!(
        job.events().recv_timeout(TIMEOUT),
        Some(Event::Finished(Summary { entries: 0, .. }))
    ));
    assert_eq!(job.events().recv(), None);
    assert!(job.wait().succeeded());
}

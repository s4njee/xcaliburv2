use std::path::PathBuf;

use xdis_core::{Decision, Rate, Settings, SourceId};

use super::*;

pub(crate) fn spec(output: &str) -> Spec {
    Spec {
        title: "T".into(),
        source: PathBuf::from("/lib/T.S01E01.mkv"),
        source_id: SourceId {
            dev: 1,
            ino: 2,
            size: 3,
            mtime_ns: 4,
        },
        output: PathBuf::from(output),
        source_sample: None,
        settings: Settings::default(),
        decision: Decision {
            video_index: 0,
            field_order: "progressive".into(),
            qtgmc: false,
            assume_rate: false,
            rate: Rate::new(25, 1).unwrap(),
            frames: 100,
            pix_fmt: "yuv420p".into(),
            width: 64,
            height: 48,
            color_args: vec![],
            audio: vec![],
            subtitles: vec![],
            chunks: vec![],
        },
        ffmpeg_version: "n9.1".into(),
        tools: Default::default(),
    }
}

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(&dir.path().join("fleet.db")).unwrap();
    (dir, s)
}

#[test]
fn an_outage_notifies_once_after_five_minutes_across_restarts() {
    let (dir, mut s) = store();
    s.ensure_host(&HostRow {
        name: "windows".into(),
        slots: 1,
        min_free_mib: 0,
        draining: false,
    })
    .unwrap();
    assert!(
        s.host_offline("windows", 1_000, 1_000, None)
            .unwrap()
            .is_none()
    );
    drop(s);
    let db = dir.path().join("fleet.db");
    let mut s = Store::open(&db).unwrap();
    assert!(
        s.host_offline("windows", 299_000, 301_000, Some("agent disconnected"))
            .unwrap()
            .is_none()
    );
    assert!(
        s.host_offline("windows", 299_000, 301_001, None)
            .unwrap()
            .is_none()
    );
    let notice = s
        .host_offline("windows", 299_000, 301_001, Some("agent disconnected"))
        .unwrap()
        .unwrap();
    assert_eq!(notice["since_ms"], 1_000);
    drop(s);
    let mut s = Store::open(&db).unwrap();
    assert!(
        s.host_offline("windows", 302_000, 700_000, None)
            .unwrap()
            .is_none()
    );
    assert_eq!(s.events(0, 10).unwrap()[0].body, notice);
    s.host_online("windows").unwrap();
    assert!(
        s.host_offline("windows", 800_000, 800_000, None)
            .unwrap()
            .is_none()
    );
    assert!(
        s.host_offline("windows", 800_000, 1_100_001, Some("agent disconnected"))
            .unwrap()
            .is_some()
    );
}

#[test]
fn only_a_managed_queue_that_was_busy_notifies_when_it_drains() {
    use std::collections::BTreeSet;
    let (dir, mut s) = store();
    s.ensure_queue("docs", &QueuePolicy::default()).unwrap();
    s.ensure_queue("tv", &QueuePolicy::default()).unwrap();
    let socket = Path::new("/tmp/xq.sock");
    let queues = BTreeSet::from(["docs".into(), "tv".into()]);
    assert!(
        s.queue_activity(socket, &queues, &BTreeSet::new())
            .unwrap()
            .is_empty()
    );
    assert!(
        s.queue_activity(socket, &queues, &queues)
            .unwrap()
            .is_empty()
    );
    drop(s);
    let mut s = Store::open(&dir.path().join("fleet.db")).unwrap();
    let docs = BTreeSet::from(["docs".into()]);
    let notices = s.queue_activity(socket, &docs, &BTreeSet::new()).unwrap();
    assert_eq!(notices.len(), 1, "the removed tv group must not notify");
    assert_eq!(notices[0]["queue"], "docs");
    assert!(
        s.queue_activity(socket, &docs, &BTreeSet::new())
            .unwrap()
            .is_empty()
    );
    assert_eq!(s.events(0, 10).unwrap()[0].body, notices[0]);
}

fn encode(ordinal: u32) -> NewTask {
    NewTask {
        kind: TaskKind::Encode,
        ordinal,
        start_frame: Some(u64::from(ordinal) * 50),
        frames: Some(50),
    }
}

#[test]
fn source_eviction_keeps_shared_sources_and_remembers_pending_deletions() {
    let (dir, mut s) = store();
    let title = s.add_title("T", "docs", None).unwrap();
    let first = spec("/out/one.mkv");
    let second = spec("/out/two.mkv");
    let key = first.source_key();
    let a = s.add_job(title, &first, "one", "video").unwrap().id();
    let b = s.add_job(title, &second, "two", "video").unwrap().id();
    assert_eq!(key, second.source_key());
    s.ensure_host(&HostRow {
        name: "test".into(),
        slots: 1,
        min_free_mib: 0,
        draining: false,
    })
    .unwrap();
    let remote = |name: &str| PathBuf::from(format!("/scratch/{name}/source.mkv"));
    for source in [key.as_str(), "old", "recent"] {
        s.cache_source("test", source, &remote(source)).unwrap();
    }
    s.conn().execute_batch("UPDATE source_cache SET last_used_ms = 0; UPDATE source_cache SET last_used_ms = 1 WHERE source_key = 'recent'").unwrap();
    s.set_job_state(a, JobState::Published, None).unwrap();
    assert_eq!(
        s.begin_source_eviction("test").unwrap().as_deref(),
        Some("old")
    );
    drop(s);

    let mut s = Store::open(&dir.path().join("fleet.db")).unwrap();
    assert!(
        s.sources()
            .unwrap()
            .iter()
            .any(|row| row.key == "old" && row.evicting)
    );
    assert!(s.finish_source_eviction("test", "old").unwrap());
    assert!(!s.finish_source_eviction("test", "old").unwrap());
    assert_eq!(
        s.begin_source_eviction("test").unwrap().as_deref(),
        Some("recent")
    );
    assert_eq!(s.begin_source_eviction("test").unwrap(), None);

    s.set_job_state(b, JobState::Withdrawn, None).unwrap();
    assert_eq!(s.begin_source_eviction("test").unwrap(), Some(key));
}

#[test]
fn jobs_are_added_once_and_outputs_are_never_shared() {
    let (_d, mut s) = store();
    let t = s.add_title("T", "docs", None).unwrap();
    let a = s.add_job(t, &spec("/out/a.mkv"), "id-a", "v-a").unwrap();
    assert!(matches!(a, Added::New(_)));
    assert_eq!(
        s.add_job(t, &spec("/out/a.mkv"), "id-a", "v-a").unwrap(),
        Added::Existing(a.id())
    );
    let err = s
        .add_job(t, &spec("/out/a.mkv"), "id-b", "v-b")
        .unwrap_err();
    assert!(err.to_string().contains("already publishes"), "{err}");
    let job = s.job(a.id()).unwrap();
    assert_eq!((job.queue.as_str(), job.state), ("docs", JobState::Added));
    assert_eq!(job.spec, spec("/out/a.mkv"));
    s.set_job_state(a.id(), JobState::Withdrawn, None).unwrap();
    // A withdrawn job frees its identity and its output.
    assert!(matches!(
        s.add_job(t, &spec("/out/a.mkv"), "id-a", "v-a").unwrap(),
        Added::New(_)
    ));
}

#[test]
fn job_moves_are_checked() {
    let (_d, mut s) = store();
    let t = s.add_title("T", "q", None).unwrap();
    let id = s.add_job(t, &spec("/o/x.mkv"), "i", "v").unwrap().id();
    let err = s.set_job_state(id, JobState::Muxing, None).unwrap_err();
    assert!(matches!(err, Error::Move { .. }), "{err}");
    s.set_job_state(id, JobState::Open, None).unwrap();
    assert!(s.job(id).unwrap().started_ms.is_some());
    s.set_job_state(id, JobState::Muxing, None).unwrap();
}

#[test]
fn a_task_lives_through_lease_run_return_and_verify() {
    let (_d, mut s) = store();
    let t = s.add_title("T", "q", None).unwrap();
    let job = s.add_job(t, &spec("/o/x.mkv"), "i", "v").unwrap().id();
    s.ensure_tasks(job, &[encode(0), encode(1)]).unwrap();
    s.ensure_tasks(job, &[encode(0)]).unwrap();
    let tasks = s.tasks(job).unwrap();
    assert_eq!(tasks.len(), 2);
    let id = tasks[0].id;
    let epoch = s.lease(id, "freya").unwrap();
    assert!(matches!(s.started(id, epoch + 1), Err(Error::Stale { .. })));
    s.started(id, epoch).unwrap();
    let art = Artifact {
        host: "freya".into(),
        path: "/s/00000.mkv".into(),
        size: 10,
        xxh3: "ab".into(),
    };
    s.returned(id, epoch, Some(&art)).unwrap();
    s.verified(id, epoch).unwrap();
    assert_eq!(s.artifact(id).unwrap(), Some(art));
    let task = s.task(id).unwrap();
    assert_eq!(
        (task.state, task.host.as_deref()),
        (TaskState::Verified, Some("freya"))
    );
    // A verified task cannot be leased again without being replanned.
    assert!(s.lease(id, "freya").is_err());
    s.replan(job, &[id], false).unwrap();
    assert_eq!(s.task(id).unwrap().state, TaskState::Planned);
    assert_eq!(s.artifact(id).unwrap(), None);
}

#[test]
fn failures_count_by_class_and_releases_do_not() {
    let (_d, mut s) = store();
    let t = s.add_title("T", "q", None).unwrap();
    let job = s.add_job(t, &spec("/o/x.mkv"), "i", "v").unwrap().id();
    s.ensure_tasks(job, &[encode(0)]).unwrap();
    let id = s.tasks(job).unwrap()[0].id;
    for _ in 0..3 {
        let e = s.lease(id, "h").unwrap();
        s.release(id, e).unwrap();
    }
    assert_eq!(s.task(id).unwrap().attempts, 0);
    let e = s.lease(id, "h").unwrap();
    assert_eq!(
        s.failed(id, e, FailureClass::Deterministic, "bad").unwrap(),
        TaskState::Planned
    );
    let e = s.lease(id, "h").unwrap();
    assert_eq!(
        s.failed(id, e, FailureClass::Deterministic, "bad").unwrap(),
        TaskState::Failed
    );
    let task = s.task(id).unwrap();
    assert_eq!(task.attempts, 2);
    assert_eq!(
        task.failure,
        Some((FailureClass::Deterministic, "bad".into()))
    );
    s.replan(job, &[], true).unwrap();
    assert_eq!(s.task(id).unwrap().attempts, 0);
}

#[test]
fn a_stale_capability_report_cannot_exclude_the_next_host() {
    let (_dir, mut store) = store();
    for name in ["freya", "apollo"] {
        store
            .ensure_host(&HostRow {
                name: name.into(),
                slots: 1,
                min_free_mib: 0,
                draining: false,
            })
            .unwrap();
    }
    let title = store.add_title("T", "q", None).unwrap();
    let job = store
        .add_job(title, &spec("/o/x.mkv"), "i", "v")
        .unwrap()
        .id();
    store.ensure_tasks(job, &[encode(0)]).unwrap();
    let task = store.tasks(job).unwrap()[0].id;
    let old_epoch = store.lease(task, "freya").unwrap();
    store
        .reject_capability(task, old_epoch, "missing encoder")
        .unwrap();
    let epoch = store.lease(task, "apollo").unwrap();

    assert!(matches!(
        store.reject_capability(task, old_epoch, "stale report"),
        Err(Error::Stale { .. })
    ));
    assert_eq!(
        store.capability_failures().unwrap()[&task],
        [("freya".into(), "missing encoder".into())].into()
    );
    assert_eq!(store.task(task).unwrap().attempts, 0);
    store.started(task, epoch).unwrap();
    store.return_verified(task, epoch, None).unwrap();
    assert!(store.capability_failures().unwrap().is_empty());
}

#[test]
fn publishing_goes_through_an_intent() {
    let (_d, mut s) = store();
    let t = s.add_title("T", "q", None).unwrap();
    let job = s.add_job(t, &spec("/o/x.mkv"), "i", "v").unwrap().id();
    s.set_job_state(job, JobState::Open, None).unwrap();
    s.set_job_state(job, JobState::Muxing, None).unwrap();
    let intent = Intent {
        job,
        part: "/o/.x.part".into(),
        target: "/o/x.mkv".into(),
        size: 9,
        xxh3: "cd".into(),
    };
    s.begin_publish(&intent).unwrap();
    assert_eq!(s.intents().unwrap(), vec![intent]);
    s.finish_publish(job).unwrap();
    assert!(s.intents().unwrap().is_empty());
    assert_eq!(s.receipt(job).unwrap(), Some((9, "cd".into())));
    assert_eq!(s.job(job).unwrap().state, JobState::Published);
}

#[test]
fn events_are_kept_in_order() {
    let (_d, mut s) = store();
    let a = s
        .event("job", Some(1), &serde_json::json!({"state": "open"}))
        .unwrap();
    s.event("log", None, &serde_json::json!("hello")).unwrap();
    let all = s.events(0, 10).unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(s.events(a, 10).unwrap()[0].kind, "log");
}

#[test]
fn forgetting_a_new_job_removes_its_title() {
    let (_d, mut s) = store();
    let t = s.add_title("T", "q", None).unwrap();
    let job = s.add_job(t, &spec("/o/x.mkv"), "i", "v").unwrap().id();
    s.forget_job(job).unwrap();
    assert!(s.jobs(None).unwrap().is_empty());
    let n: i64 = s
        .conn()
        .query_row("SELECT count(*) FROM titles", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
}

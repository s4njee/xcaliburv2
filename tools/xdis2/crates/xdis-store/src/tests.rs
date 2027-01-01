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
        reuse: None,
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
            crop: None,
            script: None,
            color_args: vec![],
            tag_frames: false,
            hdr: None,
            dovi: None,
            dropped: Vec::new(),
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
        name: "workstation1".into(),
        slots: 1,
        min_free_mib: 0,
        draining: false,
        ..Default::default()
    })
    .unwrap();
    assert!(
        s.host_offline("workstation1", 1_000, 1_000, None)
            .unwrap()
            .is_none()
    );
    drop(s);
    let db = dir.path().join("fleet.db");
    let mut s = Store::open(&db).unwrap();
    assert!(
        s.host_offline("workstation1", 299_000, 301_000, Some("agent disconnected"))
            .unwrap()
            .is_none()
    );
    assert!(
        s.host_offline("workstation1", 299_000, 301_001, None)
            .unwrap()
            .is_none()
    );
    let notice = s
        .host_offline("workstation1", 299_000, 301_001, Some("agent disconnected"))
        .unwrap()
        .unwrap();
    assert_eq!(notice["since_ms"], 1_000);
    drop(s);
    let mut s = Store::open(&db).unwrap();
    assert!(
        s.host_offline("workstation1", 302_000, 700_000, None)
            .unwrap()
            .is_none()
    );
    assert_eq!(s.events(0, 10).unwrap()[0].body, notice);
    assert_eq!(
        s.host_online("workstation1").unwrap().unwrap()["kind"],
        "host-online"
    );
    assert!(s.host_online("workstation1").unwrap().is_none());
    assert!(
        s.host_offline("workstation1", 800_000, 800_000, None)
            .unwrap()
            .is_none()
    );
    assert!(
        s.host_offline(
            "workstation1",
            800_000,
            1_100_001,
            Some("agent disconnected")
        )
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
        ..Default::default()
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
    let epoch = s.lease(id, "main").unwrap();
    assert!(matches!(s.started(id, epoch + 1), Err(Error::Stale { .. })));
    s.started(id, epoch).unwrap();
    let art = Artifact {
        host: "main".into(),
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
        (TaskState::Verified, Some("main"))
    );
    // A verified task cannot be leased again without being replanned.
    assert!(s.lease(id, "main").is_err());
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
    for name in ["main", "laptop"] {
        store
            .ensure_host(&HostRow {
                name: name.into(),
                slots: 1,
                min_free_mib: 0,
                draining: false,
                ..Default::default()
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
    let old_epoch = store.lease(task, "main").unwrap();
    store
        .reject_capability(task, old_epoch, "missing encoder")
        .unwrap();
    let epoch = store.lease(task, "laptop").unwrap();

    assert!(matches!(
        store.reject_capability(task, old_epoch, "stale report"),
        Err(Error::Stale { .. })
    ));
    assert_eq!(
        store.capability_failures().unwrap()[&task],
        [("main".into(), "missing encoder".into())].into()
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
fn queue_sizes_come_from_checked_chunks_and_published_files() {
    let (dir, mut s) = store();
    let t = s.add_title("T", "q", None).unwrap();
    let job = s.add_job(t, &spec("/o/x.mkv"), "i", "v").unwrap().id();
    let gone = s.add_job(t, &spec("/o/y.mkv"), "j", "w").unwrap().id();
    s.set_job_state(gone, JobState::Withdrawn, None).unwrap();
    s.ensure_tasks(job, &[encode(0), encode(1)]).unwrap();
    for (task, verify) in s.tasks(job).unwrap().iter().zip([true, false]) {
        let epoch = s.lease(task.id, "main").unwrap();
        s.started(task.id, epoch).unwrap();
        let chunk = Artifact {
            host: "main".into(),
            path: "/s/chunk.mkv".into(),
            size: 10,
            xxh3: "ab".into(),
        };
        s.returned(task.id, epoch, Some(&chunk)).unwrap();
        if verify {
            s.verified(task.id, epoch).unwrap();
        }
    }
    let reader = Store::open_read_only(&dir.path().join("fleet.db")).unwrap();
    let mut expected = EncodedJob {
        id: job,
        queue: "q".into(),
        total_frames: 100,
        source_bytes: 3,
        published_bytes: None,
        verified_bytes: 10,
        ended_ms: None,
    };
    assert_eq!(reader.encoded_jobs().unwrap(), [expected.clone()]);

    s.ensure_queue("later", &QueuePolicy::default()).unwrap();
    s.move_job_queue(job, "later").unwrap();
    s.set_job_state(job, JobState::Open, None).unwrap();
    s.set_job_state(job, JobState::Muxing, None).unwrap();
    s.begin_publish(&Intent {
        job,
        part: "/o/.x.part".into(),
        target: "/o/x.mkv".into(),
        size: 9,
        xxh3: "cd".into(),
    })
    .unwrap();
    s.finish_publish(job).unwrap();
    expected.queue = "later".into();
    expected.ended_ms = s.job(job).unwrap().ended_ms;
    assert!(expected.ended_ms.is_some());
    expected.published_bytes = Some(9);
    assert_eq!(reader.encoded_jobs().unwrap(), [expected]);

    // A reader neither makes a ledger nor changes one.
    let missing = dir.path().join("none.db");
    assert!(Store::open_read_only(&missing).is_err() && !missing.exists());
    assert!(reader.conn().execute("DELETE FROM jobs", []).is_err());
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

/// G13.4: a leaving mux host keeps only the jobs that have something there, and starts from
/// hosts.toml when it comes back.
#[test]
fn a_leaving_host_keeps_the_muxes_it_has_results_for() {
    let (_d, mut s) = store();
    for name in ["here", "south", "north"] {
        s.ensure_host(&HostRow {
            name: name.into(),
            slots: 1,
            ..Default::default()
        })
        .unwrap();
    }
    let t = s.add_title("T", "q", None).unwrap();
    let mut jobs = Vec::new();
    for name in ["x", "y", "z"] {
        let job = s
            .add_job(t, &spec(&format!("/o/{name}.mkv")), name, name)
            .unwrap()
            .id();
        s.ensure_tasks(job, &[encode(0), encode(1)]).unwrap();
        s.choose_mux_host(job, "south", "here").unwrap();
        s.set_job_state(job, JobState::Open, None).unwrap();
        jobs.push(job);
    }
    let first = s.tasks(jobs[0]).unwrap()[0].id;
    let epoch = s.lease(first, "north").unwrap();
    s.started(first, epoch).unwrap();
    let artifact = Artifact {
        host: "south".into(),
        path: "/scratch/1.mkv".into(),
        size: 1,
        xxh3: "ab".into(),
    };
    s.return_verified(first, epoch, Some(&artifact)).unwrap();
    // The first job has a result there, the second has one on its way.
    let waiting = s
        .move_muxes("south", "north", "here", &[jobs[1]].into())
        .unwrap();
    assert_eq!(waiting, jobs[..2]);
    assert_eq!(s.mux_host(jobs[2]).unwrap().as_deref(), Some("north"));
    assert_eq!(s.mux_host(jobs[0]).unwrap().as_deref(), Some("south"));
    let waiting = s
        .move_muxes("south", "north", "here", &Default::default())
        .unwrap();
    assert_eq!(waiting, jobs[..1]);

    let mut departure = Departure {
        host: "south".into(),
        entry: "[[host]]".into(),
        handed_back: false,
    };
    s.record_departure(&departure).unwrap();
    departure.handed_back = true;
    s.record_departure(&departure).unwrap();
    assert_eq!(s.departures().unwrap(), [departure]);
    s.change_hosts(&[HostEdit {
        host: "south".into(),
        setting: HostSetting::Slots,
        value: Some("4".into()),
        until_ms: Some(now_ms() + 60_000),
    }])
    .unwrap();
    s.reset_departed("south").unwrap();
    s.forget_departure("south").unwrap();
    let row = |s: &Store| s.hosts().unwrap().into_iter().find(|h| h.name == "south");
    let south = row(&s).unwrap();
    assert_eq!((south.slots, south.normal_slots), (1, None));
    assert!(south.timers.is_empty() && s.departures().unwrap().is_empty());
}

#[test]
fn a_host_that_left_the_fleet_gives_back_its_work() {
    let (_d, mut s) = store();
    for name in ["here", "gone"] {
        s.ensure_host(&HostRow {
            name: name.into(),
            slots: 1,
            min_free_mib: 0,
            draining: false,
            ..Default::default()
        })
        .unwrap();
    }
    let artifact = |host: &str, id: i64| Artifact {
        host: host.into(),
        path: format!("/scratch/{id}.mkv").into(),
        size: 1,
        xxh3: "ab".into(),
    };
    let t = s.add_title("T", "q", None).unwrap();
    let job = s.add_job(t, &spec("/o/x.mkv"), "i", "v").unwrap().id();
    let mux = NewTask {
        kind: TaskKind::Mux,
        ordinal: 0,
        start_frame: None,
        frames: None,
    };
    s.ensure_tasks(job, &[encode(0), encode(1), encode(2), mux])
        .unwrap();
    let ids: Vec<i64> = s.tasks(job).unwrap().iter().map(|t| t.id).collect();
    s.choose_mux_host(job, "gone", "here").unwrap();
    s.place_file(job, "gone").unwrap();
    s.set_job_state(job, JobState::Open, None).unwrap();
    // Made here and collected on the host that leaves, made and kept here, and still running there.
    for (id, kept) in [(ids[0], "gone"), (ids[1], "here")] {
        let epoch = s.lease(id, "here").unwrap();
        s.started(id, epoch).unwrap();
        s.return_verified(id, epoch, Some(&artifact(kept, id)))
            .unwrap();
    }
    let running = s.lease(ids[2], "gone").unwrap();
    s.started(ids[2], running).unwrap();
    s.set_job_state(job, JobState::Muxing, None).unwrap();

    // A published job keeps what it has, wherever that is.
    let done = s.add_job(t, &spec("/o/y.mkv"), "j", "w").unwrap().id();
    s.ensure_tasks(done, &[encode(0)]).unwrap();
    let kept = s.tasks(done).unwrap()[0].id;
    let epoch = s.lease(kept, "gone").unwrap();
    s.started(kept, epoch).unwrap();
    s.return_verified(kept, epoch, Some(&artifact("gone", kept)))
        .unwrap();
    for state in [JobState::Open, JobState::Muxing, JobState::Published] {
        s.set_job_state(done, state, None).unwrap();
    }

    let forgotten = s.forget_hosts(&["here".into()], "here", "here").unwrap();
    assert_eq!(
        forgotten,
        [ForgottenHost {
            name: "gone".into(),
            released: 1,
            lost: vec![(job, 1)],
        }]
    );
    let task = |id| s.task(id).unwrap();
    for id in [ids[0], ids[2]] {
        let task = task(id);
        assert_eq!(
            (task.state, task.host, task.attempts),
            (TaskState::Planned, None, 0)
        );
        assert_eq!(s.artifact(id).unwrap(), None);
    }
    assert_eq!(task(ids[1]).state, TaskState::Verified);
    assert_eq!(s.artifact(ids[1]).unwrap(), Some(artifact("here", ids[1])));
    assert_eq!(s.job(job).unwrap().state, JobState::Open);
    assert_eq!(s.mux_host(job).unwrap().as_deref(), Some("here"));
    assert!(!s.has_remote_mux(job).unwrap());
    assert_eq!(s.file_placement(job).unwrap(), None);
    assert_eq!(task(kept).state, TaskState::Verified);
    assert_eq!(s.artifact(kept).unwrap(), Some(artifact("gone", kept)));
    // The old lease is dead; the next one is a new epoch.
    assert!(s.started(ids[2], running).is_err());
    assert_eq!(s.lease(ids[2], "here").unwrap(), running + 1);
    assert!(
        s.forget_hosts(&["here".into()], "here", "here")
            .unwrap()
            .is_empty()
    );
}

#[test]
fn results_kept_by_a_renamed_coordinator_are_not_made_again() {
    let (_d, mut s) = store();
    for name in ["old", "new"] {
        s.ensure_host(&HostRow {
            name: name.into(),
            slots: 1,
            ..Default::default()
        })
        .unwrap();
    }
    let t = s.add_title("T", "q", None).unwrap();
    let job = s.add_job(t, &spec("/o/x.mkv"), "i", "v").unwrap().id();
    s.ensure_tasks(job, &[encode(0)]).unwrap();
    let id = s.tasks(job).unwrap()[0].id;
    s.choose_mux_host(job, "old", "old").unwrap();
    let epoch = s.lease(id, "old").unwrap();
    s.started(id, epoch).unwrap();
    let kept = Artifact {
        host: "old".into(),
        path: "/scratch/0.mkv".into(),
        size: 1,
        xxh3: "ab".into(),
    };
    s.return_verified(id, epoch, Some(&kept)).unwrap();
    let forgotten = s.forget_hosts(&["new".into()], "new", "new").unwrap();
    assert_eq!(forgotten.len(), 1);
    assert!(forgotten[0].lost.is_empty());
    assert_eq!(s.task(id).unwrap().state, TaskState::Verified);
    assert_eq!(s.artifact(id).unwrap(), Some(kept));
    assert_eq!(s.mux_host(job).unwrap().as_deref(), Some("new"));
}

#[test]
fn hosts_toml_gives_the_normal_values_and_a_live_change_stays_on_top() {
    let (_d, mut s) = store();
    let file = |slots, min_free_mib| HostRow {
        name: "west".into(),
        slots,
        min_free_mib,
        ..Default::default()
    };
    let west = |s: &Store| s.hosts().unwrap().remove(0);
    let edit = |host: &str, setting, value: Option<&str>| HostEdit {
        host: host.into(),
        setting,
        value: value.map(Into::into),
        until_ms: None,
    };
    let reset = |host: &str| HostSetting::IN_FILE.map(|setting| edit(host, setting, None));
    let slots = |n: &str| [edit("west", HostSetting::Slots, Some(n))];
    s.ensure_host(&file(4, 100)).unwrap();
    assert_eq!((west(&s).slots, west(&s).normal_slots), (4, None));
    // An edit of hosts.toml counts at the next start.
    s.ensure_host(&file(3, 200)).unwrap();
    assert_eq!((west(&s).slots, west(&s).min_free_mib), (3, 200));
    s.change_hosts(&slots("1")).unwrap();
    assert_eq!((west(&s).slots, west(&s).normal_slots), (1, Some(3)));
    // A live change stays while the file changes underneath it.
    s.ensure_host(&file(5, 200)).unwrap();
    assert_eq!((west(&s).slots, west(&s).normal_slots), (1, Some(5)));
    s.change_hosts(&reset("west")).unwrap();
    assert_eq!((west(&s).slots, west(&s).normal_slots), (5, None));
    // Going back to the file's value by hand ends the live change too.
    s.change_hosts(&slots("2")).unwrap();
    s.change_hosts(&slots("5")).unwrap();
    s.ensure_host(&file(6, 200)).unwrap();
    assert_eq!((west(&s).slots, west(&s).normal_slots), (6, None));
    assert!(s.change_hosts(&reset("east")).is_err());
    // Staging (G27.3): a live change stays across starts, and reset ends it.
    assert_eq!(west(&s).pieces, None);
    s.change_hosts(&[edit("west", HostSetting::Staging, Some("whole"))])
        .unwrap();
    s.ensure_host(&file(6, 200)).unwrap();
    assert_eq!(west(&s).pieces, Some(false));
    s.change_hosts(&reset("west")).unwrap();
    assert_eq!(west(&s).pieces, None);
    // All of a request or none of it.
    let wrong = [
        edit("west", HostSetting::Slots, Some("1")),
        edit("east", HostSetting::Staging, Some("pieces")),
    ];
    assert!(s.change_hosts(&wrong).is_err());
    assert!(s.change_hosts(&slots("33")).is_err());
    assert_eq!(west(&s).slots, 6);
}

#[test]
fn a_change_for_a_while_goes_back_to_the_value_before_it() {
    let (_d, mut s) = store();
    s.ensure_host(&HostRow {
        name: "west".into(),
        slots: 4,
        min_free_mib: 100,
        ..Default::default()
    })
    .unwrap();
    let west = |s: &Store| s.hosts().unwrap().remove(0);
    let edit = |setting, value: &str, until_ms| HostEdit {
        host: "west".into(),
        setting,
        value: Some(value.into()),
        until_ms,
    };
    s.change_hosts(&[
        edit(HostSetting::Slots, "3", None),
        edit(HostSetting::Cores, "-2", Some(500)),
        edit(HostSetting::Paused, "7", Some(900)),
    ])
    .unwrap();
    s.change_hosts(&[edit(HostSetting::Slots, "2", Some(500))])
        .unwrap();
    // The second one still goes back to 3.
    s.change_hosts(&[edit(HostSetting::Slots, "1", Some(600))])
        .unwrap();
    let now = west(&s);
    assert_eq!((now.slots, now.normal_slots), (1, Some(4)));
    assert_eq!((now.cores.as_deref(), now.paused_ms), (Some("-2"), Some(7)));
    assert_eq!(
        now.timers.into_iter().collect::<Vec<_>>(),
        [
            ("cores".to_owned(), 500),
            ("paused".to_owned(), 900),
            ("slots".to_owned(), 600)
        ]
    );
    assert!(s.expired_timers(499).unwrap().is_empty());
    let ended = s.expired_timers(600).unwrap();
    s.change_hosts(&ended).unwrap();
    let now = west(&s);
    assert_eq!((now.slots, now.cores, now.paused_ms), (3, None, Some(7)));
    assert_eq!(now.timers.len(), 1);
    // A change that stays ends the timer.
    s.change_hosts(&[edit(HostSetting::Paused, "8", None)])
        .unwrap();
    assert!(s.expired_timers(i64::MAX).unwrap().is_empty());
    assert_eq!(west(&s).paused_ms, Some(8));
}

#[test]
fn a_ledger_from_before_keeps_its_numbers_as_live_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fleet.db");
    let old = xdis_ledger::open_database(&path, &schema::MIGRATIONS[..7]).unwrap();
    old.execute_batch(
        "INSERT INTO hosts (name, slots, min_free_mib) VALUES ('west', 2, 100), ('east', 4, 100);",
    )
    .unwrap();
    drop(old);
    let mut s = Store::open(&path).unwrap();
    for name in ["west", "east"] {
        s.ensure_host(&HostRow {
            name: name.into(),
            slots: 4,
            min_free_mib: 300,
            ..Default::default()
        })
        .unwrap();
    }
    let hosts = s.hosts().unwrap();
    let (east, west) = (&hosts[0], &hosts[1]);
    assert_eq!((west.slots, west.normal_slots), (2, Some(4)));
    assert_eq!((east.slots, east.normal_slots), (4, None));
    assert_eq!(
        (west.min_free_mib, west.normal_min_free_mib),
        (100, Some(300))
    );
    // East had the file's slots, so it follows the file from now on.
    s.ensure_host(&HostRow {
        name: "east".into(),
        slots: 6,
        min_free_mib: 300,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(s.hosts().unwrap()[0].slots, 6);
}

#[test]
fn a_concern_is_told_once_and_once_when_it_is_over() {
    let (dir, mut s) = store();
    let told = |s: &mut Store, message| s.concern("disk-1", None, message).unwrap();
    assert!(told(&mut s, None).is_none());
    assert_eq!(told(&mut s, Some("full")).unwrap()["kind"], "attention");
    assert!(told(&mut s, Some("fuller")).is_none());
    drop(s);
    let mut s = Store::open(&dir.path().join("fleet.db")).unwrap();
    assert!(told(&mut s, Some("fuller")).is_none());
    let over = told(&mut s, None).unwrap();
    assert_eq!(
        (&over["kind"], &over["message"]),
        (&"attention-over".into(), &"over: fuller".into())
    );
    assert!(told(&mut s, None).is_none());
    assert_eq!(s.events(0, 10).unwrap().len(), 2);
}

#[test]
fn a_report_has_what_was_added_up_and_what_failed() {
    let (_dir, mut s) = store();
    let t = s.add_title("T", "q", None).unwrap();
    let job = s.add_job(t, &spec("/o/x.mkv"), "i", "v").unwrap().id();
    s.ensure_tasks(job, &[encode(0)]).unwrap();
    let copied = |job, ms, amount| Usage {
        job,
        host: "north".into(),
        what: Used::In,
        ms,
        amount,
    };
    s.add_usage(&[copied(job, 5, 100), copied(job, 7, 200), copied(999, 1, 1)])
        .unwrap();
    assert_eq!(s.usage(job).unwrap(), [copied(job, 12, 300)]);
    assert!(s.usage(999).unwrap().is_empty());

    let task = s.tasks(job).unwrap()[0].id;
    let epoch = s.lease(task, "north").unwrap();
    s.started(task, epoch).unwrap();
    s.failed(task, epoch, FailureClass::Transient, "went away")
        .unwrap();
    let failures = s.failures(job).unwrap();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].host.as_deref(), Some("north"));
    assert_eq!(failures[0].message, "went away");

    for value in ["8.0", "8.0", "8.1"] {
        s.host_uses("north", "FFmpeg", value).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let changes = s.host_changes().unwrap();
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[1].before.as_deref(), Some("8.0"));
}

#[test]
fn speeds_come_from_like_chunks_and_enough_copies() {
    let (_dir, mut s) = store();
    let t = s.add_title("T", "q", None).unwrap();
    let first = s.add_job(t, &spec("/o/1.mkv"), "1", "v").unwrap().id();
    let second = s.add_job(t, &spec("/o/2.mkv"), "2", "v").unwrap().id();
    let mut small = spec("/o/3.mkv");
    small.decision.height += 100;
    let third = s.add_job(t, &small, "3", "v").unwrap().id();
    s.ensure_tasks(first, &[encode(0)]).unwrap();
    let task = s.tasks(first).unwrap()[0].id;
    let epoch = s.lease(task, "north").unwrap();
    s.started(task, epoch).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    s.returned(task, epoch, None).unwrap();
    s.verified(task, epoch).unwrap();
    let speed = s.chunk_speed("north", first).unwrap().unwrap();
    assert!(speed > 0.0 && speed <= 2500.0, "{speed}");
    assert_eq!(s.chunk_speed("north", second).unwrap(), Some(speed));
    assert_eq!(s.chunk_speed("north", third).unwrap(), None);
    assert_eq!(s.chunk_speed("south", first).unwrap(), None);

    let copied = |job, ms, amount| Usage {
        job,
        host: "north".into(),
        what: Used::In,
        ms,
        amount,
    };
    s.add_usage(&[copied(first, 1, 1000)]).unwrap();
    assert_eq!(s.copy_rate("north").unwrap(), None);
    s.add_usage(&[copied(second, 2000, 100 << 20)]).unwrap();
    assert_eq!(s.copy_rate("north").unwrap(), Some((50 << 20) as f64));
}

#[test]
fn an_episode_much_larger_than_the_others_is_found() {
    let (_dir, mut s) = store();
    let t = s.add_title("T", "q", None).unwrap();
    let add = |s: &mut Store, n: usize, sizes: [u64; 2]| {
        let output = format!("/o/{n}.mkv");
        let job = s.add_job(t, &spec(&output), &output, &output).unwrap().id();
        s.ensure_tasks(job, &[encode(0), encode(1)]).unwrap();
        for (task, size) in s.tasks(job).unwrap().iter().zip(sizes) {
            let epoch = s.lease(task.id, "main").unwrap();
            s.started(task.id, epoch).unwrap();
            let chunk = Artifact {
                host: "main".into(),
                path: "/s/chunk.mkv".into(),
                size,
                xxh3: "ab".into(),
            };
            s.return_verified(task.id, epoch, Some(&chunk)).unwrap();
        }
        job
    };
    let first = add(&mut s, 1, [100, 100]);
    let big = add(&mut s, 2, [110, 500]);
    assert_eq!(s.oversize(big).unwrap(), None, "one other says little");
    add(&mut s, 3, [90, 120]);
    let over = s.oversize(big).unwrap().unwrap();
    assert!((2.8..3.1).contains(&over.times), "{over:?}");
    assert_eq!(over.chunks.len(), 1);
    assert_eq!(over.chunks[0].0, 1);
    assert_eq!(s.oversize(first).unwrap(), None);
}

#[test]
fn a_moved_ledger_fits_its_new_machine_and_the_old_one_is_closed() {
    let (dir, mut s) = store();
    let backups = Backups::new(&dir.path().join("fleet.db"), None);
    for name in ["old", "new", "west"] {
        s.ensure_host(&HostRow {
            name: name.into(),
            slots: 1,
            ..Default::default()
        })
        .unwrap();
    }
    let title = s.add_title("T", "q", None).unwrap();
    let mine = spec("/o/x.mkv");
    let (identity, key) = (mine.identity("s"), mine.video_key("s"));
    let job = s.add_job(title, &mine, &identity, &key).unwrap().id();
    s.ensure_tasks(job, &[encode(0), encode(1), encode(2)])
        .unwrap();
    s.choose_mux_host(job, "old", "old").unwrap();
    let ids: Vec<_> = s.tasks(job).unwrap().iter().map(|task| task.id).collect();
    for &id in &ids[..2] {
        let epoch = s.lease(id, "west").unwrap();
        s.started(id, epoch).unwrap();
        let artifact = Artifact {
            host: "old".into(),
            path: format!("/old/{id}.mkv").into(),
            size: 1,
            xxh3: "ab".into(),
        };
        s.return_verified(id, epoch, Some(&artifact)).unwrap();
    }
    let running = s.lease(ids[2], "west").unwrap();
    s.started(ids[2], running).unwrap();

    // Only the first result came along.
    let mut there = mine.source_id;
    there.dev += 1;
    let again = s
        .arrive(&Arrival {
            token: "t",
            from: "old",
            here: "new",
            sources: &std::collections::BTreeMap::from([(job, there)]),
            results: &std::collections::BTreeMap::from([(ids[0], "/new/0.mkv".into())]),
            salt: "s",
        })
        .unwrap();
    assert_eq!(again, 1);
    let row = s.job(job).unwrap();
    assert_eq!(row.spec.source_id, there);
    assert_eq!(row.identity, row.spec.identity("s"));
    assert_ne!(row.identity, identity);
    assert_eq!(s.mux_host(job).unwrap().as_deref(), Some("new"));
    let artifact = s.artifact(ids[0]).unwrap().unwrap();
    assert_eq!(
        (artifact.host.as_str(), artifact.path),
        ("new", "/new/0.mkv".into())
    );
    let states = s.tasks(job).unwrap();
    let states: Vec<_> = states.iter().map(|task| task.state).collect();
    // The chunk that runs elsewhere keeps its lease.
    assert_eq!(
        states,
        [TaskState::Verified, TaskState::Planned, TaskState::Running]
    );
    assert_eq!(s.task(ids[2]).unwrap().epoch, running);
    assert!(!s.moved().unwrap().unwrap().away);

    s.leave("west", "u", "[]").unwrap();
    drop(s);
    let path = dir.path().join("fleet.db");
    let error = Store::open(&path).err().unwrap().to_string();
    assert!(error.contains("moved to west"), "{error}");
    Store::open_moved(backups, &path).unwrap().stay().unwrap();
    Store::open(&path).unwrap();
}

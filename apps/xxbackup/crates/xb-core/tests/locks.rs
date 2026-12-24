//! RET-8: who may use a repository at the same time.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};
use xb_core::job::{ErrorKind, Result};
use xb_core::lock::{Holder, Lease, Mode, Timing, unlock};
use xb_store::{Backend, LocalStore};

const REPO: &str = "0123456789abcdef0123456789abcdef";

fn store(dir: &Path) -> Arc<dyn Backend> {
    Arc::new(LocalStore::open(dir).unwrap())
}

fn take(store: &Arc<dyn Backend>, host: &str, mode: Mode) -> Result<Lease> {
    Lease::acquire(
        Arc::clone(store),
        REPO,
        host,
        mode,
        Duration::ZERO,
        &mut || Ok(()),
    )
}

/// Make every record older, as if no time but the storage's had passed.
fn age(dir: &Path, by: Duration) {
    for entry in fs::read_dir(dir.join("locks")).unwrap() {
        let file = fs::File::open(entry.unwrap().path()).unwrap();
        let time = file.metadata().unwrap().modified().unwrap();
        file.set_modified(time - by).unwrap();
    }
}

#[test]
fn backups_share_and_prune_is_alone() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    let first = take(&store, "a", Mode::Shared).unwrap();
    let second = take(&store, "b", Mode::Shared).unwrap();
    let refused = take(&store, "c", Mode::Exclusive).err().unwrap();
    assert_eq!(refused.kind(), &ErrorKind::Conflict);
    assert!(refused.to_string().contains(" on "), "{refused}");
    drop(first);
    assert!(take(&store, "c", Mode::Exclusive).is_err());
    second.check().unwrap();
    drop(second);
    let alone = take(&store, "c", Mode::Exclusive).unwrap();
    assert!(take(&store, "a", Mode::Shared).is_err());
    assert!(take(&store, "a", Mode::Exclusive).is_err());
    drop(alone);
    take(&store, "a", Mode::Shared).unwrap();
}

#[test]
fn records_match_the_published_schema_fields() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    drop(take(&store, "a", Mode::Exclusive).unwrap());
    let schema: serde_json::Value =
        serde_json::from_str(include_str!("../../../docs/schema/lock.schema.json")).unwrap();
    let keys = store.list("locks/").unwrap();
    assert_eq!(keys.len(), 2);
    let mut states = Vec::new();
    for key in keys {
        let record: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.path().join(key)).unwrap()).unwrap();
        let record = record.as_object().unwrap();
        let mut required: Vec<_> = schema["required"].as_array().unwrap().iter().collect();
        let mut found: Vec<_> = record.keys().map(|key| serde_json::json!(key)).collect();
        required.sort_by_key(|key| key.to_string());
        found.sort_by_key(ToString::to_string);
        assert_eq!(required, found.iter().collect::<Vec<_>>());
        assert_eq!(record["mode"], "exclusive");
        states.push(record["state"].as_str().unwrap().to_owned());
    }
    states.sort();
    assert_eq!(states, ["held", "released"]);
}

#[test]
fn exclusive_never_overlaps_anything_under_contention() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    // Writers count in units of 1000.
    let inside = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for worker in 0..6 {
            let (store, inside, done) = (&store, &inside, &done);
            scope.spawn(move || {
                let (mode, weight) = if worker % 3 == 0 {
                    (Mode::Exclusive, 1000)
                } else {
                    (Mode::Shared, 1)
                };
                for _ in 0..3 {
                    let lease = Lease::acquire(
                        Arc::clone(store),
                        REPO,
                        &format!("host-{worker}"),
                        mode,
                        Duration::from_secs(60),
                        &mut || Ok(()),
                    )
                    .unwrap();
                    let before = inside.fetch_add(weight, Ordering::SeqCst);
                    if mode == Mode::Exclusive {
                        assert_eq!(before, 0);
                    } else {
                        assert!(before < 1000);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                    inside.fetch_sub(weight, Ordering::SeqCst);
                    drop(lease);
                    done.fetch_add(1, Ordering::SeqCst);
                }
            });
        }
    });
    assert_eq!(done.load(Ordering::SeqCst), 18);
}

#[test]
fn a_lease_from_another_host_goes_stale_by_the_storage_clock() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    // The other host dies without a word.
    std::mem::forget(take(&store, "elsewhere", Mode::Exclusive).unwrap());
    age(dir.path(), Duration::from_secs(29 * 60));
    assert!(take(&store, "a", Mode::Shared).is_err());
    assert!(unlock(&*store, REPO, "a", false).unwrap().is_empty());
    age(dir.path(), Duration::from_secs(2 * 60));
    take(&store, "a", Mode::Shared).unwrap();
    let ended = unlock(&*store, REPO, "a", false).unwrap();
    let [
        Holder {
            host, stale: true, ..
        },
    ] = ended.as_slice()
    else {
        panic!("{ended:?}");
    };
    assert_eq!(host, "elsewhere");
    assert!(unlock(&*store, REPO, "a", true).unwrap().is_empty());
}

#[test]
fn unlock_ends_leases_of_dead_processes_and_with_all_every_lease() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let dead = child.id();
    child.wait().unwrap();
    let live = take(&store, "here", Mode::Shared).unwrap();
    let record = |host: &str, id: &str| {
        let text = format!(
            "{{\"format\":1,\"repo_id\":\"{REPO}\",\"lock_id\":\"{id}\",\"lease_id\":\"{id}\",\
             \"host\":\"{host}\",\"pid\":{dead},\"time\":\"2026-12-24T00:00:00Z\",\
             \"mode\":\"exclusive\",\"state\":\"held\"}}"
        );
        fs::write(dir.path().join(format!("locks/{id}.json")), text).unwrap();
    };
    record("here", &"a".repeat(32));
    record("there", &"b".repeat(32));
    let ended = unlock(&*store, REPO, "here", false).unwrap();
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0].host, "here");
    assert_eq!(unlock(&*store, REPO, "here", true).unwrap().len(), 2);
    drop(live);
    take(&store, "here", Mode::Exclusive).unwrap();
}

#[test]
fn refreshing_keeps_a_lease_alive_and_a_gap_ends_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    let timing = Timing {
        refresh: Duration::from_millis(100),
        stale: Duration::from_secs(5),
    };
    let lease = Lease::acquire_with(
        Arc::clone(&store),
        REPO,
        "a",
        Mode::Shared,
        Duration::ZERO,
        timing,
        &mut || Ok(()),
    )
    .unwrap();
    let start = SystemTime::now();
    while store.list("locks/").unwrap().len() < 4 {
        assert!(start.elapsed().unwrap() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(20));
    }
    lease.check().unwrap();
    drop(lease);

    // A computer that slept writes its next record far too late.
    let sleepy = Timing {
        refresh: Duration::from_secs(3600),
        stale: Duration::from_millis(200),
    };
    let lease = Lease::acquire_with(
        store,
        REPO,
        "a",
        Mode::Shared,
        Duration::ZERO,
        sleepy,
        &mut || Ok(()),
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(lease.check().is_err());
    assert!(lease.check().is_err());
}

#[test]
fn a_damaged_recent_record_stops_everyone() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    fs::create_dir(dir.path().join("locks")).unwrap();
    fs::write(
        dir.path().join(format!("locks/{}.json", "c".repeat(32))),
        "{",
    )
    .unwrap();
    let error = take(&store, "a", Mode::Exclusive).err().unwrap();
    assert!(error.to_string().contains("damaged"), "{error}");
}

#[test]
fn waiting_for_a_lock_can_be_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    let _lease = take(&store, "a", Mode::Exclusive).unwrap();
    let mut calls = 0;
    let result = Lease::acquire(
        store,
        REPO,
        "b",
        Mode::Shared,
        Duration::from_secs(600),
        &mut || {
            calls += 1;
            if calls > 3 {
                return Err(xb_core::job::Error::new(ErrorKind::Cancelled, "stop"));
            }
            Ok(())
        },
    );
    assert!(result.err().unwrap().is_cancelled());
}

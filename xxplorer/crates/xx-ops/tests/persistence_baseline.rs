//! WIN-R02. Recover a copy planned by the pre-port Linux journal writer.
#![cfg(target_os = "linux")]

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde_json::Value;
use xx_ops::{Job, JobProgress, Transfer, pending_jobs};

const INCOMING: &[u8] = b"incoming report";
const EXISTING: &[u8] = b"existing report";

struct CopyFixture {
    _temp: tempfile::TempDir,
    sources: [PathBuf; 2],
    destination: PathBuf,
    journals: PathBuf,
}

impl CopyFixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let destination = temp.path().join("destination");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&destination).unwrap();
        let sources = [source.join(report()), source.join("skip.txt")];
        for (path, content) in [(&sources[0], INCOMING), (&sources[1], b"do not copy")] {
            fs::write(path, content).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
        }
        fs::write(destination.join(report()), EXISTING).unwrap();
        let journals = temp.path().join("jobs");
        Self {
            _temp: temp,
            sources,
            destination,
            journals,
        }
    }

    fn plan(&self) -> Job {
        Job::create(
            &self.journals,
            &self.sources,
            &self.destination,
            Transfer::Copy,
            |_| Ok(()),
        )
        .unwrap()
    }
}

fn report() -> &'static OsStr {
    OsStr::from_bytes(b"report-\xff.txt")
}

fn keep_both_name() -> &'static OsStr {
    OsStr::from_bytes(b"report-\xff (2).txt")
}

fn golden_capture() -> &'static [u8] {
    static CAPTURE: OnceLock<Vec<u8>> = OnceLock::new();
    CAPTURE.get_or_init(|| {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/linux-v1/pending-copy.jsonl");
        if std::env::var("XXPLORER_BLESS_LINUX_PERSISTENCE").as_deref() == Ok("1") {
            let sandbox = CopyFixture::new();
            let mut job = sandbox.plan();
            assert_eq!(job.keep_both(0).unwrap(), keep_both_name());
            job.skip(1).unwrap();
            fs::create_dir_all(fixture.parent().unwrap()).unwrap();
            fs::copy(job.path(), &fixture).unwrap();
        }
        fs::read(fixture).unwrap()
    })
}

#[test]
fn linux_journal_opens_old_records_and_truncates_a_torn_tail() {
    let capture = golden_capture();
    let tmp = tempfile::tempdir().unwrap();
    let journal = tmp.path().join("old.jsonl");
    fs::write(&journal, [capture, b"{\"record\":\"name\""].concat()).unwrap();
    let job = Job::open(&journal).unwrap();
    assert_eq!(job.operation(), Transfer::Copy);
    assert_eq!(job.item_count(), 2);
    drop(job);
    assert_eq!(fs::read(&journal).unwrap(), capture);
    let jobs = pending_jobs(tmp.path());
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].journal, journal);
    assert_eq!(jobs[0].items, 2);
    assert!(jobs[0].destination.ends_with("destination"));
}

#[test]
fn linux_journal_resumes_with_the_recorded_keep_both_and_skip() {
    let capture = golden_capture();
    let sandbox = CopyFixture::new();
    let current = sandbox.plan();
    let current_bytes = fs::read(current.path()).unwrap();
    let live: Value =
        serde_json::from_slice(current_bytes.split(|&b| b == b'\n').next().unwrap()).unwrap();
    let (old_plan, decisions) = capture.split_at(capture.iter().position(|&b| b == b'\n').unwrap());
    let mut old: Value = serde_json::from_slice(old_plan).unwrap();
    let plan = &mut old["plan"];
    let live = &live["plan"];
    // The real captured inode identities and paths belonged to a deleted fixture tree.
    // Replace just those host-specific fields for I/O, not the version, names or records.
    plan["target"] = live["target"].clone();
    let items = plan["items"].as_array_mut().unwrap();
    assert_eq!(items.len(), sandbox.sources.len());
    for (item, now) in items.iter_mut().zip(live["items"].as_array().unwrap()) {
        assert_eq!(item["name"], now["name"]);
        item["source"] = now["source"].clone();
        for field in ["kind", "len", "mode"] {
            assert_eq!(item["original"][field], now["original"][field]);
        }
        for field in ["inode", "changed", "modified"] {
            item["original"][field] = now["original"][field].clone();
        }
    }
    let journal = current.path().to_owned();
    drop(current);
    fs::write(
        &journal,
        [serde_json::to_vec(&old).unwrap(), decisions.to_vec()].concat(),
    )
    .unwrap();

    let mut reopened = Job::open(&journal).unwrap();
    let mut resolved_before_copy = None;
    let outcome = reopened
        .run(|event| {
            if let JobProgress::Started { resolved, .. } = event {
                resolved_before_copy = Some(resolved);
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(resolved_before_copy, Some(1));
    assert_eq!((outcome.completed, outcome.skipped), (1, 1));
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(
        fs::read(sandbox.destination.join(report())).unwrap(),
        EXISTING
    );
    assert_eq!(
        fs::read(sandbox.destination.join(keep_both_name())).unwrap(),
        INCOMING
    );
    assert_eq!(fs::read(&sandbox.sources[0]).unwrap(), INCOMING);
    assert!(!sandbox.destination.join("skip.txt").exists());
    drop(reopened);
    assert!(pending_jobs(&sandbox.journals).is_empty());
}

//! The small JSON objects: the configuration, commits, lists of what may be deleted, and locks. The
//! first byte chooses one.
#![no_main]

use common::{BASE, Memory, repository};
use libfuzzer_sys::fuzz_target;
use std::sync::Arc;
use std::time::Duration;
use xb_core::job::Silent;
use xb_core::ledger::Ledger;
use xb_core::lock::{Lease, Mode, unlock};
use xb_core::repository::Repository;
use xb_core::snapshots;
use xb_store::Backend;

mod common;

fuzz_target!(|bytes: &[u8]| {
    let _threads = common::ThreadsEnd::new();
    let Some((which, bytes)) = bytes.split_first() else {
        return;
    };
    let mut objects = BASE.objects.clone();
    let id = BASE.snapshot.snapshot_id.clone();
    let mut put = |key: String| drop(objects.insert(key, bytes.into()));
    match which % 4 {
        0 => {
            put("config.json".into());
            let memory = Memory(objects.into());
            let _ = Repository::open(Arc::new(memory) as Arc<dyn Backend>);
        }
        1 => {
            put(format!("snapshots/{}/snapshot.json", id.as_str()));
            let (_, repo) = repository(objects);
            if let Ok(Some(snapshot)) = repo.snapshot(&id) {
                let _ = repo.read_manifest(&snapshot, |_| Ok(()));
                let _ = repo.restore_kit(&snapshot);
            }
            let _ = snapshots::list(&repo, None);
            let _ = xb_core::check::check(&repo, None, &mut Silent);
        }
        2 => {
            let name = "00000000000000000000000000000001";
            put(format!("pending-deletes/{name}.json"));
            let (_, repo) = repository(objects);
            if let Ok(ledger) = Ledger::read(&repo, name) {
                ledger.due();
                ledger.snapshots(&repo);
            }
            let _ = snapshots::list(&repo, None);
        }
        _ => {
            put("locks/00000000000000000000000000000001.json".into());
            let (_, repo) = repository(objects);
            let repo_id = &repo.config().repo_id;
            let _ = Lease::acquire(
                Arc::clone(repo.store()),
                repo_id,
                "host",
                Mode::Exclusive,
                Duration::ZERO,
                &mut || Ok(()),
            );
            let _ = unlock(&**repo.store(), repo_id, "host", true);
        }
    }
});

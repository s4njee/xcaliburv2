//! Windows' own index (WIN-Q02) against a walk. It has to run, and to cover the home folder.
#![cfg(windows)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use xx_core::config::SearchIndex;
use xx_search::index::{Backend, Indexes, Plan, plan, search_index};
use xx_search::{Hit, Options, Query};

fn hide(path: &Path) {
    let status = std::process::Command::new("attrib")
        .arg("+h")
        .arg(path)
        .status();
    assert!(status.unwrap().success());
}

#[test]
#[ignore = "writes in the home folder and needs Windows Search"]
fn the_index_finds_what_a_walk_does() {
    let home = PathBuf::from(std::env::var_os("USERPROFILE").unwrap());
    let folder = tempfile::Builder::new()
        .prefix("xx index's ")
        .tempdir_in(&home)
        .unwrap();
    let root = folder.path();
    for dir in ["Sub [1]", "hidden", ".dots"] {
        std::fs::create_dir(root.join(dir)).unwrap();
    }
    for (name, text) in [
        ("My Zebra.txt", "quagga"),
        ("Sub [1]/striped_zebra 100%.TXT", "a quaggalike animal"),
        ("Sub [1]/stripedXzebra 100.rs", "fn main() {}"),
        ("hidden/zebra hidden.txt", "quagga"),
        ("hidden.zebra.txt", "quagga"),
        (".dots/zebra dots.txt", "quagga"),
        ("Zürich zebra.txt", ""),
        ("large.txt", &"zebra ".repeat(1000)),
    ] {
        std::fs::write(root.join(name), text).unwrap();
    }
    hide(&root.join("hidden"));
    hide(&root.join("hidden.zebra.txt"));

    let run = |setting, text: &str| {
        let query = Query::parse(text, &xx_search::now()).unwrap();
        let (options, never) = (Options::default(), AtomicBool::new(false));
        let found = Mutex::new(BTreeSet::new());
        let sink = |hits: Vec<Hit>| {
            let mut found = found.lock().unwrap();
            for hit in hits {
                assert!(found.insert(hit.path.clone()), "{:?} twice", hit.path);
            }
        };
        let used = match plan(setting, root, &query, &options, &Indexes::detect()) {
            Plan::Index(run) => {
                assert_eq!(run.backend, Backend::Windows);
                search_index(&run, root, &query, &options, &never, &sink).unwrap();
                Ok(run.note)
            }
            Plan::Walk { why } => {
                xx_search::search(root, &query, &options, &never, &sink).unwrap();
                Err(why)
            }
        };
        (used, found.into_inner().unwrap())
    };
    let start = Instant::now();
    for text in [
        "zebra",
        "ZEBRA",
        "ebra",
        "striped_",
        "100%",
        "zür",
        "*.txt",
        "striped?zebra*",
        "ext:txt,rs",
        "zebra -striped",
        "kind:folder sub",
        "zebra modified:today",
        "size:>5kb",
        "size:<10 ext:txt",
        "in:\"sub [1]\" zebra",
        "content:quagga",
    ] {
        let (walked, wanted) = run(SearchIndex::Walk, text);
        assert!(walked.is_err() && !wanted.is_empty(), "{text}");
        // The index reads new files in a moment.
        loop {
            let asked = Instant::now();
            let (used, found) = run(SearchIndex::Windows, text);
            let note = used.unwrap_or_else(|why| panic!("{text}: {why:?}"));
            if found == wanted {
                println!("{text}: {} in {:?} {note:?}", found.len(), asked.elapsed());
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(240),
                "{text}: {found:#?}, not {wanted:#?} {note:?}"
            );
            std::thread::sleep(Duration::from_secs(1));
        }
    }
    // Windows doesn't index its own folder.
    let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    let query = Query::parse("zebra", &xx_search::now()).unwrap();
    let chosen = SearchIndex::Windows;
    let outside = plan(
        chosen,
        &system,
        &query,
        &Options::default(),
        &Indexes::detect(),
    );
    let why = "Windows Search doesn't index this folder".to_owned();
    assert_eq!(outside, Plan::Walk { why: Some(why) });
}

//! The walker against a real folder tree.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

use xx_search::{Hit, Options, Query, search};

fn tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for folder in ["docs/2026", "photos", ".config", "project/target"] {
        fs::create_dir_all(root.join(folder)).unwrap();
    }
    fs::write(root.join("docs/Q3 report.pdf"), b"%PDF fake").unwrap();
    fs::write(
        root.join("docs/2026/invoice.txt"),
        b"Invoice\nTotal due: 120 EUR\n",
    )
    .unwrap();
    fs::write(root.join("docs/notes.md"), b"# notes\nnothing here\n").unwrap();
    fs::write(root.join("photos/IMG_0001.JPG"), vec![0xffu8; 4000]).unwrap();
    fs::write(root.join("photos/IMG_0002.jpg"), vec![0xffu8; 10]).unwrap();
    fs::write(root.join(".config/report.conf"), b"report").unwrap();
    fs::write(root.join("project/.gitignore"), b"target/\n").unwrap();
    fs::write(root.join("project/target/report.o"), b"\0\0total due\0").unwrap();
    fs::write(
        root.join("project/main.rs"),
        b"fn main() { /* total due */ }",
    )
    .unwrap();
    std::os::unix::fs::symlink("docs", root.join("docs-link")).unwrap();
    dir
}

fn run(root: &Path, query: &str, options: &Options) -> BTreeSet<String> {
    let query = Query::parse(query, &xx_search::now()).unwrap();
    let hits = Mutex::new(Vec::<Hit>::new());
    let stats = search(root, &query, options, &AtomicBool::new(false), &|batch| {
        hits.lock().unwrap().extend(batch)
    })
    .unwrap();
    let hits = hits.into_inner().unwrap();
    assert_eq!(stats.matched as usize, hits.len());
    let names: BTreeSet<String> = hits
        .iter()
        .map(|hit| {
            hit.path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(names.len(), hits.len(), "no hit twice");
    names
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

#[test]
fn names_search_every_level_and_skip_hidden_by_default() {
    let dir = tree();
    let options = Options::default();
    assert_eq!(
        run(dir.path(), "report", &options),
        set(&["docs/Q3 report.pdf", "project/target/report.o"])
    );
    let hidden = Options {
        hidden: true,
        ..Options::default()
    };
    assert!(run(dir.path(), "report", &hidden).contains(".config/report.conf"));
}

#[test]
fn gitignore_is_a_toggle() {
    let dir = tree();
    let ignoring = Options {
        gitignore: true,
        ..Options::default()
    };
    assert_eq!(
        run(dir.path(), "report", &ignoring),
        set(&["docs/Q3 report.pdf"])
    );
}

#[test]
fn filters_combine() {
    let dir = tree();
    let options = Options::default();
    assert_eq!(
        run(dir.path(), "kind:image size:>1KB", &options),
        set(&["photos/IMG_0001.JPG"])
    );
    assert_eq!(
        run(dir.path(), "kind:folder", &options),
        set(&["docs", "docs/2026", "photos", "project", "project/target"])
    );
    assert_eq!(
        run(dir.path(), "ext:jpg -size:tiny", &options),
        set(&[]),
        "both images are under 16 KB"
    );
    assert_eq!(
        run(dir.path(), "path:2026", &options),
        set(&["docs/2026", "docs/2026/invoice.txt"])
    );
    // A link is found as itself and never followed.
    assert_eq!(run(dir.path(), "kind:link", &options), set(&["docs-link"]));
}

#[test]
fn content_is_case_insensitive_text_only() {
    let dir = tree();
    let options = Options::default();
    assert_eq!(
        run(dir.path(), "content:\"TOTAL DUE\"", &options),
        set(&["docs/2026/invoice.txt", "project/main.rs"]),
        "the binary .o with a NUL is skipped"
    );
    assert_eq!(
        run(dir.path(), "ext:md -content:total", &options),
        set(&["docs/notes.md"])
    );
    let small = Options {
        content_limit: 10,
        ..Options::default()
    };
    assert!(
        run(dir.path(), "content:total", &small).is_empty(),
        "files over the limit aren't read"
    );
}

#[test]
fn tags_come_from_the_xattr() {
    let dir = tree();
    let file = dir.path().join("docs/notes.md");
    if xx_core::tags::write(&file, &["Invoice".into(), "2026".into()]).is_err() {
        return; // A filesystem without user xattrs.
    }
    assert_eq!(
        run(dir.path(), "tag:invoice", &Options::default()),
        set(&["docs/notes.md"])
    );
}

#[test]
fn cancelling_stops_early_and_batches_arrive_in_pieces() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..500 {
        fs::write(dir.path().join(format!("f{i:03}.txt")), b"x").unwrap();
    }
    let query = Query::parse("ext:txt", &xx_search::now()).unwrap();
    let options = Options {
        threads: 1,
        batch: 50,
        ..Options::default()
    };
    let batches = Mutex::new(Vec::new());
    let stats = search(
        dir.path(),
        &query,
        &options,
        &AtomicBool::new(false),
        &|batch| batches.lock().unwrap().push(batch.len()),
    )
    .unwrap();
    let batches = batches.into_inner().unwrap();
    assert_eq!(stats.matched, 500);
    assert_eq!(batches.iter().sum::<usize>(), 500);
    assert!(batches.len() >= 10, "{batches:?}");

    let cancel = AtomicBool::new(true);
    let stats = search(dir.path(), &query, &options, &cancel, &|_| {}).unwrap();
    assert!(stats.cancelled);
    assert_eq!(stats.matched, 0);
}

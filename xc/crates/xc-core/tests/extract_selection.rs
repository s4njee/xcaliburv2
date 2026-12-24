use std::fs::{self, File};
use std::path::Path;
use xc_core::browse::EntryId;
use xc_core::job::{Engine, Extract, ExtractSelected, MemberSelector, Outcome, Request};
use xc_core::questions::OnConflict;

fn tar(path: &Path) {
    let mut archive = tar::Builder::new(File::create(path).unwrap());
    for (path, bytes) in [
        ("docs/deep/a.txt", b"first".as_slice()),
        ("docs/deep/b.txt", b"second".as_slice()),
        ("images/top.jpg", b"image".as_slice()),
        ("copy-source", b"link data".as_slice()),
        ("repeat", b"old".as_slice()),
        ("repeat", b"new".as_slice()),
    ] {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        archive.append_data(&mut header, path, bytes).unwrap();
    }
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Link);
    header.set_size(0);
    header.set_mode(0o644);
    archive
        .append_link(&mut header, "docs/copy", "copy-source")
        .unwrap();
    archive.finish().unwrap();
}

fn request(archive: &Path, destination: &Path, selection: Vec<MemberSelector>) -> ExtractSelected {
    ExtractSelected {
        extract: Extract {
            archive: archive.into(),
            destination: destination.into(),
            conflicts: OnConflict::Fail,
            strip_components: 0,
            members: Vec::new(),
            keep_going: false,
            limits: Default::default(),
        },
        selection,
        re_root: false,
        flatten: false,
        special_permissions: Default::default(),
        matching: Default::default(),
    }
}

#[test]
fn selects_by_exact_path_subtree_glob_and_id() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("data.tar");
    tar(&source);
    let engine = Engine::new();
    let fixture = [
        (
            "one",
            vec![MemberSelector::Path("docs/deep/a.txt".into())],
            vec!["docs/deep/a.txt"],
        ),
        (
            "tree",
            vec![MemberSelector::Tree("docs/deep".into())],
            vec!["docs/deep/a.txt", "docs/deep/b.txt"],
        ),
        (
            "glob",
            vec![
                MemberSelector::Glob("**/*.txt".into()),
                MemberSelector::Id(EntryId(5)),
            ],
            vec!["docs/deep/a.txt", "docs/deep/b.txt", "repeat"],
        ),
    ];
    for (dir, selectors, expected) in fixture {
        let destination = temp.path().join(dir);
        let result = engine.run(Request::ExtractSelected(request(
            &source,
            &destination,
            selectors,
        )));
        assert!(
            matches!(result.into_outcome().unwrap(), Outcome::Extracted { entries } if entries == expected.len() as u64)
        );
        let mut paths = Vec::new();
        let mut dirs = vec![destination.clone()];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_dir() {
                    dirs.push(entry.path());
                } else {
                    paths.push(entry.path().strip_prefix(&destination).unwrap().to_owned());
                }
            }
        }
        paths.sort();
        assert_eq!(
            paths,
            expected
                .into_iter()
                .map(std::path::PathBuf::from)
                .collect::<Vec<_>>()
        );
        if dir == "glob" {
            assert_eq!(fs::read(destination.join("repeat")).unwrap(), b"new");
        }
    }
}

#[test]
fn re_roots_and_copies_an_unselected_hardlink_target() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("data.tar");
    tar(&source);
    let destination = temp.path().join("out");
    let mut request = request(
        &source,
        &destination,
        vec![
            MemberSelector::Tree("docs/deep".into()),
            MemberSelector::Path("docs/copy".into()),
            MemberSelector::Tree("docs/deep".into()),
            MemberSelector::Glob("docs/**".into()),
        ],
    );
    request.re_root = true;
    Engine::new()
        .run(Request::ExtractSelected(request))
        .into_outcome()
        .unwrap();
    assert_eq!(fs::read(destination.join("deep/a.txt")).unwrap(), b"first");
    assert_eq!(fs::read(destination.join("copy")).unwrap(), b"link data");
    assert!(!destination.join("docs").exists());
    assert!(!destination.join("copy-source").exists());
}

#[test]
fn unmatched_selector_fails_before_creating_the_destination() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("data.tar");
    tar(&source);
    let destination = temp.path().join("out");
    let result = Engine::new().run(Request::ExtractSelected(request(
        &source,
        &destination,
        vec![MemberSelector::Glob("**/*.log".into())],
    )));
    assert!(!destination.exists());
    assert_eq!(
        result.error.unwrap().kind,
        xc_core::ErrorKind::InvalidRequest
    );
}

#[test]
fn flattens_folders_and_treats_equal_names_as_conflicts() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("data.tar");
    let mut archive = tar::Builder::new(fs::File::create(&source).unwrap());
    let mut add = |path: &str, data: &str| {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(data.len() as u64);
        archive
            .append_data(&mut header, path, data.as_bytes())
            .unwrap();
    };
    add("a/deep/one", "first");
    add("b/two", "2");
    add("b/one", "second");
    let mut header = tar::Header::new_gnu();
    header.set_size(0);
    header.set_mode(0o644);
    header.set_entry_type(tar::EntryType::Link);
    archive
        .append_link(&mut header, "c/linked", "a/deep/one")
        .unwrap();
    header.set_mode(0o755);
    header.set_entry_type(tar::EntryType::Directory);
    archive
        .append_data(&mut header, "empty/", &b""[..])
        .unwrap();
    archive.finish().unwrap();

    let flat = |name: &str, conflicts| {
        let everything = vec![MemberSelector::Glob("**".into())];
        let mut request = request(&source, &temp.path().join(name), everything);
        request.flatten = true;
        request.extract.conflicts = conflicts;
        Request::ExtractSelected(request)
    };
    let engine = Engine::new();
    let both = engine.run(flat("both", OnConflict::KeepBoth));
    assert!(matches!(
        both.into_outcome().unwrap(),
        Outcome::Extracted { entries: 4 }
    ));
    let read = |name: &str| fs::read_to_string(temp.path().join(name)).unwrap();
    assert_eq!(fs::read_dir(temp.path().join("both")).unwrap().count(), 4);
    assert_eq!(read("both/one"), "first");
    assert_eq!(read("both/one (1)"), "second");
    assert_eq!(read("both/two"), "2");
    // Not what took the name of the file that it links to.
    assert_eq!(read("both/linked"), "first");
    let replaced = engine.run(flat("replaced", OnConflict::Replace));
    replaced.into_outcome().unwrap();
    assert_eq!(read("replaced/one"), "second");
    assert_eq!(read("replaced/linked"), "first");

    let refused = engine.run(flat("refused", OnConflict::Fail));
    assert_eq!(refused.error.unwrap().kind, xc_core::ErrorKind::Conflict);
    let plan = engine.plan(flat("both", OnConflict::Skip)).unwrap();
    assert_eq!(plan.preview().conflicts.len(), 4);
}

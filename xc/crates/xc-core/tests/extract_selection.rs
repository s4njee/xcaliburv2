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

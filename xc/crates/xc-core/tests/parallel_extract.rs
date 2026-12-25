//! Extraction with several writers does what it does with one (backlog SPD-3).

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use xc_core::job::{Engine, Extract, JobResult, Request, Status};
use xc_core::questions::OnConflict;
use xc_core::resources::{self, Resources};

enum Member<'a> {
    File(String, Vec<u8>),
    Folder(&'a str),
    Link(&'a str, &'a str),
}
use Member::{File, Folder, Link};

fn tar(members: &[Member<'_>]) -> Vec<u8> {
    let mut archive = tar::Builder::new(Vec::new());
    for (n, member) in members.iter().enumerate() {
        let mut header = tar::Header::new_gnu();
        header.set_mtime(1_000_000 + n as u64);
        header.set_mode(if n % 3 == 0 { 0o600 } else { 0o755 });
        header.set_size(0);
        match member {
            File(name, contents) => {
                header.set_size(contents.len() as u64);
                archive
                    .append_data(&mut header, name, &contents[..])
                    .unwrap();
            }
            Folder(name) => {
                header.set_mode(0o555);
                header.set_entry_type(tar::EntryType::Directory);
                archive
                    .append_data(&mut header, name, std::io::empty())
                    .unwrap();
            }
            Link(name, target) => {
                header.set_entry_type(tar::EntryType::Link);
                archive.append_link(&mut header, name, target).unwrap();
            }
        }
    }
    archive.into_inner().unwrap()
}

/// Enough small files to keep every writer busy, in a few folders.
fn crowd(prefix: &str, count: usize) -> Vec<Member<'static>> {
    (0..count)
        .map(|n| {
            let name = format!("{prefix}/{}/{n}", n % 7);
            File(name, format!("{prefix} {n}").repeat(n % 90).into_bytes())
        })
        .collect()
}

fn extract(archive: &[u8], out: &Path, conflicts: OnConflict) -> JobResult {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.tar");
    fs::write(&path, archive).unwrap();
    Engine::new().run(Request::Extract(Extract {
        archive: path,
        destination: out.to_owned(),
        conflicts,
        strip_components: 0,
        members: Vec::new(),
        keep_going: false,
        limits: Default::default(),
    }))
}

/// Names, modes, times of files, contents, and which names are one file.
type Tree = BTreeMap<String, (u32, i64, u64, Vec<u8>)>;

fn tree(root: &Path) -> Tree {
    fn walk(root: &Path, path: &Path, out: &mut Tree) {
        for entry in fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            let meta = path.symlink_metadata().unwrap();
            let name = path.strip_prefix(root).unwrap().display().to_string();
            if meta.is_dir() {
                out.insert(name, (meta.mode(), 0, 0, Vec::new()));
                walk(root, &path, out);
            } else {
                let contents = fs::read(&path).unwrap();
                out.insert(name, (meta.mode(), meta.mtime(), meta.nlink(), contents));
            }
        }
    }
    let mut out = Tree::new();
    walk(root, root, &mut out);
    out
}

// One test, since the number of threads is a setting of the process.
#[test]
fn the_result_is_that_of_one_thread() {
    let mut mixed = crowd("a", 600);
    mixed.push(Folder("empty/"));
    mixed.push(File("a/big".into(), vec![7; 600_000]));
    mixed.extend(crowd("b", 300));
    // To a file that may not be written yet.
    mixed.push(Link("hard", "b/5/299"));
    mixed.push(Link("a/hard", "b/4/298"));
    mixed.extend(crowd("c", 50));

    // The last of each name stays, with each kind of clash right behind the first.
    let mut again = Vec::new();
    for n in 0..200 {
        for round in 0..3 {
            again.push(File(format!("d/{n}"), format!("{n} {round}").into_bytes()));
        }
        again.push(File(format!("case/x{n}"), b"lower".to_vec()));
        again.push(File(format!("case/X{n}"), b"upper".to_vec()));
    }
    again.push(File("e/\u{e9}".into(), b"composed".to_vec()));
    again.push(File("e/e\u{301}".into(), b"decomposed".to_vec()));

    let long = "n".repeat(300);
    let mut fails = crowd("a", 300);
    fails.push(File(long.clone(), b"x".to_vec()));
    fails.extend(crowd("b", 300));
    let mut below = crowd("a", 300);
    below.push(File("f".into(), b"file".to_vec()));
    below.push(File("f/below".into(), b"x".to_vec()));

    for (what, members, policy, status) in [
        ("mixed", &mixed, OnConflict::Fail, Status::Succeeded),
        ("again", &again, OnConflict::Replace, Status::Succeeded),
        ("again", &again, OnConflict::Skip, Status::Succeeded),
        ("again", &again, OnConflict::KeepBoth, Status::Succeeded),
        ("again", &again, OnConflict::Fail, Status::Failed),
        ("fails", &fails, OnConflict::Fail, Status::Failed),
        ("below", &below, OnConflict::Fail, Status::Failed),
    ] {
        let archive = tar(members);
        let mut trees = Vec::new();
        for threads in [1, 8, 8, 8] {
            resources::set(Resources {
                threads: Some(threads),
                ..Default::default()
            });
            let dir = tempfile::tempdir().unwrap();
            let out = dir.path().join("out");
            fs::create_dir(&out).unwrap();
            let result = extract(&archive, &out, policy);
            assert_eq!(result.status, status, "{what}, {threads}: {result:?}");
            if status == Status::Failed {
                assert_eq!(fs::read_dir(&out).unwrap().count(), 0, "{what}");
                let error = result.error.unwrap();
                if what == "fails" {
                    assert_eq!(error.member.as_deref(), Some(Path::new(&long)));
                }
                trees.push((Tree::new(), error.kind));
            } else {
                trees.push((tree(&out), xc_core::ErrorKind::Other));
            }
        }
        for many in &trees[1..] {
            let names = trees[0].0.keys().chain(many.0.keys());
            let differs = names.filter(|name| trees[0].0.get(*name) != many.0.get(*name));
            let differs: Vec<_> = differs
                .map(|name| (name, trees[0].0.get(name), many.0.get(name)))
                .take(3)
                .collect();
            assert!(differs.is_empty(), "{what} with {policy:?}: {differs:?}");
            assert_eq!(many.1, trees[0].1, "{what} with {policy:?}");
        }
    }

    // A folder made read-only by the archive, with files that came before it.
    let mut sealed = crowd("a", 300);
    sealed.push(Folder("a/1/"));
    let dir = tempfile::tempdir().unwrap();
    let result = extract(&tar(&sealed), dir.path(), OnConflict::Fail);
    assert_eq!(result.status, Status::Succeeded, "{result:?}");
    let folder = dir.path().join("a/1").metadata().unwrap();
    assert_eq!(folder.mtime(), 1_000_300);
    assert_eq!(folder.permissions().mode() & 0o777, 0o555);
    fs::set_permissions(dir.path().join("a/1"), fs::Permissions::from_mode(0o700)).unwrap();
}

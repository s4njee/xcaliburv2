use std::cell::RefCell;
use std::ffi::OsString;
use std::fs;
use std::io::{self, ErrorKind, Read};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use xb_format::snapshot::{
    ByteName, Config, Entry, Location, Object, Repository, SnapshotId, SnapshotInfo, Store,
};
use xb_format::{Metadata, PartWriter};
use xb_store::LocalStore;

const TIME: &str = "2026-12-19T00:00:00Z";

fn info() -> SnapshotInfo {
    SnapshotInfo {
        snapshot_id: SnapshotId::new(TIME).unwrap(),
        time: TIME.into(),
        host: "host".into(),
        user: "backup".into(),
        paths: vec![ByteName("/source".into())],
        tags: vec!["test".into()],
        description: String::new(),
        parent: None,
        program: "FMT-4 tests".into(),
        standalone: false,
    }
}

fn stock_check(root: &Path, list: &Path) {
    match Command::new("b3sum")
        .arg("--check")
        .arg(list)
        .current_dir(root)
        .output()
    {
        Ok(out) => assert!(out.status.success(), "{out:?}"),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            eprintln!("b3sum is unavailable. The serialized checksum lines are still checked.");
        }
        Err(error) => panic!("{error}"),
    }
}

#[test]
fn generated_snapshot_lists_verify_with_stock_b3sum() {
    let repo_dir = tempfile::tempdir().unwrap();
    let repo = Repository::init(
        LocalStore::open(repo_dir.path()).unwrap(),
        Config::plain(TIME).unwrap(),
    )
    .unwrap();
    let source = info();
    let dir = repo_dir
        .path()
        .join("snapshots")
        .join(source.snapshot_id.as_str());
    let mut snapshot = repo.begin(source).unwrap();
    let mut pending = None;
    let mut writer = PartWriter::new(16 << 20, |part| {
        pending = Some(part);
        Ok(())
    })
    .unwrap();
    let files = [
        PathBuf::from(".xxb-verify-0"),
        PathBuf::from("line\nbreak"),
        PathBuf::from("back\\slash\rreturn"),
        PathBuf::from(OsString::from_vec(b"raw-\xff".to_vec())),
        PathBuf::from("replacement-\u{fffd}"),
    ];
    let rows: Vec<_> = files
        .iter()
        .map(|path| {
            writer
                .append(path, Metadata::default(), &b"abc"[..])
                .unwrap()
        })
        .collect();
    writer.finish().unwrap();
    let part = snapshot.add_part(pending.unwrap()).unwrap();
    assert!(!repo_dir.path().join(part.index_key().unwrap()).exists());
    let entries: Vec<_> = rows
        .into_iter()
        .zip(&files)
        .map(|(row, path)| {
            Entry::new(
                path.clone(),
                Metadata::default(),
                3,
                row.b3,
                Location::Whole {
                    part: part.id.clone(),
                    member: ByteName(row.member),
                },
                None,
            )
        })
        .collect();
    let restored = tempfile::tempdir_in("/tmp").unwrap();
    for path in &files {
        fs::write(restored.path().join(path), b"abc").unwrap();
    }
    let commit = snapshot.commit_with_restore_kit(entries).unwrap();
    let repo = Repository::open(LocalStore::open(repo_dir.path()).unwrap()).unwrap();
    let mut kit = tar::Archive::new(repo.restore_kit(&commit).unwrap());
    let mut verify = Vec::new();
    let mut names = Vec::new();
    for member in kit.entries().unwrap() {
        let mut member = member.unwrap();
        names.push(member.path().unwrap().into_owned());
        if names.last().unwrap() == Path::new("verify.lst0") {
            member.read_to_end(&mut verify).unwrap();
        }
    }
    assert!(names.is_sorted());
    assert_eq!(names.len(), 8);
    let verify: Vec<_> = verify
        .strip_suffix(b"\0")
        .unwrap()
        .split(|&byte| byte == 0)
        .map(|name| restored.path().join(std::ffi::OsStr::from_bytes(name)))
        .collect();
    assert_eq!(verify.len(), 4);
    fs::create_dir(restored.path().join(".xxb-verify-1")).unwrap();
    for pair in verify.chunks(2) {
        fs::hard_link(&pair[0], &pair[1]).unwrap();
    }
    assert_eq!(commit.stats.bytes, 15);
    assert_eq!(commit.stats.files, 5);
    let hash = "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85";
    assert_eq!(
        fs::read_to_string(dir.join("files.b3")).unwrap(),
        format!(
            "{hash}  .xxb-verify-0\n\\{hash}  back\\\\slash\\rreturn\n\\{hash}  line\\nbreak\n{hash}  .xxb-verify-1/4\n{hash}  .xxb-verify-1/5\n"
        )
    );
    assert_eq!(
        fs::read_to_string(dir.join("parts.b3")).unwrap(),
        format!("{}  {}\n", part.id, part.tar_key().unwrap())
    );
    stock_check(restored.path(), &dir.join("files.b3"));
    stock_check(repo_dir.path(), &dir.join("parts.b3"));
    assert_eq!(repo.snapshots().unwrap(), std::slice::from_ref(&commit));
    let decoded = repo.manifest(&commit).unwrap();
    assert!(decoded.iter().any(|e| e.path.0 == files[3]));
    let mut retry = repo.begin(info()).unwrap();
    retry.reuse_part(part.clone()).unwrap();
    let reused = retry.commit_with_restore_kit(decoded).unwrap();
    assert_eq!(reused.parts, [part]);
}

struct Interrupt<'a> {
    inner: LocalStore,
    writes: &'a RefCell<Vec<String>>,
    fail_commit: bool,
}
impl Store for Interrupt<'_> {
    fn open(&self, key: &str) -> io::Result<Box<dyn Object>> {
        self.inner.open(key)
    }
    fn put_once(&self, key: &str, data: &mut dyn Read) -> io::Result<()> {
        self.writes.borrow_mut().push(key.to_owned());
        if self.fail_commit && key.ends_with("/snapshot.json") {
            return Err(io::Error::other("interrupted before commit"));
        }
        self.inner.put_once(key, data)
    }
    fn snapshot_names(&self) -> io::Result<Vec<String>> {
        self.inner.snapshot_names()
    }
    fn checkpoint_names(&self) -> io::Result<Vec<String>> {
        self.inner.checkpoint_names()
    }
}

#[test]
fn failed_commit_stays_invisible_and_same_snapshot_can_resume() {
    let dir = tempfile::tempdir().unwrap();
    let writes = RefCell::new(Vec::new());
    let open = |fail_commit| Interrupt {
        inner: LocalStore::open(dir.path()).unwrap(),
        writes: &writes,
        fail_commit,
    };
    let repo = Repository::init(open(true), Config::plain(TIME).unwrap()).unwrap();
    assert_eq!(
        &*writes.borrow(),
        &["XXBACKUP-FORMAT.md", "RECOVERY.md", "config.json"]
    );
    let info = info();
    assert!(
        repo.begin(info.clone())
            .unwrap()
            .commit_with_restore_kit(vec![])
            .is_err()
    );
    let expected = [
        "manifest.jsonl.zst",
        "files.b3",
        "parts.b3",
        "restore-kit.tar",
        "snapshot.json",
    ];
    assert!(
        writes.borrow()[3..]
            .iter()
            .zip(expected)
            .all(|(key, suffix)| key.ends_with(suffix))
    );
    assert!(repo.snapshot(&info.snapshot_id).unwrap().is_none());
    assert!(repo.snapshots().unwrap().is_empty());

    let repo = Repository::open(open(false)).unwrap();
    let commit = repo
        .begin(info.clone())
        .unwrap()
        .commit_with_restore_kit(vec![])
        .unwrap();
    assert_eq!(repo.snapshot(&info.snapshot_id).unwrap().unwrap(), commit);
    assert!(repo.manifest(&commit).unwrap().is_empty());
    assert_eq!(
        repo.begin(info).err().unwrap().kind(),
        ErrorKind::AlreadyExists
    );

    // Visible commits and the objects they bind surface corruption as errors.
    let snap = dir
        .path()
        .join("snapshots")
        .join(commit.snapshot_id.as_str());
    fs::write(snap.join("files.b3"), "corrupt").unwrap();
    assert!(repo.manifest(&commit).is_err());
    fs::write(snap.join("snapshot.json"), "corrupt").unwrap();
    assert!(repo.snapshots().is_err());
}

#[test]
fn concurrent_put_once_keeps_one_exact_value() {
    let dir = tempfile::tempdir().unwrap();
    let local = LocalStore::open(dir.path()).unwrap();
    let data = [&b"first"[..], &b"second"[..]];
    let results = std::thread::scope(|scope| {
        let handles = data.map(|mut bytes| {
            let local = &local;
            scope.spawn(move || local.put_once("parts/test", &mut bytes))
        });
        handles.map(|h| h.join().unwrap())
    });
    let winner = results.iter().position(Result::is_ok).unwrap();
    assert_eq!(
        results[1 - winner].as_ref().unwrap_err().kind(),
        ErrorKind::AlreadyExists
    );
    assert_eq!(
        fs::read(dir.path().join("parts/test")).unwrap(),
        data[winner]
    );
}

#[test]
fn a_commit_refuses_entries_that_do_not_fit_their_parts() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Repository::init(
        LocalStore::open(dir.path()).unwrap(),
        Config::plain(TIME).unwrap(),
    )
    .unwrap();
    let mut sealed = Vec::new();
    let mut rows = Vec::new();
    for (name, content) in [("a", b"abc"), ("unused", b"xyz")] {
        let mut writer = PartWriter::new(16 << 20, |part| {
            sealed.push(part);
            Ok(())
        })
        .unwrap();
        let metadata = Metadata::default();
        rows.push(writer.append(name, metadata, &content[..]).unwrap());
        rows.push(writer.append_chunk(&content[..]).unwrap());
        writer.finish().unwrap();
    }
    let ids: Vec<_> = {
        let mut first = repo.begin(info()).unwrap();
        sealed
            .into_iter()
            .map(|part| first.add_part(part).unwrap())
            .collect()
    };
    let entry = |path: &str, size, b3: &str, loc| {
        Entry::new(path.into(), Metadata::default(), size, b3.into(), loc, None)
    };
    let whole = |part: &str, member: &str| Location::Whole {
        part: part.into(),
        member: ByteName(member.into()),
    };
    let chunk = |id: &str| Location::Chunks {
        chunks: vec![id.into()],
    };
    let commit = |entries| {
        let mut snapshot = repo.begin(info()).unwrap();
        for part in &ids {
            snapshot.reference_part(part.clone()).unwrap();
        }
        snapshot.commit_with_restore_kit(entries)
    };
    let (part, b3) = (ids[0].id.as_str(), rows[0].b3.as_str());
    let other = rows[2].b3.as_str();
    for (entries, message) in [
        (vec![entry("a", 3, b3, whole(part, "b"))], "missing whole"),
        (vec![entry("a", 3, b3, whole(b3, "a"))], "missing whole"),
        (vec![entry("a", 3, other, whole(part, "a"))], "not match"),
        (
            vec![
                entry("a", 3, b3, whole(part, "a")),
                entry("b", 3, other, whole(part, "a")),
            ],
            "not match",
        ),
        (vec![entry("a", 3, b3, chunk(part))], "missing chunk"),
        (vec![entry("a", 4, b3, chunk(&rows[1].id))], "sizes"),
        (vec![entry("d/a", 3, b3, whole(part, "a"))], "parent"),
        (vec![entry("a", 3, b3, whole(part, "a")); 2], "duplicate"),
    ] {
        let error = commit(entries).unwrap_err().to_string();
        assert!(error.contains(message), "{message}: {error}");
    }
    // Entries come in any order, and the part nobody needs is left out.
    let snapshot = commit(vec![
        entry("b", 3, b3, chunk(&rows[1].id)),
        entry("a", 3, b3, whole(part, "a")),
    ])
    .unwrap();
    assert_eq!(snapshot.parts, [ids[0].clone()]);
    let paths: Vec<_> = repo.manifest(&snapshot).unwrap();
    assert_eq!(paths.len(), 2);
    assert_eq!(paths[0].path.0, Path::new("a"));
}

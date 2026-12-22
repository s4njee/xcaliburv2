use std::cell::RefCell;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Cursor, ErrorKind, Read};
use std::os::unix::ffi::OsStringExt;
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

fn kit() -> io::Result<Cursor<Vec<u8>>> {
    let mut tar = tar::Builder::new(Vec::new());
    let text = b"#!/bin/sh\nexit 1\n";
    let mut header = tar::Header::new_ustar();
    header.set_mode(0o755);
    header.set_size(text.len() as u64);
    tar.append_data(&mut header, "restore.sh", &text[..])?;
    Ok(Cursor::new(tar.into_inner()?))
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
    let commit = snapshot
        .commit(entries, |entries, parts, aliases| {
            assert_eq!(entries.len(), 5);
            assert_eq!(parts.len(), 1);
            assert_eq!(aliases.len(), 2);
            fs::create_dir(restored.path().join(".xxb-verify-1"))?;
            for alias in aliases {
                fs::hard_link(
                    restored.path().join(&alias.path),
                    restored.path().join(&alias.alias),
                )?;
            }
            kit()
        })
        .unwrap();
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
    let repo = Repository::open(LocalStore::open(repo_dir.path()).unwrap()).unwrap();
    assert_eq!(repo.snapshots().unwrap(), std::slice::from_ref(&commit));
    let decoded = repo.manifest(&commit).unwrap();
    assert!(decoded.iter().any(|e| e.path.0 == files[3]));
    let mut actual_kit = Vec::new();
    repo.restore_kit(&commit)
        .unwrap()
        .read_to_end(&mut actual_kit)
        .unwrap();
    assert_eq!(actual_kit, kit().unwrap().into_inner());

    let mut retry = repo.begin(info()).unwrap();
    retry.reuse_part(part.clone()).unwrap();
    let reused = retry.commit(decoded, |_, _, _| kit()).unwrap();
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
            .commit(vec![], |_, _, _| kit())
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
        .commit(vec![], |_, _, _| kit())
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

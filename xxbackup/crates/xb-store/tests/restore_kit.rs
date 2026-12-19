use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use xb_format::snapshot::{
    ByteName, Config, Entry, Location, Repository, SnapshotId, SnapshotInfo,
};
use xb_format::{Kind, Metadata, PartWriter, Record, Sparse};
use xb_store::LocalStore;

fn entry(
    path: impl Into<PathBuf>,
    row: Record,
    part: &str,
    metadata: Metadata,
    size: u64,
) -> Entry {
    Entry::new(
        path.into(),
        metadata,
        size,
        row.b3,
        Location::Whole {
            part: part.into(),
            member: ByteName(row.member),
        },
        None,
    )
}

fn fixture(
    repo_root: &Path,
) -> (
    Repository<LocalStore>,
    xb_format::snapshot::Snapshot,
    PathBuf,
) {
    fs::create_dir(repo_root).unwrap();
    let time = "2026-12-19T00:00:00Z";
    let config = Config::plain(time).unwrap();
    let repo = Repository::init(LocalStore::open(repo_root).unwrap(), config).unwrap();
    let id = SnapshotId::new(time).unwrap();
    let mut writer = repo
        .begin(SnapshotInfo {
            snapshot_id: id.clone(),
            time: time.into(),
            host: "local".into(),
            user: "test".into(),
            paths: vec![ByteName("/source".into())],
            tags: vec![],
            description: String::new(),
            parent: None,
            program: "FMT-5 tests".into(),
            standalone: false,
        })
        .unwrap();

    let mut metadata = Metadata {
        uid: fs::metadata(repo_root).unwrap().uid(),
        gid: fs::metadata(repo_root).unwrap().gid(),
        mode: 0o640,
        mtime_ns: 1_700_000_000_123_000_000,
        ..Metadata::default()
    };
    let mut pending = None;
    let mut tar = PartWriter::new(16 << 20, |part| {
        pending = Some(part);
        Ok(())
    })
    .unwrap();
    let directory = Metadata {
        kind: Kind::Directory,
        mode: 0o750,
        ..metadata.clone()
    };
    let row_dir = tar.append("tree", directory.clone(), io::empty()).unwrap();
    let row_newline_dir = tar
        .append("tree/line\n", directory.clone(), io::empty())
        .unwrap();
    // These paths match the intended glob but are unrelated historical entries.
    tar.append("file-before", metadata.clone(), &b"discard me"[..])
        .unwrap();
    let row_file = tar
        .append("file*", metadata.clone(), &b"contents"[..])
        .unwrap();
    let raw = PathBuf::from(OsString::from_vec(b"tree/line\n/raw-\xff\n\\".to_vec()));
    let row_raw = tar.append(&raw, metadata.clone(), &b"raw"[..]).unwrap();
    let mut sparse_bytes = vec![0; 8192];
    sparse_bytes[4096..4100].copy_from_slice(b"data");
    let mut sparse = Metadata {
        mode: 0o600,
        sparse: Some(Sparse {
            logical_size: sparse_bytes.len() as u64,
            extents: std::iter::once(4096..4100).collect(),
        }),
        ..metadata.clone()
    };
    sparse
        .xattrs
        .insert("user.xxbackup".into(), b"fixture".to_vec());
    let row_sparse = tar
        .append("tree/sparse", sparse.clone(), sparse_bytes.as_slice())
        .unwrap();
    let symlink_meta = Metadata {
        kind: Kind::Symlink("renamed\n".into()),
        ..metadata.clone()
    };
    let row_sym = tar
        .append("tree/sym", symlink_meta.clone(), io::empty())
        .unwrap();
    let first = tar.append_chunk(&b"123"[..]).unwrap();
    tar.finish().unwrap();
    let part = writer.add_part(pending.take().unwrap()).unwrap();
    let mut tar = PartWriter::new(16 << 20, |part| {
        pending = Some(part);
        Ok(())
    })
    .unwrap();
    let second = tar.append_chunk(&b"45"[..]).unwrap();
    tar.finish().unwrap();
    writer.add_part(pending.unwrap()).unwrap();

    metadata.mode = 0o600;
    let mut regular = entry("tree/renamed\n", row_file, &part.id, metadata.clone(), 8);
    regular.group = Some(12);
    let mut hardlink = regular.clone();
    hardlink.path = ByteName("tree/link".into());
    hardlink.kind = xb_format::snapshot::EntryType::Hardlink;
    hardlink.target = Some(regular.path.clone());
    let chunked = Entry::new(
        "tree/chunks".into(),
        metadata.clone(),
        8,
        blake3::hash(b"12345123").to_string(),
        Location::Chunks {
            chunks: vec![first.id.clone(), second.id, first.id],
        },
        None,
    );
    let manifest = vec![
        entry("tree", row_dir, &part.id, directory.clone(), 0),
        entry("tree/line\n", row_newline_dir, &part.id, directory, 0),
        entry("tree/sym", row_sym, &part.id, symlink_meta, 0),
        entry(raw.clone(), row_raw, &part.id, metadata, 3),
        entry(
            "tree/sparse",
            row_sparse,
            &part.id,
            sparse,
            sparse_bytes.len() as u64,
        ),
        regular,
        hardlink,
        chunked,
    ];
    let snapshot = writer.commit_with_restore_kit(manifest).unwrap();
    (repo, snapshot, raw)
}

#[test]
#[ignore = "materializes a repository for the stock-tool recovery suite"]
fn write_doomsday_fixture() {
    let output =
        std::env::var_os("XXBACKUP_DOOMSDAY_FIXTURE").expect("set an absolute output directory");
    fixture(Path::new(&output));
}

#[test]
fn stock_restore_recovers_mixed_snapshot_and_rejects_damage() {
    if Command::new("b3sum").arg("--version").output().is_err() {
        eprintln!("b3sum is unavailable. Skipping the stock-tool restore.");
        return;
    }
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let repo_root = temp.path().join("repo\n");
    let (repo, snapshot, raw) = fixture(&repo_root);
    let id = &snapshot.snapshot_id;
    let mut archive = repo.restore_kit(&snapshot).unwrap();
    let kit = temp.path().join("kit\n");
    fs::create_dir(&kit).unwrap();
    tar::Archive::new(&mut archive).unpack(&kit).unwrap();
    assert!(
        fs::read_to_string(kit.join("restore.sh"))
            .unwrap()
            .contains(id.as_str())
    );

    let shells = std::env::var("XXBACKUP_TEST_SHELLS").unwrap_or_else(|_| "sh".into());
    let program = kit.join("restore.sh");
    let destination_parent = temp.path().join("destinations\n");
    fs::create_dir(&destination_parent).unwrap();
    for shell in shells.split_whitespace() {
        for bsdtar in [false, true] {
            let extra_bin = temp.path().join("bin");
            fs::create_dir_all(&extra_bin).unwrap();
            let tar = extra_bin.join("tar");
            if bsdtar {
                let which = Command::new("sh")
                    .args(["-c", "command -v bsdtar"])
                    .output()
                    .unwrap();
                if !which.status.success() {
                    continue;
                }
                let path = String::from_utf8(which.stdout).unwrap();
                symlink(path.trim(), &tar).unwrap();
            }
            let path = std::env::join_paths(
                std::iter::once(extra_bin)
                    .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
            )
            .unwrap();
            let output = destination_parent.join(format!("restore-{shell}-{bsdtar}\n"));
            let result = Command::new(shell)
                .arg(&program)
                .arg(&output)
                .env("PATH", path)
                .current_dir(&repo_root)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{shell}, bsdtar={bsdtar}: {result:?}"
            );
            let renamed = output.join("tree/renamed\n");
            assert_eq!(fs::read(&renamed).unwrap(), b"contents");
            assert_eq!(
                fs::metadata(&renamed).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(&renamed).unwrap().ino(),
                fs::metadata(output.join("tree/link")).unwrap().ino()
            );
            assert_eq!(fs::read(output.join(raw.clone())).unwrap(), b"raw");
            assert_eq!(fs::read(output.join("tree/chunks")).unwrap(), b"12345123");
            assert_eq!(
                fs::read_link(output.join("tree/sym")).unwrap(),
                PathBuf::from("renamed\n")
            );
            assert_eq!(fs::read_dir(output.join("tree")).unwrap().count(), 6);
            assert_eq!(fs::read_dir(output.join("tree/line\n")).unwrap().count(), 1);
            assert!(!output.join("tree/line").exists());
            assert_eq!(fs::read_dir(&output).unwrap().count(), 1);
            if bsdtar {
                fs::remove_file(tar).unwrap();
            }
        }
    }

    let file = kit.join("copies.lst0");
    let mut list = fs::read(&file).unwrap();
    list.pop();
    fs::write(file, list).unwrap();
    let target = temp.path().join("damaged");
    let out = Command::new("sh")
        .arg(program)
        .arg(&target)
        .current_dir(repo_root)
        .output()
        .unwrap();
    assert!(!out.status.success() && !target.exists(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("Invalid list"));
}

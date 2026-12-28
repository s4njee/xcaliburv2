use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use xb_format::snapshot::{
    ByteName, Compression, Config, Entry, Location, Repository, SnapshotId, SnapshotInfo,
};
use xb_format::{IndexSource, Kind, Metadata, Record, RepositoryIdentity, Sparse};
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
    mode: &str,
) -> (
    Repository<LocalStore>,
    xb_format::snapshot::Snapshot,
    PathBuf,
) {
    let owner = fs::metadata(repo_root.parent().unwrap()).unwrap();
    let time = "2026-12-19T00:00:00Z";
    let id = SnapshotId::new(time).unwrap();
    let repo_id = xb_format::snapshot::random_id().unwrap();
    fixture_with(repo_root, mode, (owner.uid(), owner.gid()), id, repo_id)
}

/// The same bytes each time, but for encryption.
fn golden(repo_root: &Path, mode: &str) {
    let id = "20261219T000000Z-0123456789abcdef".parse().unwrap();
    let repo_id = "00112233445566778899aabbccddeeff".into();
    fixture_with(repo_root, mode, (1000, 1000), id, repo_id);
}

fn fixture_with(
    repo_root: &Path,
    mode: &str,
    (uid, gid): (u32, u32),
    id: SnapshotId,
    repo_id: String,
) -> (
    Repository<LocalStore>,
    xb_format::snapshot::Snapshot,
    PathBuf,
) {
    fs::create_dir(repo_root).unwrap();
    let time = "2026-12-19T00:00:00Z";
    let compression = match mode {
        "plain" | "age" => Compression::Off,
        "zstd" | "zstd-age" => Compression::Zstd,
        "auto" | "auto-age" => Compression::Auto,
        _ => panic!("unknown fixture mode {mode}"),
    };
    let store = LocalStore::open(repo_root).unwrap();
    let repo = if mode.ends_with("age") {
        let identity = RepositoryIdentity::generate();
        let file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(repo_root.with_extension("identity"))
            .unwrap();
        let mut config = Config::encrypted(time, compression).unwrap();
        config.repo_id = repo_id;
        // The recovery has nothing but the printed page (SEC-2).
        let page = identity
            .recovery_kit(&[], &config.repo_id, "/fixture", time)
            .unwrap();
        std::io::Write::write_all(&mut &file, page.as_bytes()).unwrap();
        config.part_target_size = 16 << 20;
        Repository::init_with_identity(store, config, identity).unwrap()
    } else {
        let mut config = Config::plain(time).unwrap();
        config.repo_id = repo_id;
        config.compression = compression;
        config.part_target_size = 16 << 20;
        Repository::init(store, config).unwrap()
    };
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
        uid,
        gid,
        mode: 0o640,
        mtime_ns: 1_700_000_000_123_000_000,
        ..Metadata::default()
    };
    let mut pending = None;
    let mut tar = repo
        .part_writer(|part| {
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
    let mut tar = repo
        .part_writer(|part| {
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
    assert_eq!(
        repo.snapshots().unwrap().as_slice(),
        std::slice::from_ref(&snapshot)
    );
    assert_eq!(repo.manifest(&snapshot).unwrap().len(), 8);
    let mut reader = repo.part_reader(&part).unwrap();
    assert_eq!(reader.index_source(), IndexSource::Detached);
    let file = reader
        .records()
        .iter()
        .find(|row| row.member == Path::new("file*"))
        .unwrap();
    assert_eq!(file.id != file.b3, mode.ends_with("age"));
    let mut bytes = Vec::new();
    reader.read_at(file.header_offset, 8, &mut bytes).unwrap();
    assert_eq!(bytes, b"contents");
    (repo, snapshot, raw)
}

#[test]
fn encrypted_snapshot_retry_reuses_stored_objects_and_rejects_an_unrelated_identity() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    let (repo, snapshot, _) = fixture(&root, "auto-age");
    let original_manifest = repo.manifest(&snapshot).unwrap();
    let part = &snapshot.parts[0];
    let sidecar = root.join(part.index_key_for(repo.config()).unwrap());
    let saved = temp.path().join("saved-index");
    fs::rename(&sidecar, &saved).unwrap();
    assert_eq!(
        repo.part_reader(part).unwrap().index_source(),
        IndexSource::Trailer
    );
    fs::rename(&saved, &sidecar).unwrap();
    let commit = root
        .join("snapshots")
        .join(snapshot.snapshot_id.as_str())
        .join("snapshot.json.age");
    // Simulate interruption after the attachments and before the commit.
    fs::rename(commit, temp.path().join("saved-commit")).unwrap();
    assert!(repo.snapshot(&snapshot.snapshot_id).unwrap().is_none());
    let mut next = repo.begin(snapshot.info()).unwrap();
    for part in &snapshot.parts {
        next.reuse_part(part.clone()).unwrap();
    }
    let committed = next
        .commit_with_restore_kit(original_manifest.clone())
        .unwrap();
    assert_eq!(repo.manifest(&committed).unwrap(), original_manifest);
    assert_eq!(committed, snapshot);
    assert!(Repository::open(LocalStore::open(&root).unwrap()).is_err());
    let wrong = Repository::open_with_identity(
        LocalStore::open(&root).unwrap(),
        RepositoryIdentity::generate(),
    )
    .unwrap();
    assert!(wrong.snapshot(&committed.snapshot_id).is_err());
}

#[test]
#[ignore = "materializes a repository for the stock-tool recovery suite"]
fn write_doomsday_fixture() {
    let output =
        std::env::var_os("XXBACKUP_DOOMSDAY_FIXTURE").expect("set an absolute output directory");
    let mode = std::env::var("XXBACKUP_DOOMSDAY_MODE").unwrap_or_else(|_| "plain".into());
    fixture(Path::new(&output), &mode);
}

/// The frozen repositories (FMT-7). Never change one: an intended change of
/// the format adds a directory, and readers keep passing with the old ones.
const GOLDEN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/golden/v1");

/// Run once per version of the format:
/// `cargo test -p xb-store --test restore_kit write_golden -- --ignored`
#[test]
#[ignore = "writes the frozen repositories of a new format version"]
fn write_golden_repositories() {
    let out = Path::new(GOLDEN);
    fs::create_dir_all(out).unwrap();
    for mode in ["plain", "zstd", "age", "auto-age"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(mode);
        golden(&root, mode);
        let file = fs::File::create_new(out.join(format!("{mode}.tar"))).unwrap();
        let mut tar = tar::Builder::new(file);
        tar.mode(tar::HeaderMode::Deterministic);
        tar.append_dir_all(".", &root).unwrap();
        tar.finish().unwrap();
        if mode.ends_with("age") {
            let page = root.with_extension("identity");
            fs::copy(page, out.join(format!("{mode}.html"))).unwrap();
        }
    }
}

/// Objects by their name, without what describes the format in words.
fn stored(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut all = std::collections::BTreeMap::new();
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.strip_prefix(root).unwrap().to_owned();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let mut bytes = fs::read(&path).unwrap();
            if name.extension().is_some_and(|ext| ext == "md") {
                continue;
            }
            // Other versions of zstd may compress differently.
            if name.extension().is_some_and(|ext| ext == "zst") {
                bytes = zstd::decode_all(&bytes[..]).unwrap();
            }
            if name.ends_with("snapshot.json") {
                let mut commit: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                commit["hashes"]["manifest"].take();
                bytes = commit.to_string().into_bytes();
            }
            all.insert(name, bytes);
        }
    }
    all
}

#[test]
fn the_writer_still_writes_the_frozen_format() {
    let temp = tempfile::tempdir().unwrap();
    let frozen = temp.path().join("frozen");
    let file = fs::File::open(Path::new(GOLDEN).join("plain.tar")).unwrap();
    tar::Archive::new(file).unpack(&frozen).unwrap();
    let fresh = temp.path().join("fresh");
    golden(&fresh, "plain");
    let (frozen, fresh) = (stored(&frozen), stored(&fresh));
    assert!(frozen.len() >= 9, "{:?}", frozen.keys());
    assert!(
        frozen.keys().eq(fresh.keys()),
        "{:?} {:?}",
        frozen.keys(),
        fresh.keys()
    );
    for (name, bytes) in &frozen {
        assert!(
            fresh[name] == *bytes,
            "{} is different. If that is intended, see FMT-7 in plan.md",
            name.display()
        );
    }
}

#[test]
fn stock_restore_recovers_mixed_snapshot_and_rejects_damage() {
    if Command::new("b3sum").arg("--version").output().is_err() {
        eprintln!("b3sum is unavailable. Skipping the stock-tool restore.");
        return;
    }
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let repo_root = temp.path().join("repo\n");
    let (repo, snapshot, raw) = fixture(&repo_root, "plain");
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

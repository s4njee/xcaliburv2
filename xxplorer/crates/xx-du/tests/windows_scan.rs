//! Native WIN-U01 checks on disposable local NTFS or ReFS trees.
#![cfg(windows)]

use std::{
    ffi::{OsStr, OsString},
    fs,
    io::{self, Seek, SeekFrom, Write},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::Path,
    process::Command,
    sync::{Arc, atomic::AtomicBool},
};
use xx_du::{Class, Kind, ROOT, ScanOptions, SizeMode, Tree, flags, scan_path};
use xx_winapi::directory::disk_usage::{DiskDirectory, stat_root};

fn native(program: &str, args: &[&OsStr]) -> io::Result<()> {
    let output = Command::new(program).args(args).output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "{program} failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(())
}

fn scanned(root: &Path, skip_hidden: bool) -> Tree {
    scan_path(
        root,
        &ScanOptions {
            threads: 4,
            skip_hidden,
            ..ScanOptions::default()
        },
        &Arc::new(AtomicBool::new(false)),
        |_, _| {},
    )
}

#[test]
fn hard_links_are_counted_once_and_raw_windows_names_reopen() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    fs::create_dir(root.join("a"))?;
    fs::create_dir(root.join("b"))?;
    let raw = OsString::from_wide(&[0xd800, 46, 32]);
    let src = root.join("a").join(&raw);
    fs::write(&src, vec![9; 16_384])?;
    let alias = root.join("b/link");
    fs::hard_link(&src, &alias)?;
    let other = root.join("b/other");
    fs::write(&other, vec![4; 8_192])?;

    let tree = scanned(&root, false);
    assert!(tree.info.complete, "{:?}", tree.errors);
    assert_eq!(tree.items(ROOT), 5);
    let file = tree.find(&src).unwrap();
    let link = tree.find(&alias).unwrap();
    let a = tree.find(&root.join("a")).unwrap();
    let b = tree.find(&root.join("b")).unwrap();
    let id = stat_root(&src)?.identity;
    assert_eq!(tree.hardlink(file), Some((id, 2)));
    assert_eq!(tree.hardlink(link), Some((id, 2)));
    assert!(tree.name_os(file).encode_wide().eq(raw.encode_wide()));
    assert_eq!(tree.path(file), src);
    assert_eq!(fs::read(tree.path(file))?, vec![9; 16_384]);
    assert_eq!(
        tree.size(a, SizeMode::Apparent),
        tree.own_size(a, SizeMode::Apparent) + 16_384
    );
    assert_eq!(
        tree.size(b, SizeMode::Apparent),
        tree.own_size(b, SizeMode::Apparent) + 16_384 + 8_192
    );
    let allocation = stat_root(&src)?.allocated;
    assert!(allocation >= 16_384);
    assert_eq!(tree.own_size(file, SizeMode::Allocated), allocation);
    assert_eq!(
        tree.size(ROOT, SizeMode::Allocated),
        [ROOT, a, b]
            .into_iter()
            .map(|dir| tree.own_size(dir, SizeMode::Allocated))
            .sum::<u64>()
            + allocation
            + stat_root(&other)?.allocated
    );
    Ok(())
}

#[test]
fn sparse_allocation_hidden_and_offline_are_read_from_metadata_only() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let plain = tmp.path().to_owned();
    let root = plain.canonicalize()?;
    let sparse = plain.join("sparse.dat");
    fs::write(&sparse, [])?;
    native(
        "fsutil.exe",
        &["sparse".as_ref(), "setflag".as_ref(), sparse.as_os_str()],
    )?;
    let mut writer = fs::OpenOptions::new().write(true).open(&sparse)?;
    writer.set_len(64 * 1024 * 1024)?;
    writer.write_all(b"start")?;
    writer.seek(SeekFrom::End(-3))?;
    writer.write_all(b"end")?;
    writer.sync_all()?;
    drop(writer);
    let offline = plain.join("offline.jpg");
    fs::write(&offline, b"fixture, left untouched")?;
    native("attrib.exe", &["+O".as_ref(), offline.as_os_str()])?;
    let hidden = plain.join("system.txt");
    fs::write(&hidden, b"system fixture")?;
    native("attrib.exe", &["+S".as_ref(), hidden.as_os_str()])?;

    let tree = scanned(&root, false);
    assert!(tree.info.complete, "{:?}", tree.errors);
    let space = tree.find(&root.join("sparse.dat")).unwrap();
    assert_eq!(tree.own_size(space, SizeMode::Apparent), 64 * 1024 * 1024);
    assert!(
        (1..1024 * 1024).contains(&tree.own_size(space, SizeMode::Allocated)),
        "sparse allocation {}",
        tree.own_size(space, SizeMode::Allocated)
    );
    assert_eq!(
        stat_root(&root.join("sparse.dat"))?.allocated,
        tree.own_size(space, SizeMode::Allocated)
    );
    let cloud = tree.find(&root.join("offline.jpg")).unwrap();
    assert_eq!(tree.class(cloud), Class::OnlineOnly);
    assert_ne!(tree.flags(cloud) & flags::ONLINE_ONLY, 0);
    let hidden_id = tree.find(&root.join("system.txt")).unwrap();
    assert_ne!(tree.flags(hidden_id) & flags::HIDDEN, 0);
    let visible = scanned(&root, true);
    assert!(visible.find(&root.join("system.txt")).is_none());
    native("attrib.exe", &["-S".as_ref(), hidden.as_os_str()])?;
    native("attrib.exe", &["-O".as_ref(), offline.as_os_str()])?;
    assert_eq!(fs::read(&offline)?, b"fixture, left untouched");
    Ok(())
}

#[test]
fn cloud_scan_reports_online_only_entries_without_asking_the_provider() -> io::Result<()> {
    use xx_winapi::test_cloud::Cloud;

    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let cloud = Cloud::new(&root)?;
    let payload = b"only available from the provider";
    let away = cloud.file("online.txt", payload)?;
    let folder = cloud.unlisted_folder("unlisted")?;
    let local = root.join("local.txt");
    fs::write(&local, b"local data")?;

    let tree = scanned(&root, false);
    assert!(tree.info.complete, "{:?}", tree.errors);
    let online = tree.find(&away).expect("the online file is listed");
    let unlisted = tree.find(&folder).expect("the unlisted folder is visible");
    assert_eq!(tree.class(online), Class::OnlineOnly);
    assert_eq!(tree.class(unlisted), Class::OnlineOnly);
    assert_eq!(
        tree.own_size(online, SizeMode::Apparent),
        payload.len() as u64
    );
    assert_eq!(tree.own_size(online, SizeMode::Allocated), 0);
    assert_eq!(tree.children(unlisted).count(), 0);
    assert_eq!(
        tree.own_size(tree.find(&local).unwrap(), SizeMode::Apparent),
        10
    );
    assert_eq!((cloud.downloads(), cloud.listings()), (0, 0));

    // A deliberate read after scanning proves the fixture was still online only.
    assert_eq!(fs::read(away)?, payload);
    assert_eq!(cloud.downloads(), 1);
    Ok(())
}

#[test]
fn ntfs_compressed_file_reports_physical_space() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let plain = tmp.path().join("compressible.dat");
    let payload = vec![b'x'; 1024 * 1024];
    fs::write(&plain, &payload)?;
    native(
        "compact.exe",
        &["/c".as_ref(), "/q".as_ref(), plain.as_os_str()],
    )?;

    let root = tmp.path().canonicalize()?;
    let path = root.join("compressible.dat");
    let tree = scanned(&root, false);
    assert!(tree.info.complete, "{:?}", tree.errors);
    let node = tree.find(&path).unwrap();
    let apparent = tree.own_size(node, SizeMode::Apparent);
    let allocated = tree.own_size(node, SizeMode::Allocated);
    assert_eq!(apparent, payload.len() as u64);
    assert!(
        (1..apparent).contains(&allocated),
        "physical size {allocated}"
    );
    assert_eq!(stat_root(&path)?.allocated, allocated);
    assert_eq!(fs::read(&path)?, payload);
    Ok(())
}

#[test]
fn directory_query_spans_multiple_batches_and_never_enters_a_junction() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root_plain = tmp.path().join("scan");
    let outside_plain = tmp.path().join("outside");
    fs::create_dir(&root_plain)?;
    fs::create_dir(&outside_plain)?;
    fs::write(outside_plain.join("do-not-list"), vec![2; 32_768])?;
    native(
        "cmd.exe",
        &[
            "/d".as_ref(),
            "/c".as_ref(),
            "mklink".as_ref(),
            "/j".as_ref(),
            root_plain.join("link").as_os_str(),
            outside_plain.as_os_str(),
        ],
    )?;
    for n in 0..900 {
        fs::File::create(root_plain.join(format!("item-{n:04}.dat")))?;
    }
    let root = root_plain.canonicalize()?;
    let mut reader = DiskDirectory::open(&root)?;
    let mut batches = 0;
    let mut items = 0;
    while let Some(batch) = reader.read_batch()? {
        batches += 1;
        items += batch.len();
        for (_, entry) in batch {
            entry?;
        }
    }
    assert!(batches > 1);
    assert_eq!(items, 901);
    let tree = scanned(&root, false);
    assert!(tree.info.complete, "{:?}", tree.errors);
    let link = tree.find(&root.join("link")).unwrap();
    assert_eq!(tree.kind(link), Kind::Symlink);
    assert!(tree.find(&root.join("link/do-not-list")).is_none());
    assert!(
        scanned(&root.join("link"), false)
            .children(ROOT)
            .next()
            .is_none()
    );
    assert_eq!(tree.items(ROOT), 901);
    assert_eq!(
        fs::read(outside_plain.join("do-not-list"))?,
        vec![2; 32_768]
    );
    fs::remove_dir(root_plain.join("link"))?;
    Ok(())
}

#[test]
fn a_replaced_directory_is_not_enumerated_and_opaque_entries_are_not_opened() {
    use xx_du::{
        fs::{Entries, Fs, Stat},
        mounts::MountTable,
        scan,
        tree::{DeviceId, FileId},
    };

    const ROOT_STATS: Stat = Stat {
        kind: Kind::Dir,
        apparent: 0,
        allocated: 0,
        mtime: 0,
        dev: DeviceId {
            guid: [1; 16],
            serial: 1,
        },
        ino: FileId {
            id: [1; 16],
            created: 1,
        },
        nlink: 0,
        bsd_flags: 0,
        hidden: false,
        online_only: false,
        volume_mount: false,
        system_area: false,
        windows_installation: false,
    };
    const REPLACED: &str = "replaced";
    const CLOUD: &str = "placeholder-dir";
    const JUNCTION: &str = "outside-link";
    const NO_METADATA: &str = "sparse-file-with-no-metadata";
    fn entry(name: &str) -> Vec<u8> {
        name.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    struct Changed;
    impl Fs for Changed {
        type Dir = FileId;
        fn stat_path(&self, _: &Path) -> io::Result<Stat> {
            Ok(ROOT_STATS)
        }
        fn open_dir(&self, path: &Path) -> io::Result<Self::Dir> {
            let name = path.file_name().unwrap();
            if name == "fixture" {
                return Ok(ROOT_STATS.ino);
            }
            assert_eq!(name, REPLACED, "unexpected recursive open");
            Ok(FileId {
                id: [3; 16],
                created: 3,
            })
        }
        fn dir_id(&self, dir: &Self::Dir) -> io::Result<(DeviceId, FileId)> {
            Ok((ROOT_STATS.dev, *dir))
        }
        fn read_entries(&self, dir: &mut Self::Dir, _: &AtomicBool) -> io::Result<Entries> {
            assert_eq!(*dir, ROOT_STATS.ino, "must not list the replacement");
            Ok(vec![
                (
                    entry(NO_METADATA),
                    Err(io::ErrorKind::PermissionDenied.into()),
                ),
                (
                    entry(REPLACED),
                    Ok(Stat {
                        ino: FileId {
                            id: [2; 16],
                            created: 2,
                        },
                        ..ROOT_STATS
                    }),
                ),
                (
                    entry(CLOUD),
                    Ok(Stat {
                        kind: Kind::Other,
                        online_only: true,
                        ..ROOT_STATS
                    }),
                ),
                (
                    entry(JUNCTION),
                    Ok(Stat {
                        kind: Kind::Symlink,
                        ..ROOT_STATS
                    }),
                ),
            ])
        }
    }

    let root = Path::new(r"\\?\C:\fixture");
    let tree = scan(
        Arc::new(Changed),
        root,
        &ScanOptions {
            threads: 1,
            ..ScanOptions::default()
        },
        MountTable::current(),
        &Arc::new(AtomicBool::new(false)),
        |_, _| {},
    );
    let replaced = tree.find(&root.join(REPLACED)).unwrap();
    assert_eq!(tree.children(replaced).count(), 0);
    assert_ne!(tree.flags(replaced) & flags::CHANGED, 0);
    assert_eq!(
        tree.class(tree.find(&root.join(CLOUD)).unwrap()),
        Class::OnlineOnly
    );
    assert_eq!(
        tree.kind(tree.find(&root.join(JUNCTION)).unwrap()),
        Kind::Symlink
    );
    assert!(tree.find(&root.join(NO_METADATA)).is_none());
    assert!(tree.errors.iter().any(|e| e.path == root.join(NO_METADATA)));
    assert_eq!(tree.errors.len(), 2);
    assert!(!tree.info.complete);
}

#[test]
fn what_has_a_very_long_path_is_counted() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let deep = (0..4).fold(root.clone(), |at, _| at.join("l".repeat(100)));
    fs::create_dir_all(&deep)?;
    fs::write(deep.join("large.bin"), vec![7; 1_000_000])?;
    let tree = scanned(&root, false);
    let file = tree.find(&deep.join("large.bin")).unwrap();
    assert_eq!(tree.own_size(file, SizeMode::Apparent), 1_000_000);
    assert!(tree.size(ROOT, SizeMode::Apparent) >= 1_000_000);
    Ok(())
}

/// With Windows' separators or `/`, in any case.
#[test]
fn a_whole_path_is_skipped() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    // Scanned under the prefix the scan reads through, and skipped as a person types it.
    let root = &dir.path().canonicalize()?;
    let typed = xx_core::windows_path::display_folder(root);
    assert!(!typed.starts_with(r"\\?"), "{typed}");
    for folder in ["a", "b"] {
        fs::create_dir_all(root.join(folder).join("skip"))?;
        fs::write(root.join(folder).join(r"skip\file"), "text")?;
    }
    let path = format!(r"{typed}\a\skip");
    for pattern in [path.clone(), path.to_uppercase(), path.replace('\\', "/")] {
        let tree = scan_path(
            root,
            &ScanOptions {
                exclude: vec![pattern.clone()],
                ..ScanOptions::default()
            },
            &Arc::new(AtomicBool::new(false)),
            |_, _| {},
        );
        let skipped = |name: &str| {
            let id = tree.find(&root.join(name)).unwrap();
            tree.flags(id) & flags::EXCLUDED != 0
        };
        assert!(skipped(r"a\skip"), "{pattern}");
        assert!(!skipped(r"b\skip"), "{pattern}");
    }
    Ok(())
}

use std::{fs, io::Cursor, path::Path, time::Instant};
use xt_core::{
    browse::{ArchiveSession, Column, Query, Sort, UnsafeName},
    engine::browse::{ArchiveIndex, EntryKind},
};

fn archive(path: &Path, entries: impl IntoIterator<Item = (Vec<u8>, Vec<u8>)>) {
    let output = fs::File::create(path).unwrap();
    let mut builder = tar::Builder::new(output);
    for (path, data) in entries {
        let mut header = tar::Header::new_ustar();
        assert!(path.len() < 100);
        header.as_mut_bytes()[..path.len()].copy_from_slice(&path);
        header.set_mode(0o644);
        header.set_size(data.len() as u64);
        header.set_mtime(1770000000);
        header.set_cksum();
        builder.append(&header, Cursor::new(data)).unwrap();
    }
    builder.finish().unwrap();
}

#[test]
fn engine_tree_names_versions_safety_and_sorting() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("browse.tar");
    archive(
        &path,
        [
            (b"./album//a10.txt".to_vec(), vec![0; 10]),
            (b"./album/a2.txt".to_vec(), vec![0; 2]),
            (b"album/a2.txt".to_vec(), vec![0; 4]),
            (b"/root-name".to_vec(), vec![0; 1]),
            (b"contains/../flagged".to_vec(), vec![0; 1]),
            (b"odd\nname.txt".to_vec(), vec![0; 3]),
            (b"raw-\xff.txt".to_vec(), vec![0; 1]),
        ],
    );
    let session = ArchiveSession::open(&path).unwrap();
    let root = session.root();
    let album = session.lookup("album").unwrap();
    assert_eq!(session.parent(album), Some(root));
    assert!(session.node(album).unwrap().implicit);
    assert_eq!(session.node(album).unwrap().entries, 2);
    assert_eq!(session.node(album).unwrap().size, 14);
    assert_eq!(
        session
            .node(session.lookup("/root-name").unwrap())
            .unwrap()
            .unsafe_name,
        Some(UnsafeName::Absolute)
    );
    assert_eq!(
        session
            .node(session.lookup("contains/../flagged").unwrap())
            .unwrap()
            .unsafe_name,
        Some(UnsafeName::ParentDirectory)
    );
    assert!(
        session
            .view(root, &Query::All, Sort::default())
            .unwrap()
            .rows
            .iter()
            .any(|row| row.name == r"odd\nname.txt"
                && row.unsafe_name == Some(UnsafeName::ControlCharacter))
    );

    let rows = session.view(album, &Query::All, Sort::default()).unwrap();
    assert_eq!(
        rows.rows
            .iter()
            .map(|row| row.name.as_str())
            .collect::<Vec<_>>(),
        ["a2.txt", "a10.txt"]
    );
    assert_eq!(rows.rows[0].size, 4);
    assert_eq!(rows.rows[0].version_count, 2);
    assert_eq!(rows.rows[0].packed, None);
    assert_eq!(rows.rows[0].kind, EntryKind::File);
    let big = session
        .view(
            album,
            &Query::All,
            Sort {
                column: Column::Size,
                descending: true,
            },
        )
        .unwrap();
    assert_eq!(big.rows[0].name, "a10.txt");
    let query = session
        .view(root, &Query::Archive("A2.TXT".into()), Sort::default())
        .unwrap();
    assert_eq!(query.rows.len(), 1);
    assert_eq!(query.rows[0].path, "album/a2.txt");
    assert_eq!(query.rows[0].size, 4);
    let superseded = session
        .view(
            root,
            &Query::Archive("./album/a2.txt".into()),
            Sort::default(),
        )
        .unwrap();
    assert!(superseded.rows.is_empty());
    let raw_spelling = session
        .view(root, &Query::Archive("album//a10".into()), Sort::default())
        .unwrap();
    assert_eq!(raw_spelling.rows[0].path, "album/a10.txt");
    let root_rows = session
        .view(root, &Query::Folder("raw-".into()), Sort::default())
        .unwrap();
    assert_eq!(query.within, root_rows.within);
    assert_eq!(
        query
            .folders
            .iter()
            .map(|folder| folder.id)
            .collect::<Vec<_>>(),
        root_rows
            .folders
            .iter()
            .map(|folder| folder.id)
            .collect::<Vec<_>>(),
    );
    let raw = session
        .raw_member(root_rows.rows[0].entry.unwrap())
        .unwrap();
    #[cfg(unix)]
    assert_eq!(raw.as_os_str().as_encoded_bytes(), b"raw-\xff.txt");
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let expected: Vec<_> = "raw-"
            .encode_utf16()
            .chain([0xdcff])
            .chain(".txt".encode_utf16())
            .collect();
        assert_eq!(raw.as_os_str().encode_wide().collect::<Vec<_>>(), expected);
    }
}

#[test]
fn rejects_non_archive_and_directories_with_a_path() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("readme.zip");
    fs::write(&path, "This is ordinary text.").unwrap();
    let error = ArchiveSession::open(&path)
        .err()
        .expect("text is not a browsable archive");
    let message = xt_core::messages::UserMessage::for_error(&path, &error);
    assert!(message.body.contains("readme.zip"));
    assert!(ArchiveSession::open(temp.path()).is_err());
}

#[test]
fn a_split_selection_retains_the_first_part_selected_and_never_offers_trash() {
    use xt_core::engine::browse::volumes::{group_selection, piece_name};

    let temp = tempfile::tempdir().unwrap();
    let full = temp.path().join("photos.tar");
    archive(&full, [(b"leaf.txt".to_vec(), vec![1; 1300])]);
    let bytes = fs::read(&full).unwrap();
    let parts: Vec<_> = bytes
        .chunks(1024)
        .enumerate()
        .map(|(index, bytes)| {
            let part = piece_name(&full, index as u64 + 1);
            fs::write(&part, bytes).unwrap();
            part
        })
        .collect();
    assert!(parts.len() > 2);
    let later = parts.last().unwrap().clone();
    let unrelated = temp.path().join("notes.001");
    fs::write(&unrelated, b"not an archive").unwrap();
    let order = vec![later.clone(), unrelated.clone(), parts[0].clone()];
    let grouped = group_selection(order.clone()).unwrap();
    assert_eq!(grouped, [later.clone(), unrelated]);
    let session = ArchiveSession::open(&later).unwrap();
    assert!(session.info.is_split());
    assert_eq!(session.info.volumes, parts.len() as u64);
    assert!(session.trash_source().is_none());
    drop(session);
    fs::remove_file(&parts[1]).unwrap();
    assert_eq!(group_selection(order).unwrap(), grouped);
    let error = ArchiveSession::open(&later).err().expect("missing part");
    assert!(error.to_string().contains("photos.tar.002"));
}

#[test]
#[ignore = "100k-entry release benchmark"]
fn large_archive_latency() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("100k.tar");
    archive(
        &path,
        (0..100_000).map(|n| {
            let suffix = if n % 100 == 0 { "-marked" } else { "" };
            (
                format!("f{:05}/{n:06}{suffix}.txt", n % 10_000).into_bytes(),
                Vec::new(),
            )
        }),
    );
    let index = ArchiveIndex::open(&path).unwrap();
    let start = Instant::now();
    let tree = index.tree();
    let took = start.elapsed();
    assert_eq!(tree.len(), 110_001);
    println!("100k-entry tree after listing: {took:?}");
    assert!(took.as_secs_f64() < 1.0);
    let session = ArchiveSession::open(&path).unwrap();
    let start = Instant::now();
    let results = session
        .view(
            session.root(),
            &Query::Archive("marked".into()),
            Sort::default(),
        )
        .unwrap();
    let took = start.elapsed();
    assert_eq!(results.rows.len(), 1000);
    println!("100k-entry archive search: {took:?}");
    assert!(took.as_millis() < 100);
}

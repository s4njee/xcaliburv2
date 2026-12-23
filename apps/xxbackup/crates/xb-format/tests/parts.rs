use proptest::prelude::*;
use std::ffi::OsString;
use std::io::{self, Cursor, Read};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use xb_format::{
    IndexSource, Kind, Metadata, PartReader, PartWriter, Record, SealedPart, Sparse, stored_path,
};

const CAP: u64 = 16 << 20;
fn collect(mut part: SealedPart) -> (Vec<u8>, Vec<u8>) {
    let mut bytes = vec![];
    part.tar.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes.len() as u64, part.size);
    assert!(part.size <= CAP);
    assert_eq!(blake3::hash(&bytes), part.id);
    assert_eq!(&bytes[bytes.len() - 1024..], &[0; 1024]);
    (bytes, part.sidecar)
}

fn example() -> (Vec<u8>, Vec<u8>, Record) {
    let mut archive = None;
    let mut w = PartWriter::new(CAP, |part| {
        archive = Some(collect(part));
        Ok(())
    })
    .unwrap();
    let row = w
        .append(
            "hello.txt",
            Metadata {
                uid: 1000,
                gid: 1000,
                ..Default::default()
            },
            &b"abc"[..],
        )
        .unwrap();
    w.finish().unwrap();
    let (tar, idx) = archive.unwrap();
    (tar, idx, row)
}

#[test]
fn reads_published_vector_and_reproduces_its_exact_index() {
    let mut bytes = vec![0u8; 5120];
    for line in include_str!("../../../docs/format.md").lines() {
        let Some((hex, data)) = line.split_once(": ") else {
            continue;
        };
        if hex.len() == 4
            && let Ok(i) = usize::from_str_radix(hex, 16)
        {
            for (j, s) in data.split_whitespace().enumerate() {
                bytes[i + j] = u8::from_str_radix(s, 16).unwrap();
            }
        }
    }
    assert_eq!(
        blake3::hash(&bytes).to_string(),
        "63d3234b9669aa6afbf3bd2ee64600755c6cdfb1bffb78361be53c865e449493"
    );
    let (_, idx, record) = example();
    assert_eq!(idx, &bytes[3584..3584 + 243]);
    let mut reader = PartReader::open(Cursor::new(bytes)).unwrap();
    assert_eq!(reader.records(), &[record]);
    assert_eq!(reader.index_source(), IndexSource::Trailer);
    let mut buf = vec![];
    let meta = reader.read_at(1024, 3, &mut buf).unwrap();
    assert_eq!(buf, b"abc");
    assert_eq!((meta.mode, meta.uid, meta.gid), (0o644, 1000, 1000));
}

#[test]
fn damaged_index_recovers_but_data_and_offset_errors_do_not_pass() {
    let (mut bytes, _, row) = example();
    bytes[3584] ^= 1;
    let mut reader = PartReader::open(Cursor::new(&bytes)).unwrap();
    assert_eq!(reader.index_source(), IndexSource::Scan);
    assert_eq!(reader.records(), std::slice::from_ref(&row));
    reader.read_at(row.header_offset, 3, io::sink()).unwrap();
    assert!(reader.read_at(row.header_offset, 2, io::sink()).is_err());
    assert!(reader.read_at(row.data_offset, 3, io::sink()).is_err());
    bytes[1536] ^= 1;
    let mut r = PartReader::open(Cursor::new(&bytes)).unwrap();
    assert!(r.read_at(1024, 3, io::sink()).is_err());
    bytes[1024] ^= 1;
    assert!(PartReader::open(Cursor::new(&bytes)).is_err());
    assert!(PartReader::open(Cursor::new(&bytes[..5000])).is_err());
}

#[test]
fn rejects_unsafe_names_and_invalid_links_and_preserves_failed_writer_state() {
    let mut w = PartWriter::new(CAP, |_| Err(io::Error::other("publication failed"))).unwrap();
    for name in ["", "/abs", "../bad", "a/../b", "a//b", "a/", "./x", "a\0b"] {
        assert!(w.append(name, Metadata::default(), io::empty()).is_err());
    }
    let bad = Metadata {
        kind: Kind::Hardlink("absent".into()),
        ..Default::default()
    };
    assert!(w.append("link", bad, io::empty()).is_err());
    let bad = Metadata {
        sparse: Some(Sparse {
            logical_size: 1,
            extents: vec![],
        }),
        ..Default::default()
    };
    assert!(w.append("sparse", bad, &[1][..]).is_err());
    let row = w
        .append(".xxb/part.json", Metadata::default(), io::empty())
        .unwrap();
    assert_eq!(row.member, Path::new(".xxb/u/.xxb/part.json"));
    assert!(
        w.append(".xxb/part.json", Metadata::default(), io::empty())
            .is_err()
    );
    w.append("full", Metadata::default(), io::repeat(0).take(CAP - 8192))
        .unwrap();
    assert!(
        w.append("next", Metadata::default(), io::repeat(1).take(4096))
            .is_err()
    );
    assert!(w.finish().is_err());
}

#[test]
fn part_boundary_accounts_for_every_header_index_block_and_end_marker() {
    let mut sizes = vec![];
    let mut w = PartWriter::new(CAP, |part| {
        let (bytes, _) = collect(part);
        sizes.push(bytes.len() as u64);
        let mut r = PartReader::open(Cursor::new(bytes))?;
        assert_eq!(r.records().len(), 1);
        assert_eq!(r.index_source(), IndexSource::Trailer);
        r.read_at(1024, CAP, io::sink())?;
        Ok(())
    })
    .unwrap();
    let n = CAP - 4608;
    assert!(
        w.append("too-big", Metadata::default(), io::repeat(1).take(n + 1))
            .is_err()
    );
    let first = w
        .append("large", Metadata::default(), io::repeat(1).take(n))
        .unwrap();
    let next = w.append("small", Metadata::default(), io::empty()).unwrap();
    assert_eq!(first.header_offset, next.header_offset);
    w.finish().unwrap();
    assert_eq!(sizes, [CAP, 4608]);
}

fn tar(tool: &str, args: &[&str], cwd: &Path) -> String {
    let mut cmd = Command::new(tool);
    cmd.current_dir(cwd)
        .env("LC_ALL", "C")
        .env_remove("TAR_OPTIONS");
    if tool == "tar" {
        // GNU tar diagnoses every vendor keyword it doesn't know. Tell it
        // exactly which pax metadata is private, leaving all warnings enabled.
        cmd.arg("--pax-option=delete=XXBACKUP.b3");
    }
    let out = cmd.args(args).output().unwrap();
    assert!(
        out.status.success() && out.stderr.is_empty(),
        "{cmd:?}: {out:?}"
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn stock_tools_select_a_non_utf8_member_by_raw_name() {
    // Stream to stdout so the checkout filesystem need not permit this name.
    let tmp = tempfile::tempdir().unwrap();
    let name = OsString::from_vec(b"file-\xff".to_vec());
    let mut writer = PartWriter::new(CAP, |part| {
        std::fs::write(tmp.path().join("raw.tar"), collect(part).0)
    })
    .unwrap();
    writer
        .append(&name, Metadata::default(), &b"raw"[..])
        .unwrap();
    writer.finish().unwrap();
    for tool in ["tar", "bsdtar"] {
        let mut cmd = Command::new(tool);
        cmd.current_dir(tmp.path())
            .env("LC_ALL", "C")
            .env_remove("TAR_OPTIONS");
        if tool == "tar" {
            cmd.arg("--pax-option=delete=XXBACKUP.b3,delete=hdrcharset");
        }
        let out = cmd
            .args(["-xOf", "raw.tar", "--"])
            .arg(&name)
            .output()
            .unwrap();
        assert!(
            out.status.success() && out.stderr.is_empty(),
            "{cmd:?}: {out:?}"
        );
        assert_eq!(out.stdout, b"raw");
    }
}

#[test]
fn stock_tools_extract_whole_files_chunks_links_sparse_and_index_without_diagnostics() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("part.tar");
    let mut w = PartWriter::new(CAP, |part| {
        let (bytes, idx) = collect(part);
        std::fs::write(&path, bytes)?;
        std::fs::write(tmp.path().join("part.idx"), idx)
    })
    .unwrap();
    let mut rows = vec![];
    for (name, kind, content) in [
        ("dir", Kind::Directory, ""),
        ("dir/a", Kind::File, "hello\n"),
        ("other", Kind::Hardlink("dir/a".into()), ""),
        ("symbolic", Kind::Symlink("dir/a".into()), ""),
    ] {
        let mode = if kind == Kind::Directory {
            0o755
        } else {
            0o644
        };
        rows.push(
            w.append(
                name,
                Metadata {
                    kind,
                    mode,
                    ..Default::default()
                },
                content.as_bytes(),
            )
            .unwrap(),
        );
    }
    let chunk = w.append_chunk(&b"chunk"[..]).unwrap();
    assert_eq!(
        chunk.member,
        Path::new(".xxb/c").join(blake3::hash(b"chunk").to_string())
    );
    rows.push(chunk.clone());
    let long = format!("dir/{}", "n".repeat(180));
    rows.push(w.append(&long, Metadata::default(), &b"long"[..]).unwrap());
    let mut short = vec![0; 2048];
    short[..3].copy_from_slice(b"abc");
    short[100] = 7;
    short[1024..1029].copy_from_slice(b"12345");
    rows.push(
        w.append(
            "short-runs",
            Metadata {
                sparse: Some(Sparse {
                    logical_size: 2048,
                    extents: vec![0..3, 100..101, 1024..1029],
                }),
                ..Default::default()
            },
            &short[..],
        )
        .unwrap(),
    );
    let mut sparse = vec![0; 16384];
    sparse[4096..8192].fill(1);
    sparse[12288..12800].fill(2);
    let map = Sparse {
        logical_size: 16384,
        extents: vec![4096..8192, 12288..12800],
    };
    rows.push(
        w.append(
            "holes",
            Metadata {
                sparse: Some(map.clone()),
                ..Default::default()
            },
            &sparse[..],
        )
        .unwrap(),
    );
    w.finish().unwrap();
    let mut r = PartReader::open(std::fs::File::open(&path).unwrap()).unwrap();
    assert_eq!(r.records(), rows);
    assert_eq!(r.index_source(), IndexSource::Trailer);
    for row in &rows {
        let mut buf = vec![];
        let m = r.read_at(row.header_offset, CAP, &mut buf).unwrap();
        if row.member == Path::new("holes") {
            assert_eq!(buf, sparse);
            assert_eq!(m.sparse, Some(map.clone()));
        }
    }
    for tool in ["tar", "bsdtar"] {
        let dest = tmp.path().join(tool);
        std::fs::create_dir(&dest).unwrap();
        let listing = tar(
            tool,
            if tool == "tar" {
                &["-tvRf", "../part.tar"]
            } else {
                &["-tf", "../part.tar"]
            },
            &dest,
        );
        for row in &rows {
            let name = row.member.to_str().unwrap();
            assert!(listing.contains(name), "{listing}");
            if tool == "tar" {
                let prefix = format!("block {}:", row.header_offset / 512);
                assert!(
                    listing
                        .lines()
                        .any(|line| line.starts_with(&prefix) && line.contains(name)),
                    "{prefix} {name}\n{listing}"
                );
            }
        }
        tar(tool, &["-xpf", "../part.tar"], &dest);
        let read = |name: &Path| std::fs::read(dest.join(name)).unwrap();
        assert_eq!(read(Path::new("dir/a")), b"hello\n");
        assert_eq!(read(Path::new(&long)), b"long");
        assert_eq!(read(&chunk.member), b"chunk");
        assert_eq!(read(Path::new("holes")), sparse);
        assert_eq!(read(Path::new("short-runs")), short);
        assert_eq!(
            std::fs::read_link(dest.join("symbolic")).unwrap(),
            Path::new("dir/a")
        );
        assert_eq!(
            std::fs::metadata(dest.join("other")).unwrap().ino(),
            std::fs::metadata(dest.join("dir/a")).unwrap().ino()
        );
        assert_eq!(
            read(Path::new(".xxb/part.json")),
            read(Path::new("../part.idx"))
        );
    }
}

#[test]
fn metadata_roundtrip_and_non_utf8_pax() {
    let mut meta = Metadata {
        mode: 0o4751,
        mtime_ns: -1_234_567_890,
        uid: u32::MAX,
        gid: 34567890,
        uname: Some("user".into()),
        gname: Some("verylonggroup".repeat(4).into()),
        acl_access: Some("user::rwx,group::r-x,other::--x".into()),
        ..Default::default()
    };
    meta.xattrs.insert("user.binary".into(), vec![0, 10, 255]);
    meta.xattrs.insert(
        "security.selinux".into(),
        b"system_u:object_r:tmp_t:s0".to_vec(),
    );
    let mut expected = vec![];
    let mut sample = None;
    let mut w = PartWriter::new(CAP, |p| {
        sample = Some(collect(p));
        Ok(())
    })
    .unwrap();
    for (i, kind) in [
        Kind::File,
        Kind::Fifo,
        Kind::Char { major: 1, minor: 3 },
        Kind::Block { major: 8, minor: 1 },
    ]
    .into_iter()
    .enumerate()
    {
        let mut m = meta.clone();
        m.kind = kind;
        w.append(
            OsString::from_vec(vec![b'x', 0xff, b'0' + i as u8]),
            m.clone(),
            io::empty(),
        )
        .unwrap();
        expected.push(m);
    }
    w.finish().unwrap();
    let (tar, idx) = sample.unwrap();
    assert!(String::from_utf8(idx).unwrap().contains("\"b64\""));
    let mut reader = PartReader::open(Cursor::new(tar)).unwrap();
    for (i, row) in reader.records().to_vec().iter().enumerate() {
        let actual = reader.read_at(row.header_offset, CAP, io::sink()).unwrap();
        assert_eq!(actual, expected[i]);
    }
}

proptest! {
    #[test]
    fn random_trees_round_trip(tree in prop::collection::btree_map(
        (0u8..10,prop::collection::vec(1u8..=255,1..35).prop_filter("component", |s|!s.contains(&b'/') && !matches!(&s[..],b"."|b".."))),
        prop::collection::vec(any::<u8>(),0..2048),1..12)) {
        let mut part=None;
        let mut w=PartWriter::new(CAP,|p|{part=Some(collect(p)); Ok(())}).unwrap();
        let mut expected=vec![];
        let mut prev=None;
        for ((dir,name),bytes) in tree{
            let root=PathBuf::from(format!("d{dir}"));
            if prev!=Some(dir){
                let meta=Metadata{kind:Kind::Directory,mode:0o750,..Default::default()};
                let row=w.append(&root,meta.clone(),io::empty()).unwrap();
                expected.push((row,meta,vec![]));
                prev=Some(dir);
            }
            let path=root.join(OsString::from_vec(name));
            let row=w.append(&path,Metadata::default(),&bytes[..]).unwrap();
            prop_assert_eq!(&row.member,&stored_path(&path).unwrap());
            expected.push((row,Metadata::default(),bytes));
        }
        w.finish().unwrap();
        let (bytes,_)=part.unwrap();
        let mut reader=PartReader::open(Cursor::new(bytes)).unwrap();
        prop_assert_eq!(reader.index_source(),IndexSource::Trailer);
        prop_assert_eq!(reader.records().len(),expected.len());
        for (row,meta,content) in expected.into_iter().rev(){
            let mut buf=vec![];
            let actual=reader.read_at(row.header_offset,CAP,&mut buf).unwrap();
            prop_assert_eq!(actual,meta);
            prop_assert_eq!(buf,content);
        }
    }
}

#[test]
fn reads_a_multi_window_index_and_seeks_over_unrequested_payloads() {
    let mut bytes = Vec::new();
    let mut w = PartWriter::new(CAP, |part| {
        let (tar, idx) = collect(part);
        assert!(idx.len() > 64 * 1024);
        bytes = tar;
        Ok(())
    })
    .unwrap();
    w.append("large", Metadata::default(), io::repeat(42).take(2 << 20))
        .unwrap();
    for n in 0..350 {
        w.append(
            format!("file-{n}"),
            Metadata::default(),
            &n.to_string().into_bytes()[..],
        )
        .unwrap();
    }
    w.finish().unwrap();

    // The reader may seek, but neither opening nor a late read should ever
    // touch an earlier file's data, even when the index has to be rebuilt.
    struct Guard(Cursor<Vec<u8>>);
    impl Read for Guard {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let pos = self.0.position();
            let n = self.0.read(buf)?;
            assert!(
                pos + n as u64 <= 1536 || pos >= 1536 + (2 << 20),
                "read at {pos}"
            );
            Ok(n)
        }
    }
    impl io::Seek for Guard {
        fn seek(&mut self, from: io::SeekFrom) -> io::Result<u64> {
            self.0.seek(from)
        }
    }
    for source in [IndexSource::Trailer, IndexSource::Scan] {
        let mut r = PartReader::open(Guard(Cursor::new(bytes))).unwrap();
        assert_eq!(r.index_source(), source);
        assert_eq!(r.records().len(), 351);
        let row = r.records().last().unwrap().clone();
        let mut content = vec![];
        r.read_at(row.header_offset, 3, &mut content).unwrap();
        assert_eq!(content, b"349");
        bytes = r.into_inner().0.into_inner();
        let last_block = bytes.len() - 1536;
        bytes[last_block] ^= 1;
    }
}

#[test]
fn rejects_a_future_version_even_with_correct_checksum() {
    let (mut tar, sidecar, _) = example();
    let index = &mut tar[3584..3584 + sidecar.len()];
    assert!(index.starts_with(br#"{"format":1,"#));
    index[10] = b'2';
    let digest = blake3::hash(index).to_string();
    let offset = 2560 + b"80 XXBACKUP.b3=".len();
    tar[offset..offset + 64].copy_from_slice(digest.as_bytes());
    assert!(
        matches!(PartReader::open(Cursor::new(tar)),Err(e) if e.kind()==io::ErrorKind::Unsupported)
    );
}

#[test]
fn missing_trailer_can_be_scanned_without_treating_embedded_tar_as_an_index() {
    let (payload, _, _) = example();
    let mut archive = None;
    let mut w = PartWriter::new(CAP, |part| {
        archive = Some(collect(part));
        Ok(())
    })
    .unwrap();
    let row = w
        .append("nested.tar", Metadata::default(), &payload[..])
        .unwrap();
    w.finish().unwrap();
    let (mut tar, _) = archive.unwrap();
    tar.truncate(row.data_offset as usize + payload.len());
    tar.extend_from_slice(&[0; 1024]);
    let mut r = PartReader::open(Cursor::new(tar)).unwrap();
    assert_eq!(r.index_source(), IndexSource::Scan);
    assert_eq!(r.records(), std::slice::from_ref(&row));
    let mut recovered = vec![];
    r.read_at(row.header_offset, CAP, &mut recovered).unwrap();
    assert_eq!(recovered, payload);
}

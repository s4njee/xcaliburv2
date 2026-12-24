//! Tars that are written member by member, and members that are read by their offset.

use std::ffi::OsStr;
use std::fs;
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use xc_core::archive::Format;
use xc_core::codec::Filter;
use xc_core::job::{self, Create, Request};
use xc_core::progress::Progress;
use xc_core::stream::frame::{FrameSettings, FramedEncoder, SeekableDecoder};
use xc_core::stream::meta::{Keep, MemberKind, MemberMeta, Timestamp};
use xc_core::stream::tap::{Blake3, Sha256, Tap};
use xc_core::stream::tar::{MemberReader, MemberRecord, SourceStatus, TarWriter};
use xc_core::stream::walk::WalkItem;
use xc_core::{ErrorKind, Result};

fn member(path: &str, kind: MemberKind) -> MemberMeta {
    MemberMeta::new(path, kind)
}

fn file(path: &str, size: u64) -> MemberMeta {
    let mut meta = member(path, MemberKind::File);
    meta.size = size;
    meta
}

/// Every member of `tar`, with its contents, in order.
fn members(tar: &[u8]) -> Vec<(MemberMeta, Vec<u8>)> {
    let mut all = Vec::new();
    let mut at = 0;
    while let Some((meta, mut reader)) = MemberReader::next(Cursor::new(tar), at).unwrap() {
        let mut contents = Vec::new();
        reader.read_to_end(&mut contents).unwrap();
        at = reader.end();
        all.push((meta, contents));
    }
    all
}

/// A tar of `metas` with contents that say which member they are of.
fn write(metas: &[MemberMeta]) -> (Vec<u8>, Vec<MemberRecord>) {
    let mut tar = TarWriter::new(Vec::new());
    let records = metas
        .iter()
        .map(|meta| tar.append(meta, io::repeat(b'x'), &mut ()).unwrap())
        .collect();
    (tar.finish().unwrap(), records)
}

#[test]
fn whatever_a_member_is_comes_back_from_the_tar() {
    let mut full = file("with everything", 700);
    full.mode = 0o6751;
    full.uid = 3_000_000_000;
    full.gid = 12;
    full.user = Some("jürgen".into());
    full.group = Some(b"a group whose name has more than thirty two bytes".to_vec());
    full.modified = Some(Timestamp {
        seconds: -5,
        nanos: 123_456_789,
    });
    full.accessed = Some(Timestamp {
        seconds: 1 << 40,
        nanos: 0,
    });
    full.changed = Some(Timestamp {
        seconds: 7,
        nanos: 1,
    });
    full.created = Some(Timestamp {
        seconds: 6,
        nanos: 999_999_999,
    });
    full.xattrs
        .insert(b"user.binary".to_vec(), vec![0, 10, 61, 255]);
    full.xattrs.insert(b"user.empty".to_vec(), vec![]);
    full.acl = Some(b"user::rw-\nuser:5:r--\ngroup::r--\nmask::r--\nother::---".to_vec());
    full.selinux = Some(b"system_u:object_r:etc_t:s0".to_vec());
    full.flags = Some(b"nodump".to_vec());
    full.add_record("ACME.digest", *b"a\nb=c\0").unwrap();

    let long = "long/".repeat(40) + "name";
    let odd = PathBuf::from(OsStr::from_bytes(b"not \xff utf-8"));
    let mut folder = member(&long, MemberKind::Directory);
    folder.default_acl = Some(b"user::rwx\ngroup::r-x\nother::r-x".to_vec());
    let metas = [
        full,
        folder,
        file(&long, 0),
        MemberMeta::new(&odd, MemberKind::Symlink(odd.clone())),
        member(
            "link",
            MemberKind::Symlink((long.clone() + "/target").into()),
        ),
        member("hard", MemberKind::Hardlink("with everything".into())),
        member("pipe", MemberKind::Fifo),
        member("null", MemberKind::CharacterDevice { major: 1, minor: 3 }),
        member(
            "disk",
            MemberKind::BlockDevice {
                major: 259,
                minor: 5_000_000,
            },
        ),
    ];
    let (tar, records) = write(&metas);
    let read = members(&tar);
    assert_eq!(read.len(), metas.len());
    for ((wrote, (meta, contents)), record) in metas.iter().zip(&read).zip(&records) {
        let mut wrote = wrote.clone();
        // A tar always has a time.
        wrote.modified.get_or_insert(Timestamp {
            seconds: 0,
            nanos: 0,
        });
        assert_eq!(*meta, wrote);
        assert_eq!(contents.len() as u64, meta.size);
        assert_eq!(
            record.data_offset + record.stored_size.next_multiple_of(512),
            record.end
        );
        // It can be stored elsewhere too.
        let json = serde_json::to_string(record).unwrap();
        assert_eq!(
            serde_json::from_str::<MemberRecord>(&json).unwrap(),
            *record
        );
    }
}

/// A folder with a bit of everything that a test may make.
fn tree() -> tempfile::TempDir {
    let work = tempfile::tempdir().unwrap();
    let root = work.path().join("t");
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::write(root.join("a"), "contents of a").unwrap();
    fs::write(root.join("empty"), "").unwrap();
    fs::write(root.join("sub").join("n".repeat(150)), vec![7; 100_000]).unwrap();
    fs::set_permissions(root.join("a"), fs::Permissions::from_mode(0o640)).unwrap();
    symlink("../a", root.join("sub/link")).unwrap();
    fs::hard_link(root.join("a"), root.join("same")).unwrap();
    let mut holes = fs::File::create(root.join("holes")).unwrap();
    holes.write_all(b"start").unwrap();
    holes.seek(SeekFrom::Start(4 << 20)).unwrap();
    holes.write_all(b"middle").unwrap();
    holes.set_len(9 << 20).unwrap();
    let _ = xattr::set(root.join("a"), "user.note", b"hello");
    work
}

const TREE: [&str; 8] = [
    "t",
    "t/a",
    "t/empty",
    "t/holes",
    "t/same",
    "t/sub",
    "t/sub/link",
    "",
];

fn paths() -> Vec<String> {
    let mut paths: Vec<_> = TREE.iter().map(|path| (*path).to_owned()).collect();
    *paths.last_mut().unwrap() = format!("t/sub/{}", "n".repeat(150));
    paths
}

/// The tree written item by item, with a digest of every member.
fn write_tree(root: &Path) -> (Vec<u8>, Vec<(MemberRecord, blake3::Hash)>) {
    let mut tar = TarWriter::new(Vec::new());
    let records = paths()
        .iter()
        .map(|path| {
            let item = WalkItem::new(root.join(path), path, Keep::Everyday).unwrap();
            let mut hash = Blake3::new();
            let record = tar.append_file(&item, &mut hash).unwrap();
            assert_eq!(record.source, SourceStatus::Consistent);
            (record, Tap::finish(hash))
        })
        .collect();
    (tar.finish().unwrap(), records)
}

#[test]
fn files_are_described_as_on_disk_and_hashed_with_their_holes() {
    let work = tree();
    let (tar, records) = write_tree(work.path());
    let read = members(&tar);
    for ((meta, contents), (record, digest)) in read.iter().zip(&records) {
        let mut wrote = record.meta.clone();
        assert!(wrote.identity.take().is_some());
        assert_eq!(*meta, wrote);
        assert_eq!(blake3::hash(contents), *digest);
        if meta.kind == MemberKind::File {
            assert!(fs::read(work.path().join(&meta.path)).unwrap() == *contents);
        }
    }
    let same = &records[4].0;
    assert_eq!(same.meta.kind, MemberKind::Hardlink("t/a".into()));
    assert_eq!(same.stored_size, 0);
    if records[3].0.meta.data.is_some() {
        assert!(records[3].0.stored_size < 1 << 20);
        assert_eq!(records[3].0.meta.size, 9 << 20);
    }
}

#[test]
fn it_is_the_tar_that_xc_makes() {
    let work = tree();
    let archive = work.path().join("a.tar");
    let request = Request::Create(Create {
        archive: archive.clone(),
        sources: vec![work.path().join("t")],
        format: Some(Format::Tar(Filter::None)),
        level: None,
        overwrite: false,
    });
    job::run(&request, None, &Progress::default()).unwrap();
    let made = fs::read(archive).unwrap();
    let mut tar = TarWriter::new(Vec::new());
    let mut from = 0;
    while let Some((meta, mut reader)) = MemberReader::next(Cursor::new(&made), from).unwrap() {
        let record = tar.append(&meta, &mut reader, &mut ()).unwrap();
        assert_eq!((record.offset, record.end), (from, reader.end()));
        from = record.end;
    }
    let again = tar.finish().unwrap();
    let differs = made.iter().zip(&again).position(|(a, b)| a != b);
    assert_eq!(differs, None);
    assert!(made[again.len()..].iter().all(|byte| *byte == 0));
}

fn installed(program: &str) -> bool {
    Command::new(program).arg("--version").output().is_ok()
}

#[test]
fn stock_tar_extracts_it() {
    let work = tree();
    let (tar, _) = write_tree(work.path());
    for program in ["gtar", "tar", "bsdtar"] {
        if !installed(program) {
            continue;
        }
        let out = tempfile::tempdir().unwrap();
        fs::write(out.path().join("a.tar"), &tar).unwrap();
        let output = Command::new(program)
            .args(["-xf", "a.tar"])
            .current_dir(&out)
            .output()
            .unwrap();
        assert!(output.status.success(), "{program}: {output:?}");
        for path in paths() {
            let (was, is) = (work.path().join(&path), out.path().join(&path));
            let (before, after) = (
                fs::symlink_metadata(&was).unwrap(),
                fs::symlink_metadata(&is).unwrap(),
            );
            assert_eq!(before.mode(), after.mode(), "{program} {path}");
            assert_eq!(before.mtime(), after.mtime(), "{program} {path}");
            if before.is_file() {
                assert!(
                    fs::read(&was).unwrap() == fs::read(&is).unwrap(),
                    "{program} {path}"
                );
            }
        }
        assert_eq!(fs::metadata(out.path().join("t/a")).unwrap().nlink(), 2);
    }
}

#[test]
fn holes_that_do_not_fit_blocks_survive_other_programs() {
    let mut contents = vec![0; 20_000];
    // Pieces of odd sizes, two that share a block, and one that touches the next.
    let ranges = [
        3..10,
        700..1300,
        1301..1400,
        5000..5512,
        9000..9001,
        19_990..19_999,
    ];
    for range in &ranges {
        contents[range.clone()].fill(b'd');
    }
    let mut meta = file("holes", contents.len() as u64);
    meta.data = Some(
        ranges
            .iter()
            .map(|range| range.start as u64..range.end as u64)
            .collect(),
    );
    let mut tar = TarWriter::new(Vec::new());
    let mut hash = Sha256::default();
    let record = tar.append(&meta, &contents[..], &mut hash).unwrap();
    assert!(record.stored_size < 5000);
    let digest: [u8; 32] = Tap::finish(hash).into();
    assert_eq!(
        digest[..],
        <sha2::Sha256 as sha2::Digest>::digest(&contents)[..]
    );
    tar.append_bytes("after", b"after").unwrap();
    let tar = tar.finish().unwrap();
    assert!(members(&tar)[0].1 == contents);

    let mut reader = MemberReader::at(Cursor::new(&tar), 0).unwrap().1;
    for (start, len) in [(0, 20), (690, 700), (1299, 3), (19_000, 1000), (4990, 600)] {
        reader.seek(SeekFrom::Start(start)).unwrap();
        let mut read = vec![1; len];
        reader.read_exact(&mut read).unwrap();
        assert!(read == contents[start as usize..][..len], "{start}");
    }

    for program in ["gtar", "tar", "bsdtar"] {
        if installed(program) {
            let out = tempfile::tempdir().unwrap();
            fs::write(out.path().join("a.tar"), &tar).unwrap();
            let status = Command::new(program)
                .args(["-xf", "a.tar"])
                .current_dir(&out)
                .status()
                .unwrap();
            assert!(status.success());
            assert!(
                fs::read(out.path().join("holes")).unwrap() == contents,
                "{program}"
            );
            assert_eq!(fs::read(out.path().join("after")).unwrap(), b"after");
        }
    }

    // Data in a hole would be lost.
    let mut tar = TarWriter::new(Vec::new());
    let error = tar.append(&meta, io::repeat(1), &mut ()).unwrap_err();
    assert_eq!(error.kind(), &ErrorKind::InvalidRequest);
    let error = tar.append_bytes("next", b"").unwrap_err();
    assert_eq!(error.kind(), &ErrorKind::InvalidRequest);
    assert!(tar.finish().is_err());
}

#[test]
fn an_offset_where_no_member_starts_is_an_error() {
    let (tar, records) = write(&[
        file("one", 3000),
        file(&"long".repeat(40), 5),
        file("three", 0),
    ]);
    let starts: Vec<_> = records.iter().map(|record| record.offset).collect();
    // A long name has a header of its own, and the member's comes after that.
    let inner = records[1].data_offset - 512;
    for offset in (0..tar.len() as u64 + 600).step_by(64) {
        let result = MemberReader::at(Cursor::new(&tar), offset);
        if starts.contains(&offset) || offset == inner {
            result.unwrap();
        } else {
            let error = result.unwrap_err();
            assert!(
                matches!(
                    error.kind(),
                    ErrorKind::Corrupt { .. } | ErrorKind::Truncated
                ),
                "{offset}: {error:?}"
            );
        }
    }
}

/// Gives `left` bytes, and then `end`.
struct Failing(usize, Option<io::ErrorKind>);

impl Read for Failing {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let count = self.0.min(buf.len()).min(1000);
        if count == 0 {
            return self.1.map_or(Ok(0), |kind| Err(kind.into()));
        }
        buf[..count].fill(b'g');
        self.0 -= count;
        Ok(count)
    }
}

#[test]
fn a_source_that_fails_leaves_zeros_and_a_good_tar() {
    let mut tar = TarWriter::new(Vec::new());
    let short = tar
        .append(&file("short", 5000), Failing(1500, None), &mut ())
        .unwrap();
    assert_eq!(short.source, SourceStatus::Shrunk { read: 1500 });
    let mut hash = Blake3::new();
    let error = Some(io::ErrorKind::HostUnreachable);
    let bad = tar
        .append(&file("bad", 5000), Failing(20, error), &mut hash)
        .unwrap();
    assert!(matches!(
        bad.source,
        SourceStatus::Unreadable { read: 20, .. }
    ));
    // What is wrong with a description is known before anything is written.
    let mut wrong = member("folder", MemberKind::Directory);
    wrong.size = 1;
    assert!(tar.append(&wrong, io::empty(), &mut ()).is_err());
    assert_eq!(tar.position(), bad.end);
    tar.append_bytes("after", b"after").unwrap();
    let read = members(&tar.finish().unwrap());
    assert_eq!(read[0].1[1499..1501], [b'g', 0]);
    assert_eq!(read[1].1, [vec![b'g'; 20], vec![0; 4980]].concat());
    assert_eq!(Tap::finish(hash), blake3::hash(&read[1].1));
    assert_eq!(read[2].1, b"after");
}

/// Changes a file while it is read, as often as it may.
struct Meddler<'a, F>(&'a std::cell::Cell<usize>, F);

impl<F: Fn()> Tap for Meddler<'_, F> {
    type Digest = ();
    fn update(&mut self, _: &[u8]) {
        if self.0.get() > 0 {
            self.0.set(self.0.get() - 1);
            self.1();
        }
    }
    fn finish(self) {}
}

#[test]
fn a_file_that_changes_is_told_and_can_be_written_again() {
    let work = tempfile::tempdir().unwrap();
    let path = work.path().join("log");
    let fresh = || fs::write(&path, vec![b'a'; 400_000]).unwrap();
    let append = || {
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(b"more").unwrap();
    };
    let truncate = || {
        let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(200_000).unwrap();
    };
    let once = || std::cell::Cell::new(1);

    fresh();
    let item = WalkItem::new(&path, "log", Keep::None).unwrap();
    let mut tar = TarWriter::new(Vec::new());
    let record = tar
        .append_file(&item, &mut Meddler(&once(), append))
        .unwrap();
    assert_eq!(record.source, SourceStatus::Changed);
    fresh();
    let record = tar
        .append_file(&item, &mut Meddler(&once(), truncate))
        .unwrap();
    assert_eq!(record.source, SourceStatus::Shrunk { read: 200_000 });

    fresh();
    let left = once();
    let before = tar.position();
    let (record, ()) = tar
        .append_file_again(&item, 3, || Meddler(&left, append))
        .unwrap();
    assert_eq!(record.source, SourceStatus::Consistent);
    assert_eq!(record.meta.size, 400_004);
    assert!(record.offset > before, "the first try is there too");

    // One that changed since it was found is described as it is.
    fs::write(&path, "new").unwrap();
    let record = tar.append_file(&item, &mut ()).unwrap();
    assert_eq!(
        (record.meta.size, record.source),
        (3, SourceStatus::Consistent)
    );
    // One that is gone, or is no file anymore, leaves the tar as it is.
    fs::remove_file(&path).unwrap();
    assert!(tar.append_file(&item, &mut ()).is_err());
    fs::create_dir(&path).unwrap();
    assert_eq!(
        tar.append_file(&item, &mut ()).unwrap_err().kind(),
        &ErrorKind::SourceChanged
    );
    assert_eq!(members(&tar.finish().unwrap()).len(), 5);
}

#[test]
fn a_member_is_read_from_the_middle_of_frames() -> Result<()> {
    let mut settings = FrameSettings::new(Filter::Zstd);
    settings.frame_size = Some(64 << 10);
    let mut tar = TarWriter::new(FramedEncoder::new(Vec::new(), settings)?);
    let mut records = Vec::new();
    for number in 0..100u8 {
        let contents = vec![number; 50_000];
        records.push(tar.append_bytes(format!("m{number}"), &contents)?);
    }
    let (compressed, _) = tar.finish()?.finish()?;
    let mut decoder = SeekableDecoder::open(Cursor::new(compressed), Filter::Zstd)?;
    for number in [70, 3, 99] {
        let (meta, mut member) = MemberReader::at(decoder, records[number].offset)?;
        assert_eq!(meta, records[number].meta);
        let mut contents = Vec::new();
        member.read_to_end(&mut contents)?;
        assert!(contents == vec![number as u8; 50_000]);
        decoder = member.into_inner();
    }
    assert!(decoder.frames_decoded() <= 6);
    Ok(())
}

#[test]
fn records_of_the_callers_own_need_a_vendor() {
    let mut meta = file("a", 0);
    for name in [
        "path",
        "GNU.sparse.name",
        "SCHILY.xattr.user.a",
        "LIBARCHIVE.x",
        "RHT.security.selinux",
        "digest",
        "acme.digest",
        "ACME.",
        ".x",
        "ACME.a=b",
        "ACME.a\nb",
        "",
    ] {
        let error = meta.add_record(name, "x").unwrap_err();
        assert_eq!(error.kind(), &ErrorKind::InvalidRequest, "{name}");
    }
    meta.add_record("XB.blake3", "x").unwrap();
    // Nor does it work without asking.
    meta.records.insert(b"path".to_vec(), b"other".to_vec());
    let error = TarWriter::new(Vec::new())
        .append(&meta, io::empty(), &mut ())
        .unwrap_err();
    assert_eq!(error.kind(), &ErrorKind::InvalidRequest);
}

#[test]
fn a_volume_label_and_global_records_are_no_members() {
    let (tar, _) = write(&[file("a", 5)]);
    let mut label = tar::Header::new_gnu();
    label.set_entry_type(tar::EntryType::new(b'V'));
    label.set_path("a label").unwrap();
    label.set_size(0);
    label.set_cksum();
    let mut global = tar::Header::new_ustar();
    global.set_entry_type(tar::EntryType::XGlobalHeader);
    global.set_path("global").unwrap();
    let records = b"17 comment=hello\n";
    global.set_size(records.len() as u64);
    global.set_cksum();
    let mut block = records.to_vec();
    block.resize(512, 0);
    for before in [
        label.as_bytes().to_vec(),
        [global.as_bytes(), &block[..]].concat(),
    ] {
        let (meta, mut reader) =
            MemberReader::at(Cursor::new([before, tar.clone()].concat()), 0).unwrap();
        let mut read = Vec::new();
        reader.read_to_end(&mut read).unwrap();
        assert_eq!((meta.path.to_str(), &read[..]), (Some("a"), &b"xxxxx"[..]));
    }
}

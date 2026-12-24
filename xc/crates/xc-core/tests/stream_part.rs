//! Archives in parts.

use std::fs;
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use xc_core::cancel::{self, CancelToken};
use xc_core::codec::Filter;
use xc_core::stream::frame::{FrameSettings, SeekableDecoder};
use xc_core::stream::meta::{Keep, MemberKind, MemberMeta};
use xc_core::stream::part::{
    FilePart, FinishedPart, PartRecord, PartSettings, PartSink, PartWriter, SpannedReader,
};
use xc_core::stream::tap::{Blake3, Tap};
use xc_core::stream::tar::MemberReader;
use xc_core::stream::walk::WalkItem;
use xc_core::{ErrorKind, Result};

const TARGET: u64 = 100_000;

fn settings(filter: Filter) -> PartSettings {
    let mut frames = FrameSettings::new(filter);
    frames.frame_size = Some(20_000);
    PartSettings::new(frames, TARGET)
}

/// Contents that differ from place to place, and compress a little.
fn contents(seed: usize, len: usize) -> Vec<u8> {
    (0..len)
        .map(|n| ((n / 3 * 7 + seed) % 251) as u8 ^ (n >> 9) as u8)
        .collect()
}

fn unpacked(filter: Filter, part: &[u8]) -> Vec<u8> {
    let mut tar = Vec::new();
    filter.reader(part).unwrap().read_to_end(&mut tar).unwrap();
    tar
}

fn names(tar: &[u8]) -> Vec<PathBuf> {
    let (mut names, mut at) = (Vec::new(), 0);
    while let Some((meta, reader)) = MemberReader::next(Cursor::new(tar), at).unwrap() {
        names.push(meta.path);
        at = reader.end();
    }
    assert_eq!(
        tar.len() as u64,
        at + 1024,
        "the end of the archive follows"
    );
    names
}

#[test]
fn every_part_is_an_archive_with_a_trailer() {
    for filter in [Filter::Zstd, Filter::Xz, Filter::None] {
        let mut parts = PartWriter::new(settings(filter), |_| Ok(Vec::new())).trailer(|part| {
            let text = format!("{} has {} members", part.number, part.members);
            let meta = MemberMeta::new(".list", MemberKind::File);
            Ok(vec![(meta, text.into_bytes())])
        });
        let mut records = Vec::new();
        for (number, len) in [30_000, 30_000, 45_000, 0, 250_000, 10, 97_000, 98_400]
            .into_iter()
            .enumerate()
        {
            let data = contents(number, len);
            records.push((
                parts.append_bytes(format!("m{number}"), &data).unwrap(),
                data,
            ));
        }
        assert_eq!(parts.part(), 4);
        let finished = parts.finish().unwrap();
        let tars: Vec<_> = finished
            .iter()
            .map(|part| unpacked(filter, &part.sink))
            .collect();
        let listed: Vec<_> = tars.iter().map(|tar| names(tar)).collect();
        let expected: [&[&str]; 5] = [
            &["m0", "m1", ".list"],
            &["m2", "m3", ".list"],
            &["m4", ".list"],
            &["m5", "m6", ".list"],
            &["m7", ".list"],
        ];
        for ((part, names), expected) in finished.iter().zip(&listed).zip(expected) {
            assert_eq!(
                names,
                &expected.iter().map(PathBuf::from).collect::<Vec<_>>()
            );
            assert_eq!(part.members, expected.len() as u64 - 1);
            assert!(part.complete);
            assert_eq!(part.compressed_size, part.sink.len() as u64);
            assert_eq!(part.table.uncompressed_size(), part.size);
            assert_eq!(part.size, tars[part.number as usize].len() as u64);
        }
        for (record, data) in records {
            let tar = &tars[record.part as usize];
            let (meta, mut reader) =
                MemberReader::at(Cursor::new(tar), record.member.offset).unwrap();
            assert_eq!(meta, record.member.meta);
            assert_eq!(reader.end(), record.member.end);
            let mut read = Vec::new();
            reader.read_to_end(&mut read).unwrap();
            assert!(read == data);
            assert!(record.segments.is_empty());
        }
    }
}

#[test]
fn a_part_can_end_early_or_by_its_compressed_size() {
    let mut parts = PartWriter::new(settings(Filter::Zstd), |_| Ok(Vec::new()));
    parts.roll().unwrap();
    parts.append_bytes("a", b"a").unwrap();
    parts.set_level(9).unwrap();
    parts.cut().unwrap();
    parts.roll().unwrap();
    parts.roll().unwrap();
    assert_eq!(parts.take_finished().len(), 1);
    parts.append_bytes("b", b"b").unwrap();
    assert!(parts.set_level(77).is_err());
    let rest = parts.finish().unwrap();
    assert_eq!((rest.len(), rest[0].number), (1, 1));

    // Zeros take no room, so they all fit.
    let mut by_size = settings(Filter::None);
    by_size.target = u64::MAX;
    by_size.compressed_target = Some(50_000);
    let mut parts = PartWriter::new(by_size, |_| Ok(Vec::new()));
    for number in 0..6 {
        parts
            .append_bytes(format!("{number}"), &[1; 20_000])
            .unwrap();
    }
    let members: Vec<_> = parts
        .finish()
        .unwrap()
        .iter()
        .map(|part| part.members)
        .collect();
    assert_eq!(members, [3, 3]);

    let none = PartWriter::new(settings(Filter::Zstd), |_| -> io::Result<Vec<u8>> {
        panic!()
    });
    assert!(none.finish().unwrap().is_empty());
}

#[test]
fn links_stay_in_their_part() {
    let work = tempfile::tempdir().unwrap();
    let disk = |name: &str| work.path().join(name);
    fs::write(disk("a"), contents(1, 40_000)).unwrap();
    fs::write(disk("other"), contents(2, 60_000)).unwrap();
    for name in ["b", "c", "d"] {
        fs::hard_link(disk("a"), disk(name)).unwrap();
    }
    let mut parts = PartWriter::new(settings(Filter::None), |_| Ok(Vec::new()));
    let mut add = |name: &str| {
        let item = WalkItem::new(disk(name), name, Keep::None).unwrap();
        let record = parts.append_file(&item, &mut ()).unwrap();
        (record.part, record.member.meta.kind)
    };
    let link = |to: &str| MemberKind::Hardlink(to.into());
    assert_eq!(add("a"), (0, MemberKind::File));
    assert_eq!(add("b"), (0, link("a")));
    assert_eq!(add("other"), (1, MemberKind::File));
    assert_eq!(add("c"), (2, MemberKind::File));
    assert_eq!(add("d"), (2, link("c")));
}

/// A part in a file that fails after some more writes, or when it is finished.
struct Faulty<'a>(FilePart, &'a AtomicUsize);

impl Faulty<'_> {
    fn step(&self) -> io::Result<()> {
        match self.1.load(Relaxed) {
            0 => Err(io::Error::other("the disk is on fire")),
            left => {
                self.1.store(left - 1, Relaxed);
                Ok(())
            }
        }
    }
}

impl Write for Faulty<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.step()?;
        self.0.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl PartSink for Faulty<'_> {
    type Done = PathBuf;
    fn commit(self) -> io::Result<PathBuf> {
        self.step()?;
        self.0.commit()
    }
}

/// Everything in `folder` is a whole archive.
fn check_folder(folder: &Path, filter: Filter) -> usize {
    let mut count = 0;
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        assert!(path.extension().is_some(), "{path:?} was left behind");
        names(&unpacked(filter, &fs::read(path).unwrap()));
        count += 1;
    }
    count
}

#[test]
fn a_fault_never_leaves_half_a_part() {
    for filter in [Filter::Zstd, Filter::None] {
        let mut whole = false;
        for steps in 0.. {
            let work = tempfile::tempdir().unwrap();
            let left = AtomicUsize::new(steps);
            let mut parts = PartWriter::new(settings(filter), |number| {
                Ok(Faulty(
                    FilePart::create(work.path().join(format!("{number}.part")))?,
                    &left,
                ))
            });
            let mut write = || -> Result<()> {
                for number in 0..6 {
                    parts.append_bytes(format!("m{number}"), &contents(number, 45_000))?;
                }
                Ok(())
            };
            let result = write();
            if result.is_err() {
                // It doesn't recover, even when the disk does.
                left.store(1000, Relaxed);
                assert!(parts.append_bytes("more", b"").is_err());
            }
            let finished = parts.finish();
            let count = check_folder(work.path(), filter);
            if result.is_ok() && finished.is_ok() {
                assert_eq!(count, 3);
                whole = true;
                break;
            }
            assert!(finished.is_err() && count < 3);
        }
        assert!(whole);
    }
}

#[test]
fn cancelling_removes_the_part_and_keeps_the_ones_before() {
    let work = tempfile::tempdir().unwrap();
    let token = CancelToken::new();
    let inner = token.clone();
    cancel::scope(&token, || {
        let mut parts = PartWriter::new(settings(Filter::Zstd), |number| {
            FilePart::create(work.path().join(format!("{number}.part")))
        });
        parts.append_bytes("a", &contents(1, 90_000)).unwrap();
        parts.append_bytes("b", &contents(2, 90_000)).unwrap();
        inner.cancel();
        let error = parts.append_bytes("c", &contents(3, 50)).unwrap_err();
        assert_eq!(error.kind(), &ErrorKind::Cancelled);
        assert!(parts.finish().is_err());
    });
    assert_eq!(check_folder(work.path(), Filter::Zstd), 1);
}

#[test]
fn a_part_does_not_replace_a_file() {
    let work = tempfile::tempdir().unwrap();
    let path = work.path().join("0.part");
    let mut parts = PartWriter::new(settings(Filter::Zstd), |_| FilePart::create(&path));
    parts.append_bytes("a", b"a").unwrap();
    fs::write(&path, "mine").unwrap();
    assert!(parts.finish().is_err());
    assert_eq!(fs::read(&path).unwrap(), b"mine");
    assert_eq!(fs::read_dir(work.path()).unwrap().count(), 1);
}

fn divided(filter: Filter, sizes: &[usize]) -> (Vec<FinishedPart<Vec<u8>>>, Vec<PartRecord>) {
    let mut settings = settings(filter);
    settings.split = true;
    let mut parts = PartWriter::new(settings, |_| Ok(Vec::new()));
    let records = sizes
        .iter()
        .enumerate()
        .map(|(number, len)| {
            let mut meta = MemberMeta::new(format!("dir/m{number}"), MemberKind::File);
            meta.size = *len as u64;
            let data = contents(number, *len);
            let mut hash = Blake3::new();
            let record = parts.append(&meta, &data[..], &mut hash).unwrap();
            assert_eq!(Tap::finish(hash), blake3::hash(&data));
            record
        })
        .collect();
    (parts.finish().unwrap(), records)
}

#[test]
fn a_large_file_is_divided_and_joined() {
    // The second ends exactly where a part does.
    let sizes = [1000, 95_000 - 2048, 700_001, 5, 0, 300_000];
    for filter in [Filter::Zstd, Filter::Xz] {
        let (finished, records) = divided(filter, &sizes);
        assert!(finished.iter().all(|part| part.size <= TARGET + 1024));
        assert_eq!(finished.iter().map(|part| part.members).sum::<u64>(), 6);
        for (number, record) in records.iter().enumerate() {
            let open = |part: u64| {
                let part = &finished[part as usize];
                SeekableDecoder::open(Cursor::new(part.sink.clone()), filter).unwrap()
            };
            let data = contents(number, sizes[number]);
            if record.segments.is_empty() {
                let (_, mut reader) =
                    MemberReader::at(open(record.part), record.member.offset).unwrap();
                let mut read = Vec::new();
                reader.read_to_end(&mut read).unwrap();
                assert!(read == data);
                continue;
            }
            assert!(!finished[record.part as usize].complete);
            let pieces = record
                .segments
                .iter()
                .map(|segment| (open(segment.part), segment.clone()));
            let (meta, mut reader) = SpannedReader::new(pieces).unwrap();
            assert_eq!(meta, record.member.meta);
            let mut read = Vec::new();
            reader.read_to_end(&mut read).unwrap();
            assert!(read == data, "{number}");
            for start in [0, data.len() / 7, data.len() / 2, data.len() - 1] {
                reader.seek(SeekFrom::Start(start as u64)).unwrap();
                let mut read = vec![0; 30_000.min(data.len() - start)];
                reader.read_exact(&mut read).unwrap();
                assert!(read == data[start..start + read.len()]);
            }
            // A piece that is missing, doubled or of another file is noticed.
            let missing = record.segments[..record.segments.len() - 1].to_vec();
            let doubled = [&record.segments[..1], &record.segments[..]].concat();
            let mut moved = record.segments.clone();
            moved[1].part = moved[0].part;
            for wrong in [missing, doubled, moved, vec![]] {
                let pieces = wrong
                    .into_iter()
                    .map(|segment| (open(segment.part), segment));
                let error = SpannedReader::new(pieces).unwrap_err();
                assert!(
                    matches!(error.kind(), ErrorKind::Corrupt { .. }),
                    "{error:?}"
                );
            }
        }
        assert!(records.iter().any(|record| !record.segments.is_empty()));
    }
}

#[test]
fn gnu_tar_joins_the_parts() {
    let gnu = ["gtar", "tar"].into_iter().find(|program| {
        let version = Command::new(program).arg("--version").output();
        version.is_ok_and(|output| output.stdout.starts_with(b"tar (GNU tar)"))
    });
    let Some(program) = gnu else {
        eprintln!("skipped: GNU tar is not installed");
        return;
    };
    let sizes = [1000, 95_000 - 2048, 700_001, 5, 0, 300_000];
    let (finished, _) = divided(Filter::Zstd, &sizes);
    let work = tempfile::tempdir().unwrap();
    let mut tar = Command::new(program);
    tar.current_dir(&work).arg("-xM");
    for part in &finished {
        let name = format!("{}.tar", part.number);
        fs::write(work.path().join(&name), unpacked(Filter::Zstd, &part.sink)).unwrap();
        tar.arg("-f").arg(name);
    }
    let output = tar.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    for (number, len) in sizes.into_iter().enumerate() {
        let read = fs::read(work.path().join(format!("dir/m{number}"))).unwrap();
        assert!(read == contents(number, len), "{number}");
    }
}

#[test]
fn writers_and_readers_can_move_to_another_thread() {
    fn check<T: Send>() {}
    check::<PartWriter<'_, FilePart>>();
    check::<SpannedReader<SeekableDecoder>>();
    check::<MemberReader<SeekableDecoder>>();
}

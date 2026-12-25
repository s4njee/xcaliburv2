//! Checking parts, and what is said about damage.

use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use xc_core::ErrorKind;
use xc_core::codec::Filter;
use xc_core::stream::frame::{FrameSettings, FrameTable, FramedEncoder};
use xc_core::stream::meta::{MemberKind, MemberMeta};
use xc_core::stream::part::{PartSettings, PartWriter};
use xc_core::stream::tap::{Blake3, Tap};
use xc_core::stream::tar::{MemberRecord, TarWriter};
use xc_core::stream::verify::{VerifiedMember, VerifyReport, VerifySettings, verify};

/// The same numbers on every run.
struct Random(u64);

impl Random {
    fn below(&mut self, end: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) % end
    }
}

struct Part {
    bytes: Vec<u8>,
    table: FrameTable,
    members: Vec<(MemberRecord, blake3::Hash)>,
}

/// Members of many sizes, some with long names and some with holes.
fn part(filter: Filter, frame: u32) -> Part {
    let mut settings = FrameSettings::new(filter);
    settings.frame_size = Some(frame as _);
    let mut tar = TarWriter::new(FramedEncoder::new(Vec::new(), settings).unwrap());
    let mut random = Random(1);
    let mut members = Vec::new();
    for number in 0..60 {
        let len = [0, 10, 511, 512, 513, 5000, 40_000][number % 7];
        let mut data: Vec<u8> = (0..len).map(|_| random.below(40) as u8).collect();
        let name = if number % 5 == 0 {
            format!("{}/{number}", "long".repeat(40))
        } else {
            format!("{number}")
        };
        let mut meta = MemberMeta::new(name, MemberKind::File);
        meta.size = len as u64;
        if number % 11 == 6 && len == 40_000 {
            data[5120..20_480].fill(0);
            meta.data = Some(vec![0..5120, 20_480..40_000]);
        }
        let mut hash = Blake3::new();
        let record = tar.append(&meta, &data[..], &mut hash).unwrap();
        assert_eq!(Tap::finish(hash), blake3::hash(&data));
        members.push((record, blake3::hash(&data)));
    }
    let (bytes, table) = tar.finish().unwrap().finish().unwrap();
    Part {
        bytes,
        table,
        members,
    }
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut packed = Vec::new();
    let copy = |out: &mut dyn io::Write| Ok(io::copy(&mut &bytes[..], out).map(drop)?);
    Filter::Gzip.encode(&mut packed, None, copy, || {}).unwrap();
    packed
}

type Found = Vec<VerifiedMember<blake3::Hash>>;

fn check(bytes: Vec<u8>, settings: VerifySettings) -> (Found, VerifyReport) {
    let mut found = Vec::new();
    let report = verify::<Blake3>(Cursor::new(bytes), settings, |member| {
        found.push(member);
        Ok(())
    })
    .unwrap();
    assert_eq!(report.members, found.len() as u64);
    (found, report)
}

fn overlap(a: &Range<u64>, b: &Range<u64>) -> bool {
    a.start < b.end && b.start < a.end
}

/// Counts what is read.
struct Counting(Cursor<Vec<u8>>, Arc<AtomicU64>);

impl Read for Counting {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.0.read(buf)?;
        self.1.fetch_add(read as u64, Ordering::Relaxed);
        Ok(read)
    }
}

impl Seek for Counting {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.0.seek(to)
    }
}

#[test]
fn a_good_part_is_read_once() {
    for filter in [Filter::Zstd, Filter::Xz, Filter::Gzip, Filter::None] {
        let part = if filter == Filter::Gzip {
            let part = part(Filter::None, 1 << 20);
            let packed = gzip(&part.bytes);
            Part {
                bytes: packed,
                ..part
            }
        } else {
            part(filter, 8192)
        };
        let count = Arc::new(AtomicU64::new(0));
        let mut found = Vec::new();
        let source = Counting(Cursor::new(part.bytes.clone()), count.clone());
        let report = verify::<Blake3>(source, VerifySettings::new(filter), |member| {
            found.push(member);
            Ok(())
        })
        .unwrap();
        assert!(report.is_whole(), "{report:?}");
        assert_eq!(report.size, part.table.uncompressed_size());
        assert_eq!(found.len(), part.members.len());
        for (found, (record, hash)) in found.iter().zip(&part.members) {
            assert_eq!((found.offset, &found.meta), (record.offset, &record.meta));
            assert_eq!(found.digest.as_ref(), Some(hash));
            assert_eq!(found.contents, 0..record.meta.size);
            assert!(!found.uncertain);
        }
        let read = count.load(Ordering::Relaxed);
        assert!(
            read < part.bytes.len() as u64 * 21 / 20 + 20_000,
            "{filter:?}: {read} of {}",
            part.bytes.len()
        );
    }
}

#[test]
fn damage_is_blamed_on_the_right_frames_and_members() {
    for filter in [Filter::Zstd, Filter::Xz] {
        let part = part(filter, 8192);
        let frames = part.table.frames();
        let mut random = Random(7);
        for round in 0..60 {
            let mut bytes = part.bytes.clone();
            let mut hit = Vec::new();
            for _ in 0..[1, 3, 10][round % 3] {
                let frame = random.below(frames.len() as u64) as usize;
                let place = frames[frame].compressed();
                let at = place.start + random.below(place.end - place.start);
                bytes[at as usize] ^= 1 << random.below(8);
                hit.push(frame);
            }
            hit.sort_unstable();
            hit.dedup();
            let known = round % 2 == 0;
            let mut settings = VerifySettings::new(filter);
            settings.members = known.then(|| {
                part.members
                    .iter()
                    .map(|(record, _)| record.offset)
                    .collect()
            });
            settings.table = (round % 4 < 2).then(|| part.table.clone());
            let (found, report) = check(bytes, settings);
            // A few bits can be changed back, or mean nothing, but nothing else is ever blamed.
            let blamed: Vec<_> = report
                .damage
                .iter()
                .map(|damage| damage.frame.unwrap())
                .collect();
            assert!(
                blamed.iter().all(|frame| hit.contains(frame)),
                "{blamed:?} {hit:?}"
            );
            assert!(blamed.is_sorted());
            let bad: Vec<_> = report
                .damage
                .iter()
                .map(|damage| damage.uncompressed.clone())
                .collect();
            let touched = |range: &Range<u64>| bad.iter().any(|bad| overlap(bad, range));
            for (record, hash) in &part.members {
                let head = record.offset..record.data_offset;
                let data = record.data_offset..record.data_offset + record.stored_size;
                let member = found.iter().find(|found| found.offset == record.offset);
                if touched(&head) {
                    // The name may still be right if the damage is in the padding.
                    assert!(
                        member.is_some()
                            || report
                                .lost
                                .iter()
                                .any(|lost| overlap(&lost.uncompressed, &head))
                    );
                    continue;
                }
                let member = member.unwrap_or_else(|| panic!("{:?} is missing", record.meta.path));
                assert_eq!(member.meta, record.meta);
                if !touched(&data) {
                    assert_eq!(member.digest.as_ref(), Some(hash));
                    assert!(member.damaged.is_empty());
                    continue;
                }
                assert!(member.digest.is_none());
                if record.meta.data.is_none() {
                    let expected: u64 = bad
                        .iter()
                        .map(|bad| {
                            bad.end
                                .min(data.end)
                                .saturating_sub(bad.start.max(data.start))
                        })
                        .sum();
                    let blamed: u64 = member
                        .damaged
                        .iter()
                        .map(|range| range.end - range.start)
                        .sum();
                    assert_eq!(blamed, expected);
                }
            }
            if known {
                assert!(found.iter().all(|found| {
                    part.members
                        .iter()
                        .any(|(record, _)| record.offset == found.offset)
                }));
            }
            for found in found.iter().filter(|found| !found.uncertain) {
                assert!(
                    part.members
                        .iter()
                        .any(|(record, _)| record.meta == found.meta),
                    "{found:?}"
                );
            }
        }
    }
}

#[test]
fn a_stream_without_frames_is_read_up_to_the_damage() {
    let part = part(Filter::None, 1 << 20);
    let mut packed = gzip(&part.bytes);
    let middle = packed.len() / 2;
    packed.truncate(middle);
    let (found, report) = check(packed.clone(), VerifySettings::new(Filter::Gzip));
    assert!(!report.is_undamaged());
    assert_eq!((report.damage.len(), report.damage[0].frame), (1, None));
    assert!(found.len() > 10 && found.len() < 60, "{}", found.len());
    for (found, (record, hash)) in found.iter().zip(&part.members) {
        assert_eq!(
            (&found.meta, found.digest.as_ref()),
            (&record.meta, Some(hash))
        );
    }
}

#[test]
fn a_damaged_list_of_frames_is_only_that() {
    for filter in [Filter::Zstd, Filter::Xz] {
        let mut part = part(filter, 8192);
        let end = part.bytes.len();
        // In the entries of the list.
        part.bytes[end - 40] ^= 0x55;
        let (found, report) = check(part.bytes.clone(), VerifySettings::new(filter));
        assert_eq!(found.len(), 60, "{report:?}");
        assert!(
            found
                .iter()
                .zip(&part.members)
                .all(|(found, (_, hash))| found.digest.as_ref() == Some(hash))
        );
        assert!(report.damage.iter().all(|damage| damage.frame.is_none()));
        assert!(!report.is_undamaged(), "{filter:?}");
    }
}

#[test]
fn damage_to_a_tar_that_is_not_compressed_is_found_in_descriptions() {
    let mut part = part(Filter::None, 1 << 20);
    let bad = part.members[4].0.offset as usize;
    part.bytes[bad + 3] ^= 1;
    let (found, report) = check(part.bytes.clone(), VerifySettings::new(Filter::None));
    assert!(report.damage.is_empty());
    assert_eq!(report.lost.len(), 1);
    let next = &part.members[5].0;
    assert_eq!(report.lost[0].uncompressed, bad as u64..next.offset);
    assert_eq!(found.len(), 59);
    // Damage to contents shows in the digest, which the caller compares.
    let data = part.members[20].0.data_offset as usize;
    part.bytes[data] ^= 1;
    let (found, _) = check(part.bytes.clone(), VerifySettings::new(Filter::None));
    let member = found
        .iter()
        .find(|found| found.offset == part.members[20].0.offset)
        .unwrap();
    assert_ne!(member.digest.unwrap(), part.members[20].1);
}

#[test]
fn a_tar_that_stops_early_is_not_whole() {
    let part = part(Filter::None, 1 << 20);
    let last = &part.members[59].0;
    for (len, count, cut) in [
        (last.end, 60, false),
        (last.offset, 59, false),
        (part.members[27].0.data_offset + 700, 28, true),
    ] {
        let (found, report) = check(
            part.bytes[..len as usize].to_vec(),
            VerifySettings::new(Filter::None),
        );
        assert_eq!((found.len(), report.cut, report.ended), (count, cut, false));
        assert!(report.is_undamaged() && !report.is_whole());
        if cut {
            assert_eq!(found[27].contents, 0..700);
        }
    }
    let (found, report) = check(vec![], VerifySettings::new(Filter::None));
    assert!(found.is_empty() && !report.is_whole());
    let (_, report) = check(vec![0; 1024], VerifySettings::new(Filter::None));
    assert!(report.is_whole());
}

#[test]
fn the_pieces_of_a_divided_file_are_checked_in_their_parts() {
    let mut settings = PartSettings::new(FrameSettings::new(Filter::Zstd), 100_000);
    settings.split = true;
    let mut parts = PartWriter::new(settings, |_| Ok(Vec::new()));
    let data: Vec<u8> = (0..250_000u32)
        .map(|n| (n.wrapping_mul(n) >> 9) as u8)
        .collect();
    let record = parts.append_bytes("big", &data).unwrap();
    parts.append_bytes("small", b"text").unwrap();
    let finished = parts.finish().unwrap();
    assert_eq!(record.segments.len(), finished.len());
    for (segment, part) in record.segments.iter().zip(&finished) {
        let (found, report) = check(part.sink.clone(), VerifySettings::new(Filter::Zstd));
        assert!(report.is_undamaged());
        let last = segment.contents.end == 250_000;
        assert_eq!((report.cut, report.ended), (!last, last));
        assert_eq!(found.len(), if last { 2 } else { 1 });
        assert_eq!(
            (found[0].contents.clone(), found[0].offset),
            (segment.contents.clone(), segment.offset)
        );
        assert_eq!(
            (found[0].meta.path.to_str(), found[0].meta.size),
            (Some("big"), 250_000)
        );
        let piece = &data[segment.contents.start as usize..segment.contents.end as usize];
        assert_eq!(found[0].digest, Some(blake3::hash(piece)));
    }
}

#[test]
fn an_error_of_the_caller_ends_it() {
    let part = part(Filter::Zstd, 8192);
    let mut calls = 0;
    let error = verify::<()>(
        Cursor::new(part.bytes),
        VerifySettings::new(Filter::Zstd),
        |_| {
            calls += 1;
            Err(xc_core::Error::new(ErrorKind::Conflict, "enough"))
        },
    )
    .unwrap_err();
    assert_eq!((error.kind(), calls), (&ErrorKind::Conflict, 1));
}

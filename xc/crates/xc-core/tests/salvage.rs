//! What comes back from damaged archives (backlog VER-3, LIB-13): every recovered file is exactly
//! what went in, members away from the damage all come back, and the rest are named.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use xc_core::job::{
    Create, Engine, Extract, ExtractSelected, JobResult, Limitation, Request, Status,
};
use xc_core::questions::OnConflict;

/// A small generator, so that a failure can be repeated.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

struct Fixture {
    dir: tempfile::TempDir,
    /// The files, by their path in the archive.
    files: BTreeMap<PathBuf, Vec<u8>>,
}

impl Fixture {
    fn new(count: usize, longest: usize) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut random = Random(0x9e37_79b9_7f4a_7c15);
        let mut files = BTreeMap::new();
        for n in 0..count {
            // Some names are too long for a plain tar header.
            let long = if n % 7 == 0 {
                "long-name-".repeat(12)
            } else {
                String::new()
            };
            let path = PathBuf::from(format!("tree/{}/{long}{n}", n % 5));
            let mut bytes = vec![0; random.below(longest)];
            for chunk in bytes.chunks_mut(8) {
                let value = random.next().to_le_bytes();
                chunk.copy_from_slice(&value[..chunk.len()]);
            }
            let disk = dir.path().join(&path);
            fs::create_dir_all(disk.parent().unwrap()).unwrap();
            fs::write(&disk, &bytes).unwrap();
            files.insert(disk.strip_prefix("/").unwrap().to_owned(), bytes);
        }
        Self { dir, files }
    }

    fn archive(&self, name: &str) -> PathBuf {
        let archive = self.dir.path().join(name);
        let result = Engine::new().run(Request::Create(Create {
            archive: archive.clone(),
            sources: vec![self.dir.path().join("tree")],
            format: None,
            level: None,
            overwrite: true,
        }));
        assert_eq!(result.status, Status::Succeeded, "{result:?}");
        archive
    }

    /// Salvage `bytes` and check that each file that comes out is one that went in, or that the
    /// result says that contents were not checked. Returns the result and the files that did not come
    /// out as they were.
    fn salvage(&self, name: &str, bytes: &[u8]) -> (JobResult, BTreeSet<PathBuf>) {
        let work = tempfile::tempdir().unwrap();
        let archive = work.path().join(name);
        fs::write(&archive, bytes).unwrap();
        let out = work.path().join("out");
        let result = salvage(&archive, &out);
        let mut missing: BTreeSet<_> = self.files.keys().cloned().collect();
        for path in walk(&out) {
            let name = path.strip_prefix(&out).unwrap();
            let expected = self.files.get(name);
            // The names in a ZIP have no checksum. They are read twice, unless the directory
            // is damaged, which the result then says.
            if expected.is_none()
                && archive.extension() == Some("zip".as_ref())
                && failed(&result).contains(&archive)
            {
                let bytes = fs::read(&path).unwrap();
                assert!(self.files.values().any(|file| *file == bytes));
                continue;
            }
            assert!(expected.is_some(), "{} was made up", name.display());
            if fs::read(&path).unwrap() == *expected.unwrap() {
                missing.remove(name);
                continue;
            }
            // Where no checksum could be used, a damaged file can come back, and the result says so.
            assert!(
                result.limitations.contains(&Limitation::NotChecked),
                "{} is not what it was, and nothing says so: {result:?}",
                name.display()
            );
        }
        (result, missing)
    }
}

fn salvage(archive: &Path, out: &Path) -> JobResult {
    Engine::new().run(Request::Salvage(ExtractSelected {
        extract: Extract {
            archive: archive.to_owned(),
            destination: out.to_owned(),
            conflicts: OnConflict::Fail,
            strip_components: 0,
            members: Vec::new(),
            keep_going: false,
            limits: Default::default(),
        },
        selection: Vec::new(),
        re_root: false,
        flatten: false,
        special_permissions: Default::default(),
        matching: Default::default(),
    }))
}

fn walk(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir(root) else {
        return found;
    };
    for entry in entries {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(walk(&path));
        } else {
            found.push(path);
        }
    }
    found
}

fn failed(result: &JobResult) -> BTreeSet<PathBuf> {
    result
        .failed
        .iter()
        .map(|entry| entry.path.clone())
        .collect()
}

fn flip(bytes: &mut [u8], count: usize, random: &mut Random) -> Vec<usize> {
    (0..count)
        .map(|_| {
            let at = random.below(bytes.len());
            bytes[at] ^= 1 + random.below(255) as u8;
            at
        })
        .collect()
}

/// The parts of a tar that belong to each file, extended headers included.
fn places(tar: &[u8]) -> BTreeMap<PathBuf, Range<u64>> {
    let mut archive = tar::Archive::new(tar);
    let mut start = 0;
    let mut places = BTreeMap::new();
    for entry in archive.entries().unwrap() {
        let entry = entry.unwrap();
        let end = entry.raw_file_position() + entry.size().next_multiple_of(512);
        places.insert(entry.path().unwrap().into_owned(), start..end);
        start = end;
    }
    places
}

#[test]
fn an_undamaged_archive_comes_back_whole() {
    let fixture = Fixture::new(40, 20_000);
    for name in ["a.tar", "a.tar.zst", "a.tar.gz", "a.tar.xz"] {
        let bytes = fs::read(fixture.archive(name)).unwrap();
        let (result, missing) = fixture.salvage(name, &bytes);
        assert_eq!(result.status, Status::Succeeded, "{name}: {result:?}");
        assert!(missing.is_empty(), "{name}: {missing:?}");
    }
}

/// `tar` as a seekable zstd file with small frames that start anywhere, also inside a header.
fn framed(tar: &[u8]) -> Vec<u8> {
    let mut file = Vec::new();
    let mut table = Vec::new();
    for part in tar.chunks(200_001) {
        let mut encoder = zstd::bulk::Compressor::new(3).unwrap();
        encoder.include_checksum(true).unwrap();
        let frame = encoder.compress(part).unwrap();
        table.extend((frame.len() as u32).to_le_bytes());
        table.extend((part.len() as u32).to_le_bytes());
        file.extend(frame);
    }
    let count = table.len() as u32 / 8;
    file.extend(0x184d_2a5eu32.to_le_bytes());
    file.extend((table.len() as u32 + 9).to_le_bytes());
    file.extend(table);
    file.extend(count.to_le_bytes());
    file.push(0);
    file.extend(0x8f92_eab1u32.to_le_bytes());
    file
}

/// The frames of a seekable zstd file: compressed, then decoded.
fn frame_ranges(bytes: &[u8]) -> Vec<(Range<u64>, Range<u64>)> {
    let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let count = word(bytes.len() - 9) as usize;
    let entry = if bytes[bytes.len() - 5] & 0x80 != 0 {
        12
    } else {
        8
    };
    let table = bytes.len() - 9 - count * entry;
    let (mut packed, mut decoded) = (0, 0);
    (0..count)
        .map(|n| {
            let at = table + n * entry;
            let (from, to) = (u64::from(word(at)), u64::from(word(at + 4)));
            let ranges = (packed..packed + from, decoded..decoded + to);
            (packed, decoded) = (packed + from, decoded + to);
            ranges
        })
        .collect()
}

#[test]
fn members_outside_damaged_frames_all_come_back() {
    // Several frames, and files in one, on both sides of a boundary, and across several.
    let fixture = Fixture::new(150, 40_000);
    let good = framed(&fs::read(fixture.archive("a.tar")).unwrap());
    let frames = frame_ranges(&good);
    assert!(frames.len() >= 10, "{} frames", frames.len());
    let tar = zstd::decode_all(&good[..]).unwrap();
    let places = places(&tar);
    let mut random = Random(42);
    let rounds = [(1, 12), (10, 8), (100, 4)];
    for (count, round) in rounds
        .iter()
        .flat_map(|&(count, n)| (0..n).map(move |i| (count, i)))
    {
        let mut bytes = good.clone();
        // At the end is the seek table, which has a test of its own.
        let end = frames.last().unwrap().0.end as usize;
        let hits = flip(&mut bytes[..end], count, &mut random);
        let damaged: Vec<_> = frames
            .iter()
            .filter(|(packed, _)| hits.iter().any(|&at| packed.contains(&(at as u64))))
            .map(|(_, decoded)| decoded.clone())
            .collect();
        let (result, missing) = fixture.salvage("a.tar.zst", &bytes);
        let expected: BTreeSet<_> = places
            .iter()
            .filter(|(path, place)| {
                fixture.files.contains_key(*path)
                    && damaged
                        .iter()
                        .any(|frame| frame.start < place.end && place.start < frame.end)
            })
            .map(|(path, _)| path.clone())
            .collect();
        let extra: Vec<_> = missing.difference(&expected).collect();
        assert!(
            extra.is_empty(),
            "{count} flips, round {round}: lost {extra:?}"
        );
        if !missing.is_empty() {
            assert_eq!(result.status, Status::Partial, "{result:?}");
            assert!(!result.failed.is_empty());
        }
    }
}

#[test]
fn damage_to_the_seek_table_costs_nothing() {
    let fixture = Fixture::new(150, 40_000);
    let good = framed(&fs::read(fixture.archive("a.tar")).unwrap());
    let end = frame_ranges(&good).last().unwrap().0.end as usize;
    let mut random = Random(7);
    for round in 0..8 {
        let mut bytes = good.clone();
        flip(&mut bytes[end..], 1 + round * 3, &mut random);
        let (result, missing) = fixture.salvage("a.tar.zst", &bytes);
        assert!(
            missing.is_empty(),
            "round {round}: {missing:?} {:?}",
            result
        );
    }
    // The table is gone, and a frame is damaged too.
    let frames = frame_ranges(&good);
    let mut bytes = good[..end].to_vec();
    let bad = &frames[1].0;
    bytes[(bad.start + bad.end) as usize / 2] ^= 0x55;
    let (result, missing) = fixture.salvage("a.tar.zst", &bytes);
    let tar = zstd::decode_all(&good[..]).unwrap();
    let lost = &frames[1].1;
    for path in &missing {
        let place = &places(&tar)[path];
        assert!(
            lost.start < place.end && place.start < lost.end,
            "{path:?} at {place:?}, damage at {lost:?}: {:?}",
            result
        );
    }
    assert!(!missing.is_empty());
}

#[test]
fn a_plain_tar_loses_only_the_members_whose_headers_are_hit() {
    let fixture = Fixture::new(200, 5_000);
    let good = fs::read(fixture.archive("a.tar")).unwrap();
    let places = places(&good);
    let mut random = Random(3);
    for count in [1, 10, 100] {
        for round in 0..15 {
            let mut bytes = good.clone();
            // Headers only: a tar has no checksum for contents or long names.
            let mut hit = BTreeSet::new();
            for _ in 0..count {
                let (path, place) = places.iter().nth(random.below(places.len())).unwrap();
                let size = fixture.files.get(path).map_or(0, Vec::len);
                let headers = (place.end - place.start) as usize - size.next_multiple_of(512);
                let blocks = headers / 512;
                let block = if random.below(2) == 0 { 0 } else { blocks - 1 };
                let at = place.start as usize + block * 512 + random.below(512);
                bytes[at] ^= 1 + random.below(255) as u8;
                hit.insert(path.clone());
            }
            let (result, missing) = fixture.salvage("a.tar", &bytes);
            let extra: Vec<_> = missing.difference(&hit).collect();
            assert!(
                extra.is_empty(),
                "{count} flips, round {round}: lost {extra:?}"
            );
            assert!(missing.is_empty() || !result.failed.is_empty());
        }
    }
}

/// With damage in every frame and in the size that one of them states, the frames can't be told
/// apart. What comes before the first bad checksum is recovered then, damaged or not.
#[test]
fn contents_from_frames_that_are_all_damaged_are_said_to_be_unchecked() {
    let fixture = Fixture::new(60, 40_000);
    let mut bytes = framed(&fs::read(fixture.archive("a.tar")).unwrap());
    let frames = frame_ranges(&bytes);
    for (packed, _) in &frames {
        // The contents are random, so they are stored as they are.
        bytes[(packed.start + packed.end) as usize / 2] ^= 1;
    }
    bytes[frames[1].0.start as usize + 5] ^= 1;
    let (result, missing) = fixture.salvage("a.tar.zst", &bytes);
    assert_eq!(result.status, Status::Partial, "{result:?}");
    assert!(result.limitations.contains(&Limitation::NotChecked));
    assert!(result.entries > 0 && !missing.is_empty(), "{result:?}");
}

#[test]
fn a_damaged_header_is_named_and_its_contents_are_not_taken_for_members() {
    let dir = tempfile::tempdir().unwrap();
    let pack = |members: &[(&str, &[u8])]| {
        let mut archive = tar::Builder::new(Vec::new());
        for (name, bytes) in members {
            let mut header = tar::Header::new_ustar();
            header.set_mode(0o644);
            header.set_size(bytes.len() as u64);
            archive.append_data(&mut header, name, *bytes).unwrap();
        }
        archive.into_inner().unwrap()
    };
    let inner = pack(&[("not-mine", b"x")]);
    let mut bytes = pack(&[("before", b"1"), ("inner.tar", &inner), ("after", b"2")]);
    bytes[1024 + 100] ^= 1;
    let archive = dir.path().join("a.tar");
    fs::write(&archive, bytes).unwrap();
    let out = dir.path().join("out");
    let result = salvage(&archive, &out);
    assert_eq!(result.status, Status::Partial, "{result:?}");
    assert_eq!(failed(&result), BTreeSet::from(["inner.tar".into()]));
    assert_eq!(walk(&out).len(), 2);
    assert!(!out.join("not-mine").exists());
}

#[test]
fn a_link_is_not_made_to_something_else() {
    let dir = tempfile::tempdir().unwrap();
    let mut archive = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_ustar();
    header.set_mode(0o644);
    header.set_size(1);
    archive.append_data(&mut header, "file", &b"n"[..]).unwrap();
    let mut header = tar::Header::new_ustar();
    header.set_mode(0o644);
    header.set_size(0);
    header.set_entry_type(tar::EntryType::Link);
    archive.append_link(&mut header, "link", "file").unwrap();
    let mut bytes = archive.into_inner().unwrap();
    bytes[100] ^= 1;
    let path = dir.path().join("a.tar");
    fs::write(&path, bytes).unwrap();
    let out = dir.path().join("out");
    fs::create_dir(&out).unwrap();
    fs::write(out.join("file"), "from before").unwrap();
    let result = salvage(&path, &out);
    assert_eq!(
        failed(&result),
        BTreeSet::from(["file".into(), "link".into()])
    );
    assert!(!out.join("link").exists());
}

#[test]
fn a_cut_archive_gives_what_comes_before_the_cut() {
    let fixture = Fixture::new(60, 30_000);
    let tar = fs::read(fixture.archive("a.tar")).unwrap();
    let places = places(&tar);
    let mut names = vec!["a.tar", "a.tar.gz", "a.tar.xz", "a.tar.bz2", "a.tar.zst"];
    if cfg!(feature = "libarchive") {
        names.push("a.zip");
    }
    for name in names {
        let bytes = fs::read(fixture.archive(name)).unwrap();
        let cut = bytes.len() * 2 / 3;
        let (result, missing) = fixture.salvage(name, &bytes[..cut]);
        assert_eq!(result.status, Status::Partial, "{name}: {result:?}");
        // bzip2 decodes in large blocks, and a small zstd archive is one frame.
        let least = match name {
            "a.tar.bz2" => 1,
            "a.tar.zst" => 0,
            _ => fixture.files.len() / 2,
        };
        assert!(
            fixture.files.len() - missing.len() >= least,
            "{name}: {missing:?}"
        );
        if name == "a.tar" {
            let gone = places.iter().filter(|(path, place)| {
                fixture.files.contains_key(*path) && place.end > cut as u64
            });
            assert_eq!(
                missing,
                gone.map(|(path, _)| path.clone()).collect(),
                "{name}"
            );
        }
    }
}

#[cfg(feature = "libarchive")]
#[test]
fn each_zip_member_stands_on_its_own() {
    let fixture = Fixture::new(150, 8_000);
    let good = fs::read(fixture.archive("a.zip")).unwrap();
    let mut random = Random(11);
    for (count, rounds) in [(1, 15), (10, 8), (100, 4)] {
        for round in 0..rounds {
            let mut bytes = good.clone();
            flip(&mut bytes, count, &mut random);
            let (result, missing) = fixture.salvage("a.zip", &bytes);
            assert!(
                missing.len() <= count,
                "{count} flips, round {round}: lost {}: {:?}",
                missing.len(),
                result.failed
            );
            // A damaged name in the directory is named as what the member itself says; without
            // the directory, a member with a bad header has no name.
            let told = |path: &PathBuf| {
                result.failed.iter().any(|entry| {
                    entry.path == *path
                        || entry.path.ends_with("a.zip")
                        || entry.reason.message.contains(path.to_str().unwrap())
                })
            };
            assert!(missing.iter().all(told), "{count} flips: {result:?}");
        }
    }
}

/// Where the format can't tell which files are damaged, the result says so.
#[test]
fn unchecked_contents_are_said_to_be() {
    let fixture = Fixture::new(60, 8_000);
    let tar = fs::read(fixture.archive("a.tar")).unwrap();
    let mut bad = framed(&tar);
    bad[100] ^= 1;
    let mut cases = vec![("a.tar.zst", bad, false), ("a.tar", tar, true)];
    // One checksum at the end vouches for all, or for nothing. xc's own small archives are one
    // zstd frame.
    for name in ["a.tar.gz", "a.tar.xz", "a.tar.bz2", "a.tar.zst"] {
        let mut bytes = fs::read(fixture.archive(name)).unwrap();
        cases.push((name, bytes.clone(), false));
        let middle = bytes.len() / 2;
        bytes[middle] ^= 1;
        cases.push((name, bytes, true));
    }
    for (name, bytes, unchecked) in cases {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join(name);
        fs::write(&archive, bytes).unwrap();
        let result = salvage(&archive, &dir.path().join("out"));
        let said = result.limitations.contains(&Limitation::NotChecked);
        assert_eq!(said, unchecked, "{name}: {result:?}");
    }
}

#[cfg(feature = "libarchive")]
#[test]
fn damage_to_other_formats_is_always_told() {
    let fixture = Fixture::new(60, 8_000);
    let mut random = Random(5);
    for name in ["a.7z", "a.tar.gz", "a.tar.xz", "a.tar.bz2"] {
        let good = fs::read(fixture.archive(name)).unwrap();
        for count in [1, 10, 100] {
            let mut bytes = good.clone();
            // The start says what format it is.
            flip(&mut bytes[64..], count, &mut random);
            if name == "a.7z" {
                let (result, missing) = fixture.salvage(name, &bytes);
                assert!(missing.is_empty() || result.status != Status::Succeeded);
                continue;
            }
            let dir = tempfile::tempdir().unwrap();
            let archive = dir.path().join(name);
            fs::write(&archive, bytes).unwrap();
            let result = salvage(&archive, &dir.path().join("out"));
            assert_ne!(result.status, Status::Succeeded, "{name}, {count} flips");
        }
    }
}

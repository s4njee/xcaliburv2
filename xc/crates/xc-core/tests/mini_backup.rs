//! LIB-18: what a backup program needs of the streaming layer, through the example that shows it. This is
//! the contract with xxbackup: it runs without libarchive too.

#[path = "../examples/mini_backup.rs"]
mod mini_backup;

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

fn noise(size: usize, seed: u64) -> Vec<u8> {
    let mut state = seed;
    (0..size)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 56) as u8
        })
        .collect()
}

#[test]
fn a_backup_is_written_read_checked_and_restored_around_damage() {
    let folder = tempfile::tempdir().unwrap();
    let source = folder.path().join("source");
    fs::create_dir_all(source.join("some/empty")).unwrap();
    for number in 0..30 {
        let contents = noise(100_000, number);
        fs::write(source.join(format!("some/{number:02}")), contents).unwrap();
    }
    fs::write(source.join("large"), noise(3_000_000, 99)).unwrap();
    fs::hard_link(source.join("some/03"), source.join("some/03 again")).unwrap();
    symlink("some/04", source.join("symbolic")).unwrap();

    let backup = folder.path().join("backup");
    mini_backup::write(&source, &backup, 1 << 20).unwrap();
    let index = mini_backup::open(&backup).unwrap();
    assert!(index.parts.len() > 4, "{}", index.parts.len());
    assert!(index.check(&backup).unwrap().is_empty());

    // From the middle of a file that is in several parts.
    let entry = |name: &str| {
        let mut entries = index.entries.iter();
        entries
            .find(|entry| entry.path() == Path::new(name))
            .unwrap()
    };
    let large = entry("files/large");
    assert!(large.record.segments.len() > 2);
    assert_eq!(
        index.read(&backup, large, 1_500_000, 1000).unwrap(),
        noise(3_000_000, 99)[1_500_000..1_501_000]
    );

    // The parts one after the other are a tar of several volumes.
    let mut tars = Vec::new();
    for part in &index.parts {
        let compressed = fs::File::open(backup.join(&part.file)).unwrap();
        let tar = folder.path().join(&part.file).with_extension("");
        zstd::stream::copy_decode(compressed, fs::File::create(&tar).unwrap()).unwrap();
        tars.push(tar);
    }
    let gnu = Command::new("tar").arg("--version").output().unwrap();
    if String::from_utf8_lossy(&gnu.stdout).contains("GNU tar") {
        let out = folder.path().join("gnu");
        fs::create_dir(&out).unwrap();
        let mut command = Command::new("tar");
        command.arg("-xM").arg("-C").arg(&out);
        for tar in &tars {
            command.arg("-f").arg(tar);
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            fs::read(out.join("files/large")).unwrap(),
            noise(3_000_000, 99)
        );
    }

    // Damage in the middle of a file.
    let bad = entry("files/some/10");
    let part = &index.parts[bad.record.part as usize];
    let at = bad.record.member.data_offset + 50_000;
    let mut frames = part.table.frames().iter();
    let frame = frames
        .find(|frame| frame.uncompressed().contains(&at))
        .unwrap();
    let mut bytes = fs::read(backup.join(&part.file)).unwrap();
    bytes[(frame.compressed_offset + frame.compressed_size / 2) as usize] ^= 1;
    fs::write(backup.join(&part.file), bytes).unwrap();
    let damaged = index.check(&backup).unwrap();
    assert!(damaged.contains(Path::new("files/some/10")), "{damaged:?}");
    assert!(damaged.len() < 5, "{damaged:?}");

    let restored = folder.path().join("restored");
    assert_eq!(index.restore(&backup, &restored, &damaged).unwrap(), []);
    let names: BTreeSet<PathBuf> = index
        .entries
        .iter()
        .map(|entry| entry.path().to_owned())
        .collect();
    assert_eq!(names.len(), 36);
    for name in &names {
        let from = source.join(name.strip_prefix("files").unwrap());
        let to = restored.join(name);
        if damaged.contains(name) {
            assert!(!to.exists());
            continue;
        }
        let (from_meta, to_meta) = (
            from.symlink_metadata().unwrap(),
            to.symlink_metadata().unwrap(),
        );
        assert_eq!(from_meta.mode(), to_meta.mode(), "{}", name.display());
        assert_eq!(from_meta.mtime_nsec(), to_meta.mtime_nsec());
        if from_meta.is_file() {
            assert!(fs::read(&from).unwrap() == fs::read(&to).unwrap());
        }
    }
    // Another name is stored as one when both are in the same part.
    let inode = |name: &str| fs::metadata(restored.join(name)).unwrap().ino();
    assert_eq!(inode("files/some/03"), inode("files/some/03 again"));
}

//! How long copies take on Windows beside robocopy's, and how long the Recycle Bin takes (WIN-CI05):
//! `cargo test --release -p xx-ops --test windows_speed -- --ignored --nocapture`. It puts 1,000
//! files of its own into the Recycle Bin and takes them back.
#![cfg(windows)]

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use xx_ops::{Job, Transfer, Trash, UndoHistory};

fn verify_copy(from: &Path, to: &Path) {
    let metadata = fs::metadata(from).unwrap();
    if metadata.is_dir() {
        assert_eq!(
            fs::read_dir(from).unwrap().count(),
            fs::read_dir(to).unwrap().count()
        );
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            verify_copy(&entry.path(), &to.join(entry.file_name()));
        }
    } else {
        let mut source = fs::File::open(from).unwrap();
        let mut target = fs::File::open(to).unwrap();
        let mut left = metadata.len();
        assert_eq!(left, target.metadata().unwrap().len(), "{to:?}");
        let (mut expected, mut actual) = ([0; 64 * 1024], [0; 64 * 1024]);
        while left > 0 {
            let count = left.min(expected.len() as u64) as usize;
            source.read_exact(&mut expected[..count]).unwrap();
            target.read_exact(&mut actual[..count]).unwrap();
            assert!(
                expected[..count] == actual[..count],
                "{to:?} differs from {from:?}"
            );
            left -= count as u64;
        }
    }
}

fn ours(root: &Path, sources: &[PathBuf], run: usize) -> Duration {
    let to = root.join(format!("ours {run}"));
    fs::create_dir(&to).unwrap();
    let start = Instant::now();
    let mut job =
        Job::create(&root.join("jobs"), sources, &to, Transfer::Copy, |_| Ok(())).unwrap();
    let outcome = job.run(|_| Ok(())).unwrap();
    let took = start.elapsed();
    assert!(outcome.errors.is_empty(), "{outcome:?}");
    assert_eq!(outcome.completed, sources.len());
    assert_eq!(fs::read_dir(&to).unwrap().count(), sources.len());
    for source in sources {
        verify_copy(source, &to.join(source.file_name().unwrap()));
    }
    drop(job);
    fs::remove_dir_all(to).unwrap();
    took
}

fn robocopy(root: &Path, from: &Path, run: usize) -> Duration {
    let to = root.join(format!("theirs {run}"));
    let start = Instant::now();
    let status = Command::new("robocopy")
        .args([from, &to])
        .args(["/E", "/R:0", "/W:0", "/NFL", "/NDL", "/NJH", "/NJS", "/NP"])
        .stdout(Stdio::null())
        .status()
        .unwrap();
    let took = start.elapsed();
    assert_eq!(status.code(), Some(1), "robocopy says 1 for copied");
    verify_copy(from, &to);
    fs::remove_dir_all(to).unwrap();
    took
}

#[test]
#[ignore = "writes a few GB and measures"]
fn copies_take_about_as_long_as_robocopys() {
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let (large, small) = (root.join("large"), root.join("small"));
    fs::create_dir(&large).unwrap();
    // Nothing that a disk could leave out.
    let mut state = 1_u64;
    let noise: Vec<u8> = (0..(256 << 20) / 8)
        .flat_map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state.to_le_bytes()
        })
        .collect();
    fs::write(large.join("file"), &noise).unwrap();
    for folder in 0..20 {
        let folder = small.join(format!("folder {folder}"));
        fs::create_dir_all(&folder).unwrap();
        for file in 0..100 {
            fs::write(folder.join(format!("file {file}")), &noise[..8_000]).unwrap();
        }
    }
    let separate = root.join("separate");
    fs::create_dir(&separate).unwrap();
    let each: Vec<PathBuf> = (0..300)
        .map(|file| separate.join(format!("file {file}")))
        .collect();
    for file in &each {
        fs::write(file, &noise[..8_000]).unwrap();
    }
    for (metric, what, from, sources) in [
        (
            "copy_256mib_s",
            "256 MB in one file",
            &large,
            std::slice::from_ref(&large),
        ),
        (
            "copy_2000_small_s",
            "2,000 files of 8 kB",
            &small,
            std::slice::from_ref(&small),
        ),
        (
            "copy_300_selected_s",
            "300 files of 8 kB, each selected",
            &separate,
            &each,
        ),
    ] {
        // In turns, so that a slow moment of the PC meets both.
        let mut times: [Vec<f64>; 2] = Default::default();
        for run in 0..4 {
            times[0].push(ours(&root, sources, run).as_secs_f64());
            times[1].push(robocopy(&root, from, run).as_secs_f64());
        }
        let best = times
            .each_ref()
            .map(|t| t.iter().copied().fold(f64::INFINITY, f64::min));
        println!(
            "speed: {what}: {:.2} s, robocopy {:.2} s, all {times:.2?}",
            best[0], best[1]
        );
        println!("xxplorer-benchmark\t{metric}\t{:.6}", best[0]);
    }
}

#[test]
#[ignore = "puts 1,000 files into the Recycle Bin and measures"]
fn a_thousand_files_go_into_the_recycle_bin_and_back() {
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let work = root.join("work");
    fs::create_dir(&work).unwrap();
    let files: Vec<PathBuf> = (0..1_000).map(|i| work.join(format!("file {i}"))).collect();
    files.iter().for_each(|file| fs::write(file, b"x").unwrap());
    // The desktop app keeps COM loaded while its workers run.
    let (stop, wait) = std::sync::mpsc::channel::<()>();
    let (ready, started) = std::sync::mpsc::channel();
    let apartment = std::thread::spawn(move || {
        use windows_sys::Win32::System::Com::{
            COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize,
        };
        // SAFETY: this is a new thread and initializes and uninitializes COM on that thread.
        assert!(unsafe { CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32) } >= 0);
        ready.send(()).unwrap();
        let _ = wait.recv();
        // SAFETY: COM was initialized on this thread above.
        unsafe { CoUninitialize() };
    });
    started.recv().unwrap();
    let history = UndoHistory::new(root.join("jobs"));
    let trash = Trash::system(&root);
    let start = Instant::now();
    let (count, errors) = history.trash(&trash, &files);
    let trashed = start.elapsed();
    println!("speed: 1,000 files into the Recycle Bin: {trashed:.1?}");
    assert!(errors.is_empty() && count == files.len(), "{errors:?}");
    let start = Instant::now();
    assert_eq!(history.undo(&trash).unwrap(), Some(files.len()));
    let restored = start.elapsed();
    println!("speed: 1,000 files back: {restored:.1?}");
    assert_eq!(fs::read_dir(&work).unwrap().count(), files.len());
    drop(stop);
    apartment.join().unwrap();
    println!(
        "xxplorer-benchmark\ttrash_1000_s\t{:.6}",
        trashed.as_secs_f64()
    );
    println!(
        "xxplorer-benchmark\trestore_1000_s\t{:.6}",
        restored.as_secs_f64()
    );
}

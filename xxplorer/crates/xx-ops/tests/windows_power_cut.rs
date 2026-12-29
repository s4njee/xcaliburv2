//! WIN-O04 (T-DUR-01): what is on the disk if the power goes at a given moment. The raw disk is
//! read, past everything Windows still has in memory, written to a second disk image, and that
//! one is opened as after a restart. Needs an administrator and the letter in
//! `XXPLORER_TEST_POWER`, such as `K:\`.
#![cfg(windows)]

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use xx_ops::{Job, JobProgress, Transfer, pending_jobs};

const MB: usize = 1 << 20;

fn run(program: &str, args: &[&str]) -> String {
    let ran = Command::new(program).args(args).output().unwrap();
    let said = String::from_utf8_lossy(&ran.stdout).into_owned();
    assert!(ran.status.success(), "{program} {args:?}: {said} {ran:?}");
    said
}

fn diskpart(lines: &[&str]) {
    let script = tempfile::NamedTempFile::new().unwrap();
    fs::write(script.path(), lines.join("\r\n")).unwrap();
    run("diskpart", &["/s", script.path().to_str().unwrap()]);
}

/// A disk image that is formatted and at `root`.
struct Disk {
    root: PathBuf,
    folder: tempfile::TempDir,
    /// In megabytes.
    size: usize,
}

impl Disk {
    fn new(format: &str) -> Self {
        let root = PathBuf::from(std::env::var("XXPLORER_TEST_POWER").expect("a free letter"));
        let folder = tempfile::tempdir().unwrap();
        let letter = format!("assign letter={}", &root.to_str().unwrap()[..1]);
        // ReFS isn't made on less. What was never written takes no time to read, so the disk is
        // read before Windows writes more of its own accord.
        let size = if format == "refs" { 2048 } else { 64 };
        let disk = Self { root, folder, size };
        let format = format!("format fs={format} label=XXPOWER quick");
        let image = disk.image("before");
        let create = format!("create vdisk file=\"{image}\" maximum={size} type=expandable");
        diskpart(&[
            &create,
            "attach vdisk",
            "create partition primary",
            &format,
            &letter,
        ]);
        disk
    }

    fn image(&self, name: &str) -> String {
        let path = self.folder.path().join(format!("{name}.vhdx"));
        path.to_str().unwrap().to_owned()
    }

    fn device(&self, name: &str) -> String {
        let image = self.image(name);
        let ask = format!("(Get-DiskImage -ImagePath '{image}').Number");
        let number = run("powershell", &["-NoProfile", "-Command", &ask]);
        format!(r"\\.\PhysicalDrive{}", number.trim())
    }

    /// Run `work`, and cut the power as soon as it returns. The disk is then as it would be
    /// after a restart.
    fn cut_after<T>(&self, work: impl FnOnce() -> T) -> T {
        let mut raw = File::open(self.device("before")).unwrap();
        let mut held = vec![0; self.size * MB];
        let done = work();
        let began = Instant::now();
        raw.read_exact(&mut held).unwrap();
        println!("  the disk was read in {:?}", began.elapsed());
        drop(raw);
        self.detach("before");
        let after = self.image("after");
        let create = format!(
            "create vdisk file=\"{after}\" maximum={} type=expandable",
            self.size
        );
        diskpart(&[&create, "attach vdisk"]);
        let mut raw = OpenOptions::new()
            .write(true)
            .open(self.device("after"))
            .unwrap();
        for (at, part) in held.chunks(MB).enumerate() {
            // The new disk is empty already.
            if part.iter().any(|byte| *byte != 0) {
                raw.seek(SeekFrom::Start((at * MB) as u64)).unwrap();
                raw.write_all(part).unwrap();
            }
        }
        raw.sync_all().unwrap();
        drop(raw);
        self.detach("after");
        let select = format!("select vdisk file=\"{after}\"");
        diskpart(&[&select, "attach vdisk"]);
        let began = Instant::now();
        while fs::read_dir(&self.root).is_err() {
            assert!(began.elapsed() < Duration::from_secs(20), "not back");
            std::thread::sleep(Duration::from_millis(100));
        }
        done
    }

    fn detach(&self, name: &str) {
        run(
            "powershell",
            &["-NoProfile", "-Command", &self.dismount(name)],
        );
    }

    fn dismount(&self, name: &str) -> String {
        let image = self.image(name);
        format!("Dismount-DiskImage -ImagePath '{image}' | Out-Null")
    }
}

/// The letter is free for the next disk, also after a failure.
impl Drop for Disk {
    fn drop(&mut self) {
        for name in ["before", "after"] {
            let _ = Command::new("powershell")
                .args(["-NoProfile", "-Command", &self.dismount(name)])
                .output();
        }
    }
}

/// Every folder and file under `root`, by its path inside, with its bytes.
fn tree(root: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).unwrap_or_else(|e| panic!("{folder:?}: {e}")) {
            let path = entry.unwrap().path();
            let inside = path.strip_prefix(root).unwrap().to_owned();
            if path.is_dir() {
                found.push((inside, None));
                folders.push(path);
            } else {
                found.push((inside, Some(fs::read(&path).unwrap())));
            }
        }
    }
    found.sort();
    found
}

fn fill(folder: &Path) {
    fs::create_dir_all(folder.join("inner/empty")).unwrap();
    for n in 0..20_u8 {
        let data: Vec<u8> = (0..150_000_usize).map(|i| (i % 249) as u8 ^ n).collect();
        let place = if n % 2 == 0 { "inner" } else { "" };
        fs::write(folder.join(place).join(format!("file {n}")), data).unwrap();
    }
    // NTFS keeps those of a few hundred bytes among its own notes.
    fs::create_dir(folder.join("small")).unwrap();
    for n in 0..400_usize {
        let data: Vec<u8> = (0..n * 23).map(|i| (i % 247) as u8 ^ n as u8).collect();
        fs::write(folder.join("small").join(format!("file {n}")), data).unwrap();
    }
}

/// Bring a folder to the disk, or to another place on it, and cut the power once the job says
/// that it is done, or at the report that `stop` picks.
fn check(format: &str, operation: Transfer, within: bool, stop: Option<fn(&JobProgress) -> bool>) {
    println!(
        "{format}: {operation:?}, within the disk: {within}, stopped: {}",
        stop.is_some()
    );
    let disk = Disk::new(format);
    let here = tempfile::tempdir().unwrap();
    let from = if within {
        disk.root.join("from")
    } else {
        here.path().join("from")
    };
    let source = from.join("photos");
    let into = disk.root.join("into");
    fill(&source);
    fs::create_dir(&into).unwrap();
    let expected = tree(&source);
    let jobs = here.path().join("jobs");
    let settled = Command::new("powershell")
        .args(["-NoProfile", "-Command"])
        .arg(format!(
            "Write-VolumeCache {}",
            &disk.root.to_str().unwrap()[..1]
        ))
        .status();
    assert!(settled.unwrap().success());
    disk.cut_after(|| {
        let sources = [source.clone()];
        let mut job = Job::create(&jobs, &sources, &into, operation, |_| Ok(())).unwrap();
        let mut stopped = false;
        let outcome = job.run(|progress| {
            if stop.is_some_and(|stop| stop(&progress)) {
                stopped = true;
                return Err(io::ErrorKind::Interrupted.into());
            }
            Ok(())
        });
        assert_eq!(stopped, stop.is_some());
        if !stopped {
            let outcome = outcome.unwrap();
            assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
            assert!(
                !outcome.cached_writes,
                "it says that the disk confirmed nothing"
            );
        }
    });
    if stop.is_some() {
        let pending = pending_jobs(&jobs);
        assert_eq!(pending.len(), 1, "the job isn't kept to retry");
        let outcome = Job::open(&pending[0].journal).unwrap().run(|_| Ok(()));
        let outcome = outcome.unwrap();
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    }
    assert_eq!(tree(&into.join("photos")), expected);
    if operation == Transfer::Move {
        assert!(!source.exists(), "the original was left");
    } else {
        assert_eq!(tree(&source), expected);
    }
}

fn finished(format: &str) {
    check(format, Transfer::Copy, false, None);
    check(format, Transfer::Copy, true, None);
    check(format, Transfer::Move, false, None);
    check(format, Transfer::Move, true, None);
}

fn stopped(format: &str) {
    let ready = |progress: &JobProgress| matches!(progress, JobProgress::Ready { .. });
    let named = |progress: &JobProgress| matches!(progress, JobProgress::Published { .. });
    check(format, Transfer::Move, false, Some(ready));
    check(format, Transfer::Move, false, Some(named));
    check(format, Transfer::Move, true, Some(named));
}

#[test]
#[ignore = "makes disk images, and needs an administrator"]
fn a_finished_job_outlives_a_power_cut() {
    finished("ntfs");
}

#[test]
#[ignore = "makes disk images, and needs an administrator"]
fn a_job_goes_on_after_a_power_cut() {
    stopped("ntfs");
}

/// Where a copy on the same disk shares its blocks with the original.
#[test]
#[ignore = "makes disk images, and needs an administrator"]
fn jobs_on_refs_outlive_a_power_cut() {
    finished("refs");
    stopped("refs");
}

//! WIN-CI02: a drive that goes away during a copy or a move, to it and from it. The drives are
//! disk images made for the test, detached while a file is half copied. The job must stop, a retry
//! without the drive must fail and write nothing, and a retry with the drive back must leave every
//! file whole. `XXPLORER_TEST_PULL` is `P:\=image` for each, with `;` between them, and needs an
//! administrator. `XXPLORER_TEST_DROP` is `folder;stop;start`: a folder on a share, and command
//! lines that stop and start its server, for the same with a share.
#![cfg(windows)]

use std::fs::{self, FileTimes, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, UNIX_EPOCH};

use xx_ops::{Job, JobProgress, Transfer, pending_jobs};

const FILES: usize = 10;
const FILE_SIZE: usize = 6 << 20;

struct Drive {
    root: PathBuf,
    kind: Kind,
}

enum Kind {
    Image(String),
    /// The command lines that stop and start its server.
    Share(String, String),
}

impl Drive {
    fn plug_in(&self) {
        match &self.kind {
            Kind::Image(image) => diskpart(image, "attach"),
            Kind::Share(_, start) => command(start),
        }
        let started = Instant::now();
        // Windows keeps for a while that a server was gone.
        while fs::read_dir(&self.root).is_err() {
            assert!(started.elapsed() < Duration::from_secs(90), "not back");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// As near to pulling the cable as a disk image gets: gone at once, open files or not.
    fn pull(&self) {
        match &self.kind {
            Kind::Image(image) => diskpart(image, "detach"),
            Kind::Share(stop, _) => command(stop),
        }
        assert!(fs::read_dir(&self.root).is_err(), "still there");
    }

    /// What a retry without it says.
    fn missing(&self) -> &'static str {
        match self.kind {
            Kind::Image(_) => "isn't connected",
            Kind::Share(..) => "doesn't answer",
        }
    }

    /// Copy and move, to the drive and from it, pulled at the moment that `when` picks.
    fn all_ways(&self, when: impl Fn(&JobProgress) -> bool) {
        let root = &self.root;
        // A test that failed may have left it out.
        if fs::read_dir(root).is_err() {
            self.plug_in();
        }
        for operation in [Transfer::Copy, Transfer::Move] {
            for to_it in [true, false] {
                println!("{} {operation:?}, to it: {to_it}", root.display());
                let here = tempfile::tempdir().unwrap();
                let there = tempfile::tempdir_in(root).unwrap();
                let (from, to) = match to_it {
                    true => (here.path(), there.path()),
                    false => (there.path(), here.path()),
                };
                let (source, into) = (from.join("photos"), to.join("copies"));
                fill(&source);
                fs::create_dir(&into).unwrap();
                let expected = tree(&source);
                // Write an explicit timestamp after the fixture is complete. SMB clients can
                // cache an earlier folder time from creation until the connection is dropped.
                if !to_it && matches!(self.kind, Kind::Share(..)) {
                    let modified = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
                    OpenOptions::new()
                        .access_mode(0x100) // FILE_WRITE_ATTRIBUTES
                        .custom_flags(0x0200_0000) // FILE_FLAG_BACKUP_SEMANTICS
                        .open(&source)
                        .unwrap()
                        .set_times(FileTimes::new().set_modified(modified))
                        .unwrap();
                    assert_eq!(fs::metadata(&source).unwrap().modified().unwrap(), modified);
                }
                let jobs = tempfile::tempdir().unwrap();
                let places = (source.as_path(), into.as_path(), jobs.path());
                pulled(self, places, operation, &when);
                assert_eq!(tree(&into.join("photos")), expected);
                assert_eq!(tree(&into).len(), FILES, "an extra file was left");
                match operation {
                    Transfer::Copy => assert_eq!(tree(&source), expected),
                    _ => assert!(!source.exists(), "the original was left"),
                }
            }
        }
    }
}

fn diskpart(image: &str, action: &str) {
    let script = tempfile::NamedTempFile::new().unwrap();
    let lines = format!("select vdisk file=\"{image}\"\r\n{action} vdisk\r\n");
    fs::write(script.path(), lines).unwrap();
    let ran = Command::new("diskpart")
        .arg("/s")
        .arg(script.path())
        .output();
    let ran = ran.unwrap();
    assert!(ran.status.success(), "{action}: {ran:?}");
}

fn command(line: &str) {
    let status = Command::new("cmd").args(["/c", line]).status().unwrap();
    assert!(status.success(), "{line}");
}

/// Files that differ in every block, so a block missing or repeated shows.
fn fill(folder: &Path) {
    fs::create_dir_all(folder.join("inner")).unwrap();
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    for n in 0..FILES {
        let mut data = Vec::with_capacity(FILE_SIZE);
        while data.len() < FILE_SIZE {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            data.extend_from_slice(&state.to_le_bytes());
        }
        let place = match n % 3 {
            0 => folder.join("inner"),
            _ => folder.to_owned(),
        };
        fs::write(place.join(format!("file {n}.bin")), data).unwrap();
    }
}

/// Every file under `root`, by its path inside, with its bytes.
fn tree(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy();
            assert!(!name.starts_with(".xxpart"), "a stage was left: {path:?}");
            if path.is_dir() {
                folders.push(path);
            } else {
                let inside = path.strip_prefix(root).unwrap().to_owned();
                found.push((inside, fs::read(&path).unwrap()));
            }
        }
    }
    found.sort();
    found
}

/// Run the job, pulling `drive` at the first report that `when` picks; then retry while it is
/// out, and again once it is back.
fn pulled(
    drive: &Drive,
    (source, into, jobs): (&Path, &Path, &Path),
    operation: Transfer,
    when: impl Fn(&JobProgress) -> bool,
) {
    let mut out = false;
    let sources = [source.to_owned()];
    let mut job = Job::create(jobs, &sources, into, operation, |_| Ok(())).unwrap();
    let outcome = job.run(|progress| -> io::Result<()> {
        if !out && when(&progress) {
            drive.pull();
            out = true;
        }
        Ok(())
    });
    assert!(out, "the job ended before the drive was pulled");
    match &outcome {
        // It needed nothing more of the drive. The caller looks at what is there.
        Ok(outcome) if outcome.errors.is_empty() => {
            println!("  done without the drive");
            assert!(pending_jobs(jobs).is_empty());
            return drive.plug_in();
        }
        Ok(outcome) => println!("  {:#}", outcome.errors[0].error),
        Err(error) => println!("  stopped: {error:#}"),
    }
    drop(job);

    let pending = pending_jobs(jobs);
    assert_eq!(pending.len(), 1, "the job isn't kept to retry");
    let said = match Job::open(&pending[0].journal).and_then(|mut job| job.run(|_| Ok(()))) {
        Ok(outcome) => {
            assert!(!outcome.errors.is_empty(), "no error: {outcome:?}");
            format!("{:#}", outcome.errors[0].error)
        }
        Err(error) => format!("{error:#}"),
    };
    println!("  without the drive: {said}");
    assert!(said.contains(drive.missing()), "{said}");

    drive.plug_in();
    let pending = pending_jobs(jobs);
    assert_eq!(pending.len(), 1, "the job isn't kept to retry");
    let mut job = Job::open(&pending[0].journal).unwrap();
    let outcome = job.run(|_| Ok(())).unwrap();
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert!(pending_jobs(jobs).is_empty());
}

/// Each drive, for one moment to pull it.
fn everywhere(when: impl Fn(&JobProgress) -> bool) {
    let given = std::env::var("XXPLORER_TEST_PULL").expect("XXPLORER_TEST_PULL names the drives");
    for given in given.split(';') {
        let (root, image) = given.split_once('=').unwrap();
        let drive = Drive {
            root: root.into(),
            kind: Kind::Image(image.into()),
        };
        drive.all_ways(&when);
    }
}

fn halfway(progress: &JobProgress) -> bool {
    let half = (FILES * FILE_SIZE / 2) as u64;
    matches!(progress, JobProgress::Copying { bytes, .. } if *bytes > half)
}

#[test]
#[ignore = "needs disk images to detach, and an administrator"]
fn a_drive_pulled_in_the_middle_of_a_file() {
    everywhere(halfway);
}

#[test]
#[ignore = "needs disk images to detach, and an administrator"]
fn a_drive_pulled_once_everything_is_copied() {
    everywhere(|progress| matches!(progress, JobProgress::Ready { .. }));
}

#[test]
#[ignore = "needs disk images to detach, and an administrator"]
fn a_drive_pulled_as_the_copy_gets_its_name() {
    everywhere(|progress| matches!(progress, JobProgress::Published { .. }));
}

#[test]
#[ignore = "needs a share whose server may be stopped"]
fn a_share_whose_server_stops_during_a_job() {
    let given = std::env::var("XXPLORER_TEST_DROP").expect("XXPLORER_TEST_DROP names it");
    let [root, stop, start] = given.splitn(3, ';').collect::<Vec<_>>()[..] else {
        panic!("three parts");
    };
    let share = Drive {
        root: root.into(),
        kind: Kind::Share(stop.into(), start.into()),
    };
    share.all_ways(halfway);
}

//! WIN-O06. Real dual-volume safety fixtures. The second volume must be disposable.

#![cfg(windows)]

use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use xx_ops::windows::{
    Dir,
    move_job::{MoveCheckpoint, MoveCompletion, MoveJournal, MoveRequest},
};

const SOURCE: &str = "source";
const TARGET: &str = "moved";
const JOB: &str = "fixture";
const DATA: &[u8] = b"cross-volume file contents that must survive any interruption";
const ZONE: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\n";
const NOTE: &[u8] = b"auxiliary user data which cannot be lost";

fn second_volume() -> PathBuf {
    PathBuf::from(
        std::env::var_os("XXPLORER_TEST_MOVE_VOLUME").expect("disposable second NTFS volume"),
    )
}

struct Fixture {
    _source: tempfile::TempDir,
    _destination: tempfile::TempDir,
    source: PathBuf,
    destination: PathBuf,
    jobs: PathBuf,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let from = tempfile::tempdir()?;
        let to = tempfile::tempdir_in(second_volume())?;
        let source = from.path().join("origin");
        let destination = to.path().join("destination");
        let jobs = from.path().join("jobs");
        for path in [&source, &destination, &jobs] {
            fs::create_dir(path)?;
        }
        let path = source.join(SOURCE);
        fs::write(&path, DATA)?;
        fs::write(ads(&path, ":Zone.Identifier"), ZONE)?;
        fs::write(ads(&path, ":annotation"), NOTE)?;
        Ok(Self {
            _source: from,
            _destination: to,
            source,
            destination,
            jobs,
        })
    }

    fn begin(&self) -> io::Result<MoveJournal> {
        let source = Dir::open_absolute(&self.source)?;
        let destination = Dir::open_absolute(&self.destination)?;
        MoveJournal::begin(
            &Dir::open_absolute(&self.jobs)?,
            JOB,
            request(&source, &destination)?,
            |_| Ok(()),
        )
    }

    fn reopen(&self) -> io::Result<MoveJournal> {
        MoveJournal::open(&Dir::open_absolute(&self.jobs)?, JOB)
    }

    fn check_finished(&self) -> io::Result<()> {
        intact(&self.destination.join(TARGET))?;
        assert!(!self.source.join(SOURCE).try_exists()?);
        assert!(!self.source.join(".xxpart-fixture-source").try_exists()?);
        assert!(!self.destination.join(".xxpart-fixture-copy").try_exists()?);
        Ok(())
    }
}

fn request<'a>(source: &'a Dir, destination: &'a Dir) -> io::Result<MoveRequest<'a>> {
    let source_name = OsStr::new(SOURCE);
    Ok(MoveRequest {
        source,
        source_name,
        source_stamp: source.open_entry(source_name)?.stamp()?,
        destination,
        destination_name: OsStr::new(TARGET),
    })
}

fn ads(path: &Path, name: &str) -> PathBuf {
    let mut value = path.as_os_str().to_owned();
    value.push(name);
    PathBuf::from(value)
}

fn intact(path: &Path) -> io::Result<()> {
    assert_eq!(fs::read(path)?, DATA);
    assert_eq!(fs::read(ads(path, ":Zone.Identifier"))?, ZONE);
    assert_eq!(fs::read(ads(path, ":annotation"))?, NOTE);
    Ok(())
}

#[test]
fn same_volume_request_is_refused_without_state_or_data_changes() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let source = root.join("from");
    let target = root.join("to");
    let jobs = root.join("jobs");
    for dir in [&source, &target, &jobs] {
        fs::create_dir(dir)?;
    }
    fs::write(source.join(SOURCE), DATA)?;
    let from = Dir::open_absolute(&source)?;
    let to = Dir::open_absolute(&target)?;
    let error = MoveJournal::begin(
        &Dir::open_absolute(&jobs)?,
        JOB,
        request(&from, &to)?,
        |_| Ok(()),
    )
    .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(fs::read(source.join(SOURCE))?, DATA);
    assert_eq!(fs::read_dir(&source)?.count(), 1);
    assert!(fs::read_dir(&target)?.next().is_none());
    assert!(fs::read_dir(&jobs)?.next().is_none());
    Ok(())
}

#[test]
#[ignore = "requires a second smaller disposable NTFS volume"]
fn insufficient_target_space_is_rejected_before_creating_any_artifact() -> io::Result<()> {
    let fixture = Fixture::new()?;
    let path = fixture.source.join(SOURCE);
    let output = Command::new("fsutil.exe")
        .args([
            OsStr::new("sparse"),
            OsStr::new("setflag"),
            path.as_os_str(),
        ])
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }
    OpenOptions::new()
        .write(true)
        .open(&path)?
        .set_len(512 * 1024 * 1024 + 1)?;
    let from = Dir::open_absolute(&fixture.source)?;
    let to = Dir::open_absolute(&fixture.destination)?;
    let request = request(&from, &to)?;
    let check = request.preflight()?;
    let cluster = check.allocation_unit;
    let expected = request.source_stamp.len.div_ceil(cluster) * cluster
        + (ZONE.len() as u64).div_ceil(cluster) * cluster
        + (NOTE.len() as u64).div_ceil(cluster) * cluster
        + cluster;
    assert_eq!(check.required, expected);
    assert!(!check.fits(), "fixture target must be smaller: {check:?}");
    let error = MoveJournal::begin(&Dir::open_absolute(&fixture.jobs)?, JOB, request, |_| {
        panic!("copy must not start")
    })
    .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::StorageFull);
    assert_eq!(fs::metadata(path)?.len(), request.source_stamp.len);
    assert_eq!(fs::read_dir(&fixture.source)?.count(), 1);
    assert!(fs::read_dir(&fixture.destination)?.next().is_none());
    assert!(fs::read_dir(&fixture.jobs)?.next().is_none());
    println!("physical fixture preflight refused: {check:?}");
    Ok(())
}

#[test]
#[ignore = "requires a second disposable NTFS volume"]
fn changed_destination_stream_blocks_source_retirement() -> io::Result<()> {
    let fixture = Fixture::new()?;
    let mut journal = fixture.begin()?;
    let stopped = journal
        .resume(|point| {
            if point == MoveCheckpoint::RetirementRecorded {
                Err(io::Error::from(io::ErrorKind::Interrupted))
            } else {
                Ok(())
            }
        })
        .unwrap_err();
    assert_eq!(stopped.kind(), io::ErrorKind::Interrupted);
    let retained = journal.quarantine_hint();
    intact(&retained)?;
    drop(journal);
    fs::write(
        ads(&fixture.destination.join(TARGET), ":annotation"),
        vec![b'x'; NOTE.len()],
    )?;
    let mut recovered = fixture.reopen()?;
    assert!(recovered.resume(|_| Ok(())).is_err());
    assert!(!recovered.is_finished());
    intact(&retained)?;
    assert!(!fixture.source.join(SOURCE).try_exists()?);
    assert_eq!(
        fs::read(ads(&fixture.destination.join(TARGET), ":annotation"))?,
        vec![b'x'; NOTE.len()]
    );
    let origin = fixture.source.join(SOURCE);
    fs::write(&origin, b"intervening original-name occupant")?;
    assert!(recovered.restore_source(|_| Ok(())).is_err());
    intact(&retained)?;
    let occupant = fixture.source.join("unrelated");
    fs::rename(&origin, &occupant)?;
    assert!(
        recovered
            .restore_source(|point| if point == MoveCheckpoint::SourceRestored {
                Err(io::Error::from(io::ErrorKind::Interrupted))
            } else {
                Ok(())
            })
            .is_err()
    );
    drop(recovered);
    let mut recovering = fixture.reopen()?;
    assert_eq!(
        recovering.resume(|_| Ok(()))?,
        MoveCompletion::SourceRestored
    );
    intact(&origin)?;
    assert_eq!(fs::read(occupant)?, b"intervening original-name occupant");
    assert!(!retained.try_exists()?);
    Ok(())
}

#[test]
#[ignore = "requires a second disposable NTFS volume for the parent test"]
fn resumes_move_after_worker_termination_at_each_persisted_and_native_boundary() -> io::Result<()> {
    const CHILD_JOBS: &str = "XXPLORER_TEST_MOVE_CHILD_JOBS";
    const POINT: &str = "XXPLORER_TEST_MOVE_POINT";
    const RESTORE: &str = "XXPLORER_TEST_MOVE_RESTORE";
    const TEST: &str =
        "resumes_move_after_worker_termination_at_each_persisted_and_native_boundary";
    if let Some(jobs) = std::env::var_os(CHILD_JOBS) {
        let jobs = PathBuf::from(jobs);
        let at = std::env::var(POINT).expect("child checkpoint");
        let mut journal = MoveJournal::open(&Dir::open_absolute(&jobs)?, JOB)?;
        let report = |position| {
            if format!("{position:?}") == at {
                fs::write(jobs.join("worker-checkpoint"), [])?;
                loop {
                    std::thread::park();
                }
            }
            Ok(())
        };
        if std::env::var_os(RESTORE).is_some() {
            journal.restore_source(report)?;
        } else {
            journal.resume(report)?;
        }
        panic!("worker did not reach {at}");
    }

    struct Reap(Child);
    impl Drop for Reap {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    for point in [
        MoveCheckpoint::Published,
        MoveCheckpoint::PublicationRecorded,
        MoveCheckpoint::SourceQuarantined,
        MoveCheckpoint::QuarantineRecorded,
        MoveCheckpoint::RetirementRecorded,
        MoveCheckpoint::SourceUnlinked,
        MoveCheckpoint::Finished,
        MoveCheckpoint::RestorationRecorded,
        MoveCheckpoint::SourceRestored,
        MoveCheckpoint::RestorationFinished,
    ] {
        let fixture = Fixture::new()?;
        let mut journal = fixture.begin()?;
        let restore = matches!(
            point,
            MoveCheckpoint::RestorationRecorded
                | MoveCheckpoint::SourceRestored
                | MoveCheckpoint::RestorationFinished
        );
        if restore {
            let error = journal
                .resume(|position| {
                    if position == MoveCheckpoint::RetirementRecorded {
                        Err(io::Error::from(io::ErrorKind::Interrupted))
                    } else {
                        Ok(())
                    }
                })
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        }
        let quarantine = journal.quarantine_hint();
        drop(journal);
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args(["--ignored", "--exact", TEST])
            .env(CHILD_JOBS, &fixture.jobs)
            .env(POINT, format!("{point:?}"))
            .stdout(Stdio::null());
        if restore {
            command.env(RESTORE, "1");
        }
        let mut worker = Reap(command.spawn()?);
        let deadline = Instant::now() + Duration::from_secs(30);
        while !fixture.jobs.join("worker-checkpoint").try_exists()? {
            if let Some(status) = worker.0.try_wait()? {
                panic!("worker exited before {point:?}: {status}");
            }
            assert!(Instant::now() < deadline, "worker did not reach {point:?}");
            std::thread::sleep(Duration::from_millis(25));
        }
        worker.0.kill()?;
        assert!(!worker.0.wait()?.success());
        intact(&fixture.destination.join(TARGET))?;
        match point {
            MoveCheckpoint::Published
            | MoveCheckpoint::PublicationRecorded
            | MoveCheckpoint::SourceRestored
            | MoveCheckpoint::RestorationFinished => intact(&fixture.source.join(SOURCE))?,
            MoveCheckpoint::SourceQuarantined
            | MoveCheckpoint::QuarantineRecorded
            | MoveCheckpoint::RetirementRecorded
            | MoveCheckpoint::RestorationRecorded => intact(&quarantine)?,
            _ => assert!(!quarantine.try_exists()?),
        }
        let mut resumed = fixture.reopen()?;
        let completion = resumed
            .resume(|_| Ok(()))
            .unwrap_or_else(|err| panic!("recovery from {point:?}: {err}"));
        assert!(resumed.is_finished());
        assert!(
            resumed.cleanup_error().is_none(),
            "{:?}",
            resumed.cleanup_error()
        );
        let report = resumed.durability().clone();
        drop(resumed);
        let done = fixture.reopen()?;
        assert_eq!(done.durability(), &report);
        if restore {
            assert_eq!(completion, MoveCompletion::SourceRestored);
            intact(&fixture.source.join(SOURCE))?;
            assert!(!fixture.source.join(".xxpart-fixture-source").try_exists()?);
        } else {
            assert_eq!(completion, MoveCompletion::Moved);
            fixture.check_finished()?;
        }
    }
    Ok(())
}

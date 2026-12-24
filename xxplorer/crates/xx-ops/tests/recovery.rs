#![cfg(unix)]

use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use xx_ops::{Job, JobProgress, Transfer, pending_jobs};

struct Fixture {
    root: tempfile::TempDir,
    src: PathBuf,
    dst: PathBuf,
    jobs: PathBuf,
}

fn quiet(_: JobProgress) -> io::Result<()> {
    Ok(())
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let src = root.path().join("source");
        let dst = root.path().join("target");
        let jobs = root.path().join("jobs");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dst).unwrap();
        Self {
            root,
            src,
            dst,
            jobs,
        }
    }

    fn create(&self, names: &[&OsStr], operation: Transfer) -> Job {
        let paths: Vec<_> = names.iter().map(|name| self.src.join(name)).collect();
        Job::create(&self.jobs, &paths, &self.dst, operation, quiet).unwrap()
    }
}

#[test]
fn preserves_sparse_data_byte_names_links_and_xattrs() {
    let f = Fixture::new();
    let source = f.src.join("tree");
    fs::create_dir(&source).unwrap();
    #[cfg(target_os = "linux")]
    let filename = OsStr::from_bytes(b"sparse-\xff");
    #[cfg(target_os = "macos")]
    let filename = OsStr::new("sparse-é");
    let sparse = source.join(filename);
    let mut file = fs::File::create(&sparse).unwrap();
    file.write_all(b"start").unwrap();
    if cfg!(target_os = "macos") {
        // A trailing hole stays sparse on APFS after fsync.
        file.set_len(16 * 1024 * 1024).unwrap();
    } else {
        file.seek(SeekFrom::Start(16 * 1024 * 1024)).unwrap();
        file.write_all(b"end").unwrap();
    }
    file.sync_all().unwrap();
    let xattr = OsStr::new(if cfg!(target_os = "macos") {
        "com.apple.quarantine"
    } else {
        "user.xxplorer-test"
    });
    let attribute = if cfg!(target_os = "macos") {
        &b"0081;00000000;xxplorer-test;"[..]
    } else {
        &b"tag"[..]
    };
    rustix::fs::setxattr(&sparse, xattr, attribute, rustix::fs::XattrFlags::empty()).unwrap();
    symlink(filename, source.join("link")).unwrap();

    let mut job = f.create(&[OsStr::new("tree")], Transfer::Copy);
    let report = job.run(quiet).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.completed, 1);
    let target = f.dst.join("tree").join(filename);
    assert_eq!(fs::read(&target).unwrap(), fs::read(&sparse).unwrap());
    assert_eq!(
        fs::read_link(f.dst.join("tree/link")).unwrap(),
        Path::new(filename)
    );
    let mut value = vec![0; attribute.len()];
    assert_eq!(
        rustix::fs::getxattr(&target, xattr, &mut value[..]).unwrap(),
        attribute.len()
    );
    assert_eq!(&value, attribute);
    assert!(fs::metadata(&sparse).unwrap().blocks() < 1024);
    assert!(fs::metadata(&target).unwrap().blocks() < 1024);
}

/// A child forked by another thread holds copies of every descriptor, and so the journal's
/// lock, until it execs. A job dropped in that window must still be found by recovery and
/// reopened by Retry, not taken for one that is running (this was the flaky
/// `enospc_leaves_only_a_private_stage_and_retry_publishes`).
#[test]
fn a_read_only_file_keeps_its_attributes() {
    let f = Fixture::new();
    let source = f.src.join("file");
    fs::write(&source, b"data").unwrap();
    rustix::fs::setxattr(
        &source,
        "user.note",
        b"kept",
        rustix::fs::XattrFlags::empty(),
    )
    .unwrap();
    fs::set_permissions(&source, fs::Permissions::from_mode(0o444)).unwrap();
    let outcome = f
        .create(&[OsStr::new("file")], Transfer::Copy)
        .run(quiet)
        .unwrap();
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    let copied = f.dst.join("file");
    assert_eq!(fs::metadata(&copied).unwrap().mode() & 0o777, 0o444);
    let mut value = [0; 8];
    let size = rustix::fs::getxattr(&copied, "user.note", &mut value).unwrap();
    assert_eq!(&value[..size], b"kept");
}

#[test]
fn a_journal_let_go_while_a_child_is_forking_is_still_found() {
    use std::io::Read;
    use std::os::unix::process::CommandExt;

    let f = Fixture::new();
    fs::write(f.src.join("data"), b"data").unwrap();
    let job = f.create(&[OsStr::new("data")], Transfer::Copy);
    let journal = job.path().to_owned();
    let (mut forked, signal) = std::io::pipe().unwrap();
    let spawner = std::thread::spawn(move || {
        let mut command = Command::new("true");
        // SAFETY: between fork and exec the hook only calls write(2) and nanosleep(2), which
        // are async-signal-safe, and allocates nothing.
        unsafe {
            command.pre_exec(move || {
                (&signal).write_all(b"!")?;
                std::thread::sleep(Duration::from_millis(300));
                Ok(())
            });
        }
        command.status().unwrap()
    });
    // The child has forked and holds the journal's descriptor until it execs.
    forked.read_exact(&mut [0]).unwrap();
    drop(job);
    let found = pending_jobs(&f.jobs);
    assert_eq!(found.len(), 1, "recovery found the job");
    assert_eq!(found[0].journal, journal);
    let mut job = Job::open(&journal).unwrap();
    assert!(spawner.join().unwrap().success());
    assert_eq!(job.run(quiet).unwrap().completed, 1);
    assert_eq!(fs::read(f.dst.join("data")).unwrap(), b"data");
}

/// A job running in this process is reported as running at once, not after waiting for its
/// lock to settle.
#[test]
fn a_job_running_here_is_skipped_without_waiting() {
    let f = Fixture::new();
    fs::write(f.src.join("data"), b"data").unwrap();
    let job = f.create(&[OsStr::new("data")], Transfer::Copy);
    let started = Instant::now();
    assert!(
        pending_jobs(&f.jobs).is_empty(),
        "a live journal stays locked"
    );
    assert!(Job::open(job.path()).is_err());
    assert!(started.elapsed() < Duration::from_millis(250));
    drop(job);
    assert_eq!(pending_jobs(&f.jobs).len(), 1);
}

#[test]
fn enospc_leaves_only_a_private_stage_and_retry_publishes() {
    let f = Fixture::new();
    fs::write(f.src.join("data"), vec![7_u8; 2 * 1024 * 1024]).unwrap();
    let mut job = f.create(&[OsStr::new("data")], Transfer::Copy);
    let report = job
        .run(|update| match update {
            JobProgress::Copying { bytes, .. } if bytes > 0 => Err(rustix::io::Errno::NOSPC.into()),
            _ => Ok(()),
        })
        .unwrap();
    assert_eq!(report.errors.len(), 1);
    assert!(!f.dst.join("data").exists());
    assert_eq!(fs::read_dir(&f.dst).unwrap().count(), 1);
    let journal = job.path().to_owned();
    assert!(
        pending_jobs(&f.jobs).is_empty(),
        "a live journal must stay locked"
    );
    drop(job);
    assert_eq!(pending_jobs(&f.jobs)[0].journal, journal);
    let mut job = Job::open(&journal).unwrap();
    assert_eq!(job.run(quiet).unwrap().completed, 1);
    assert_eq!(
        fs::read(f.dst.join("data")).unwrap(),
        fs::read(f.src.join("data")).unwrap()
    );
    assert_eq!(fs::read_dir(&f.dst).unwrap().count(), 1);
}

#[test]
fn link_on_the_same_filesystem_keeps_the_source() {
    let f = Fixture::new();
    let name = if cfg!(target_os = "macos") {
        OsStr::new("data-日本語")
    } else {
        OsStr::from_bytes(b"data-\xff")
    };
    let source = f.src.join(name);
    fs::write(&source, b"source").unwrap();
    let mut job = f.create(&[name], Transfer::Link);
    let report = job.run(quiet).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(fs::read_link(f.dst.join(name)).unwrap(), source);
    assert_eq!(fs::read(source).unwrap(), b"source");
}

#[test]
fn overwrite_keeps_the_old_file_until_staged_and_recovers_after_publish() {
    let f = Fixture::new();
    let source = f.src.join("data");
    let target = f.dst.join("data");
    fs::write(&source, b"incoming").unwrap();
    fs::write(&target, b"existing").unwrap();
    let old = fs::metadata(&target).unwrap().ino();
    let mut job = f.create(&[OsStr::new("data")], Transfer::Copy);
    let initial = job.run(quiet).unwrap();
    let details = initial.errors[0].conflict_details.unwrap();
    assert_eq!(details.source.size, Some(8));
    assert_eq!(details.destination.size, Some(8));
    job.overwrite(details.overwrite.unwrap()).unwrap();
    let interrupted = job
        .run(|event| {
            if matches!(event, JobProgress::Ready { .. }) {
                assert_eq!(fs::read(&target).unwrap(), b"existing");
                assert_eq!(fs::metadata(&target).unwrap().ino(), old);
            }
            if matches!(event, JobProgress::Published { .. }) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            Ok(())
        })
        .unwrap_err();
    assert_eq!(
        interrupted.downcast_ref::<io::Error>().unwrap().kind(),
        io::ErrorKind::Interrupted
    );
    assert_eq!(fs::read(&target).unwrap(), b"incoming");
    assert_eq!(fs::read(&source).unwrap(), b"incoming");
    let published = fs::metadata(&target).unwrap().ino();
    let journal = job.path().to_owned();
    drop(job);
    let report = Job::open(&journal).unwrap().run(quiet).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(fs::metadata(&target).unwrap().ino(), published);
    assert_eq!(fs::read_dir(&f.dst).unwrap().count(), 1);
}

#[test]
fn overwrite_refuses_a_new_occupant_and_can_keep_both_afterward() {
    let f = Fixture::new();
    let source = f.src.join("data");
    let target = f.dst.join("data");
    fs::write(&source, b"incoming").unwrap();
    fs::write(&target, b"existing").unwrap();
    let mut job = f.create(&[OsStr::new("data")], Transfer::Move);
    let initial = job.run(quiet).unwrap();
    job.overwrite(
        initial.errors[0]
            .conflict_details
            .unwrap()
            .overwrite
            .unwrap(),
    )
    .unwrap();
    let late = job
        .run(|event| {
            if matches!(event, JobProgress::Ready { .. }) {
                fs::write(&target, b"replacement")?;
            }
            Ok(())
        })
        .unwrap();
    assert!(late.errors[0].conflict);
    assert_eq!(fs::read(&source).unwrap(), b"incoming");
    assert_eq!(fs::read(&target).unwrap(), b"replacement");
    let other = job.keep_both(0).unwrap();
    let report = job.run(quiet).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(fs::read(&target).unwrap(), b"replacement");
    assert_eq!(fs::read(f.dst.join(other)).unwrap(), b"incoming");
    assert!(!source.exists());
    assert_eq!(fs::read_dir(&f.dst).unwrap().count(), 2);
}

#[test]
fn late_conflict_keeps_both_without_recopying_after_torn_log_tail() {
    let f = Fixture::new();
    fs::write(f.src.join("data.txt"), b"source").unwrap();
    let mut job = f.create(&[OsStr::new("data.txt")], Transfer::Copy);
    let report = job
        .run(|update| {
            if matches!(update, JobProgress::Ready { .. }) {
                fs::write(f.dst.join("data.txt"), b"other writer")?;
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(report.errors.len(), 1);
    assert!(report.errors[0].conflict);
    let journal = job.path().to_owned();
    drop(job);
    OpenOptions::new()
        .append(true)
        .open(&journal)
        .unwrap()
        .write_all(b"{\"record\":\"nam")
        .unwrap();
    let mut job = Job::open(&journal).unwrap();
    assert_eq!(job.keep_both(0).unwrap(), OsStr::new("data (2).txt"));
    let report = job
        .run(|update| {
            assert!(!matches!(update, JobProgress::Copying { bytes, .. } if bytes > 0));
            Ok(())
        })
        .unwrap();
    assert_eq!(report.completed, 1);
    assert_eq!(fs::read(f.dst.join("data.txt")).unwrap(), b"other writer");
    assert_eq!(fs::read(f.dst.join("data (2).txt")).unwrap(), b"source");
}

#[test]
fn cross_device_move_keeps_a_replacement_in_the_original_path() {
    let mut f = Fixture::new();
    let device = std::env::var_os("XXPLORER_TEST_OTHER_FS")
        .map_or_else(|| PathBuf::from("/dev/shm"), PathBuf::from);
    if !device.is_dir() {
        return;
    }
    let other = tempfile::tempdir_in(device.canonicalize().unwrap()).unwrap();
    assert_ne!(
        fs::metadata(&f.src).unwrap().dev(),
        fs::metadata(other.path()).unwrap().dev()
    );
    f.dst = other.path().into();
    fs::create_dir(f.src.join("tree")).unwrap();
    fs::write(f.src.join("tree/one"), b"original").unwrap();
    symlink("missing", f.src.join("tree/link")).unwrap();
    let mut job = f.create(&[OsStr::new("tree")], Transfer::Move);
    let result = job.run(|update| match update {
        JobProgress::SourcePurgeStarted { .. } => Err(io::ErrorKind::Interrupted.into()),
        _ => Ok(()),
    });
    assert!(result.is_err());
    assert!(!f.src.join("tree").exists());
    assert_eq!(fs::read(f.dst.join("tree/one")).unwrap(), b"original");
    fs::create_dir(f.src.join("tree")).unwrap();
    fs::write(f.src.join("tree/one"), b"new data").unwrap();
    let journal = job.path().to_owned();
    drop(job);
    let mut job = Job::open(&journal).unwrap();
    let report = job.run(quiet).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.completed, 1);
    assert_eq!(fs::read(f.src.join("tree/one")).unwrap(), b"new data");
    assert_eq!(fs::read(f.dst.join("tree/one")).unwrap(), b"original");
    assert_eq!(fs::read_dir(&f.src).unwrap().count(), 1);
}

#[test]
fn eio_after_publish_reconciles_with_the_existing_inode() {
    let f = Fixture::new();
    fs::write(f.src.join("data"), b"source").unwrap();
    let mut job = f.create(&[OsStr::new("data")], Transfer::Copy);
    let failed = job
        .run(|update| match update {
            JobProgress::Published { .. } => Err(rustix::io::Errno::IO.into()),
            _ => Ok(()),
        })
        .unwrap();
    assert_eq!(failed.errors.len(), 1);
    let published = f.dst.join("data");
    let inode = fs::metadata(&published).unwrap().ino();
    let journal = job.path().to_owned();
    drop(job);
    let mut job = Job::open(&journal).unwrap();
    assert_eq!(job.run(quiet).unwrap().completed, 1);
    assert_eq!(fs::metadata(published).unwrap().ino(), inode);
}

#[test]
fn sigkill_during_copy_resumes_without_touching_done_items() {
    let f = Fixture::new();
    fs::write(f.src.join("first"), b"first completed item").unwrap();
    // Long enough that a Mac settles what came before it first.
    let second = vec![b'B'; 16 * 1024 * 1024];
    fs::create_dir(f.src.join("second")).unwrap();
    fs::write(f.src.join("second/a"), b"checkpoint").unwrap();
    fs::write(f.src.join("second/z"), &second).unwrap();
    let job = f.create(&[OsStr::new("first"), OsStr::new("second")], Transfer::Copy);
    let path = job.path().to_owned();
    drop(job);
    let marker = f.root.path().join("mid-copy");
    let mut subprocess = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "job_process", "--ignored", "--nocapture"])
        .env("XX_TEST_JOB", &path)
        .env("XX_TEST_MARKER", &marker)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    while !marker.exists() && Instant::now() < end {
        if let Some(status) = subprocess.try_wait().unwrap() {
            panic!("copy worker exited early: {status}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    subprocess.kill().unwrap();
    assert_eq!(subprocess.wait().unwrap().signal(), Some(9));
    assert!(marker.exists());
    let first = f.dst.join("first");
    let inode = fs::metadata(&first).unwrap().ino();
    assert!(!f.dst.join("second").exists());
    let stage = fs::read_dir(&f.dst)
        .unwrap()
        .flatten()
        .find(|entry| entry.file_name().as_bytes().starts_with(b".xxpart-"))
        .unwrap()
        .path();
    let checkpoint = fs::metadata(stage.join("item/a")).unwrap().ino();
    assert_eq!(pending_jobs(&f.jobs)[0].completed, 1);
    let mut job = Job::open(&path).unwrap();
    let report = job.run(quiet).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.completed, 2);
    assert_eq!(fs::metadata(first).unwrap().ino(), inode);
    assert_eq!(
        fs::metadata(f.dst.join("second/a")).unwrap().ino(),
        checkpoint
    );
    assert_eq!(fs::read(f.dst.join("second/z")).unwrap(), second);
}

/// V22: the copy names every entry the plan counted, from the item's name down, and a file
/// before its bytes are counted.
#[test]
fn every_entry_is_named_and_a_file_before_its_bytes() {
    let f = Fixture::new();
    fs::create_dir_all(f.src.join("album/inner")).unwrap();
    fs::write(f.src.join("album/a.txt"), b"alpha").unwrap();
    fs::write(f.src.join("album/inner/b.txt"), b"beta!").unwrap();
    fs::write(f.src.join("album/empty"), b"").unwrap();
    symlink("a.txt", f.src.join("album/link")).unwrap();
    fs::write(f.src.join("single"), b"one file").unwrap();
    let paths = [f.src.join("album"), f.src.join("single")];
    let mut planned = 0;
    let mut job = Job::create(&f.jobs, &paths, &f.dst, Transfer::Copy, |event| {
        if let JobProgress::Planning { entries, .. } = event {
            planned = entries;
        }
        Ok(())
    })
    .unwrap();
    // (item, path, is a file, the item's bytes while this entry was the last one named)
    let mut events: Vec<(usize, PathBuf, bool, u64)> = Vec::new();
    let outcome = job
        .run(|event| {
            match event {
                JobProgress::Entering { index, path, file } => events.push((index, path, file, 0)),
                JobProgress::Copying { index, bytes } if bytes > 0 => {
                    let last = events
                        .last_mut()
                        .expect("an entry is named before any bytes");
                    assert_eq!(last.0, index);
                    last.3 = last.3.max(bytes);
                }
                _ => {}
            }
            Ok(())
        })
        .unwrap();
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    let mut named: Vec<(usize, &Path, bool)> =
        events.iter().map(|e| (e.0, e.1.as_path(), e.2)).collect();
    named.sort();
    assert_eq!(
        named,
        vec![
            (0, Path::new("album"), false),
            (0, Path::new("album/a.txt"), true),
            (0, Path::new("album/empty"), true),
            (0, Path::new("album/inner"), false),
            (0, Path::new("album/inner/b.txt"), true),
            (0, Path::new("album/link"), false),
            (1, Path::new("single"), true),
        ],
        "every entry once"
    );
    assert_eq!(planned, named.len() as u64, "as many as the plan counted");
    // Bytes are a running total for the item, and only move while a file is the one named.
    let total = |index: usize| events.iter().filter(|e| e.0 == index).map(|e| e.3).max();
    assert_eq!((total(0), total(1)), (Some(10), Some(8)), "{events:?}");
    let folder = events.iter().find(|e| e.1 == Path::new("album")).unwrap();
    assert_eq!(folder.3, 0, "a folder has no bytes of its own");
    assert_eq!(fs::read(f.dst.join("album/inner/b.txt")).unwrap(), b"beta!");
}

#[test]
#[ignore = "subprocess for the SIGKILL test"]
fn job_process() {
    let path = PathBuf::from(std::env::var_os("XX_TEST_JOB").unwrap());
    let marker = PathBuf::from(std::env::var_os("XX_TEST_MARKER").unwrap());
    let mut job = Job::open(&path).unwrap();
    job.run(|update| {
        if matches!(update, JobProgress::Copying { index: 1, bytes } if bytes > b"checkpoint".len() as u64) {
            fs::write(&marker, b"copying")?;
            loop {
                std::thread::park();
            }
        }
        Ok(())
    })
    .unwrap();
}

#[test]
fn item_permission_error_does_not_abort_other_roots() {
    let f = Fixture::new();
    fs::write(f.src.join("denied"), b"one").unwrap();
    fs::write(f.src.join("allowed"), b"two").unwrap();
    let mut job = f.create(
        &[OsStr::new("denied"), OsStr::new("allowed")],
        Transfer::Copy,
    );
    let report = job
        .run(|progress| {
            if matches!(progress, JobProgress::Copying { index: 0, bytes } if bytes != 0) {
                Err(rustix::io::Errno::ACCESS.into())
            } else {
                Ok(())
            }
        })
        .unwrap();
    assert_eq!(report.completed, 1);
    assert_eq!(report.errors[0].source, f.src.join("denied"));
    assert!(!f.dst.join("denied").exists());
    assert_eq!(fs::read(f.dst.join("allowed")).unwrap(), b"two");
    job.skip(0).unwrap();
    let final_report = job.run(quiet).unwrap();
    assert!(final_report.errors.is_empty());
    assert_eq!(final_report.skipped, 1);
    assert_eq!(fs::read(f.src.join("denied")).unwrap(), b"one");
}

#[test]
fn batch_rename_releases_target_names_before_reusing_them() {
    let f = Fixture::new();
    let a = f.src.join("a");
    let aa = f.src.join("aa");
    fs::write(&a, b"short").unwrap();
    fs::write(&aa, b"long").unwrap();
    let mut job = Job::rename(
        &f.jobs,
        &f.src,
        &[(a.clone(), "aa".into()), (aa.clone(), "aaaa".into())],
        quiet,
    )
    .unwrap();
    assert_eq!(job.run(quiet).unwrap().completed, 2);
    assert!(!a.exists());
    assert_eq!(fs::read(aa).unwrap(), b"short");
    assert_eq!(fs::read(f.src.join("aaaa")).unwrap(), b"long");
}

#[cfg(target_os = "macos")]
#[test]
fn recovers_an_apfs_case_only_rename_after_publication() {
    let f = Fixture::new();
    let original = f.src.join("letter.txt");
    let renamed = f.src.join("LETTER.txt");
    fs::write(&original, b"document").unwrap();
    if !renamed.exists() {
        return; // A case-sensitive APFS fixture needs no alternate-spelling recovery.
    }
    let mut job = Job::rename(&f.jobs, &f.src, &[(original, "LETTER.txt".into())], quiet).unwrap();
    let result = job.run(|event| {
        if matches!(event, JobProgress::Published { .. }) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "stop after rename",
            ));
        }
        Ok(())
    });
    assert!(result.is_err() || !result.unwrap().errors.is_empty());
    let path = job.path().to_owned();
    drop(job);
    let mut resumed = Job::open(&path).unwrap();
    let outcome = resumed.run(quiet).unwrap();
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(fs::read(&renamed).unwrap(), b"document");
    let entries = fs::read_dir(&f.src)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    assert_eq!(entries, [OsStr::new("LETTER.txt")]);
}

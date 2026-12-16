//! Share backlog N5: the job engine on filesystems that behave like network shares
//! (`spikes/shares/RESULTS.md`). Each quirk is injected through `crate::quirks`, so these run on
//! any local filesystem. The same cases ran for real through `share-probe` on GVfs and kernel
//! mounts.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use crate::quirks::{self, *};
use crate::{Job, JobOutcome, JobProgress, Transfer};

fn quiet(_: JobProgress) -> io::Result<()> {
    Ok(())
}

struct Fixture {
    _root: tempfile::TempDir,
    src: PathBuf,
    dst: PathBuf,
    jobs: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("source");
        let dst = root.path().join("target");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dst).unwrap();
        Self {
            src,
            dst,
            jobs: root.path().join("jobs"),
            _root: root,
        }
    }

    /// A file `data` and a folder `tree` holding a file and a link to it.
    fn sources(&self) -> Vec<PathBuf> {
        fs::write(self.src.join("data"), b"incoming").unwrap();
        fs::create_dir(self.src.join("tree")).unwrap();
        fs::write(self.src.join("tree/inner.txt"), b"inner").unwrap();
        fs::set_permissions(
            self.src.join("tree/inner.txt"),
            fs::Permissions::from_mode(0o640),
        )
        .unwrap();
        symlink("inner.txt", self.src.join("tree/link")).unwrap();
        vec![self.src.join("data"), self.src.join("tree")]
    }

    fn job(&self, sources: &[PathBuf]) -> Job {
        Job::create(&self.jobs, sources, &self.dst, Transfer::Copy, quiet).unwrap()
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(&self.dst)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn assert_copied(&self) {
        assert_eq!(fs::read(self.dst.join("data")).unwrap(), b"incoming");
        assert_eq!(fs::read(self.dst.join("tree/inner.txt")).unwrap(), b"inner");
        assert_eq!(
            fs::read_link(self.dst.join("tree/link")).unwrap(),
            Path::new("inner.txt")
        );
        assert_eq!(
            self.names(),
            ["data", "tree"],
            "no stage or claim left behind"
        );
    }
}

fn clean(outcome: &JobOutcome) {
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
}

fn interrupted(result: anyhow::Result<JobOutcome>) {
    let err = result.expect_err("the injected crash stops the run");
    assert!(
        err.chain()
            .filter_map(|cause| cause.downcast_ref::<io::Error>())
            .any(|err| err.kind() == io::ErrorKind::Interrupted),
        "{err:#}"
    );
}

/// Run `f` with `on` injected, and clear it afterwards even if `f` panics.
pub(crate) fn with<T>(on: u32, f: impl FnOnce() -> T) -> T {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            quirks::set(0);
        }
    }
    let _reset = Reset;
    quirks::set(on);
    f()
}

#[test]
fn files_publish_by_hard_link_where_no_replace_is_refused() {
    let f = Fixture::new();
    let sources = f.sources();
    with(NO_REPLACE_INVAL, || {
        clean(&f.job(&sources).run(quiet).unwrap());
        f.assert_copied();
        // Copying again still never replaces.
        let again = f.job(&sources).run(quiet).unwrap();
        assert_eq!(again.errors.len(), 2);
        assert!(again.errors.iter().all(|e| e.conflict));
        assert_eq!(fs::read(f.dst.join("data")).unwrap(), b"incoming");
    });
}

#[test]
fn names_are_claimed_where_there_are_no_hard_links_either() {
    let f = Fixture::new();
    let sources = f.sources();
    with(NO_REPLACE_INVAL | NO_HARDLINK, || {
        clean(&f.job(&sources).run(quiet).unwrap());
        f.assert_copied();
    });
}

#[test]
fn a_crash_between_link_and_unlink_resumes_to_one_published_file() {
    let f = Fixture::new();
    let sources = f.sources();
    let mut job = f.job(&sources[..1]);
    with(NO_REPLACE_INVAL | CRASH_AFTER_LINK, || {
        interrupted(job.run(quiet))
    });
    // Both names exist: the published one and the staged one, one inode.
    let published = fs::metadata(f.dst.join("data")).unwrap().ino();
    let journal = job.path().to_owned();
    drop(job);
    with(NO_REPLACE_INVAL, || {
        clean(&Job::open(&journal).unwrap().run(quiet).unwrap());
    });
    assert_eq!(fs::metadata(f.dst.join("data")).unwrap().ino(), published);
    assert_eq!(fs::read(f.dst.join("data")).unwrap(), b"incoming");
    assert_eq!(f.names(), ["data"]);
}

#[test]
fn a_crash_after_claiming_a_folder_name_resumes_over_the_claim() {
    let f = Fixture::new();
    let sources = f.sources();
    let mut job = f.job(&sources[1..]);
    with(NO_REPLACE_INVAL | CRASH_AFTER_CLAIM, || {
        interrupted(job.run(quiet))
    });
    assert!(
        fs::read_dir(f.dst.join("tree")).unwrap().next().is_none(),
        "the claim is an empty folder"
    );
    let journal = job.path().to_owned();
    drop(job);
    with(NO_REPLACE_INVAL, || {
        clean(&Job::open(&journal).unwrap().run(quiet).unwrap());
    });
    assert_eq!(fs::read(f.dst.join("tree/inner.txt")).unwrap(), b"inner");
    assert_eq!(f.names(), ["tree"]);
}

#[test]
fn skipping_after_an_interrupted_claim_removes_the_claim() {
    let f = Fixture::new();
    let sources = f.sources();
    let mut job = f.job(&sources[1..]);
    with(NO_REPLACE_INVAL | CRASH_AFTER_CLAIM, || {
        interrupted(job.run(quiet))
    });
    with(NO_REPLACE_INVAL, || job.skip(0).unwrap());
    assert!(f.names().is_empty(), "{:?}", f.names());
}

#[test]
fn a_claim_someone_filled_is_a_conflict_not_a_replacement() {
    let f = Fixture::new();
    let sources = f.sources();
    let mut job = f.job(&sources[1..]);
    with(NO_REPLACE_INVAL | CRASH_AFTER_CLAIM, || {
        interrupted(job.run(quiet))
    });
    // Another client writes into the claimed folder before the job resumes.
    fs::write(f.dst.join("tree/theirs.txt"), b"theirs").unwrap();
    let journal = job.path().to_owned();
    drop(job);
    let outcome = with(NO_REPLACE_INVAL, || {
        Job::open(&journal).unwrap().run(quiet).unwrap()
    });
    assert_eq!(outcome.errors.len(), 1);
    assert!(outcome.errors[0].conflict, "{:?}", outcome.errors);
    assert_eq!(fs::read(f.dst.join("tree/theirs.txt")).unwrap(), b"theirs");
}

fn overwrite(f: &Fixture, on: u32) -> Job {
    fs::write(f.src.join("data"), b"incoming").unwrap();
    fs::write(f.dst.join("data"), b"existing").unwrap();
    let mut job = f.job(&[f.src.join("data")]);
    let first = with(on, || job.run(quiet).unwrap());
    let permit = first.errors[0].conflict_details.unwrap().overwrite.unwrap();
    job.overwrite(permit).unwrap();
    job
}

#[test]
fn overwrite_moves_the_old_item_aside_without_exchange() {
    for on in [EXCHANGE_INVAL, EXCHANGE_INVAL | NO_REPLACE_INVAL] {
        let f = Fixture::new();
        let mut job = overwrite(&f, on);
        with(on, || clean(&job.run(quiet).unwrap()));
        assert_eq!(fs::read(f.dst.join("data")).unwrap(), b"incoming");
        assert_eq!(f.names(), ["data"], "quirks {on:#b}");
    }
}

#[test]
fn a_crash_after_moving_the_old_item_aside_resumes_the_overwrite() {
    let f = Fixture::new();
    let on = EXCHANGE_INVAL | NO_REPLACE_INVAL;
    let mut job = overwrite(&f, on);
    with(on | CRASH_AFTER_DISPLACE, || interrupted(job.run(quiet)));
    assert!(!f.dst.join("data").exists(), "the old item is in the stage");
    let journal = job.path().to_owned();
    drop(job);
    with(on, || {
        clean(&Job::open(&journal).unwrap().run(quiet).unwrap())
    });
    assert_eq!(fs::read(f.dst.join("data")).unwrap(), b"incoming");
    assert_eq!(f.names(), ["data"]);
}

/// An overwrite interrupted while neither item has the name.
fn displaced(f: &Fixture) -> Job {
    let on = EXCHANGE_INVAL | NO_REPLACE_INVAL;
    let mut job = overwrite(f, on);
    with(on | CRASH_AFTER_DISPLACE, || interrupted(job.run(quiet)));
    assert!(!f.dst.join("data").exists());
    job
}

#[test]
fn giving_up_an_interrupted_overwrite_returns_the_old_item() {
    for skip in [false, true] {
        let f = Fixture::new();
        let mut job = displaced(&f);
        if skip {
            job.skip(0).unwrap();
        } else {
            job.discard().unwrap();
        }
        assert_eq!(fs::read(f.dst.join("data")).unwrap(), b"existing");
        assert_eq!(f.names(), ["data"]);
    }
}

#[test]
fn keeping_both_after_an_interrupted_overwrite_keeps_the_old_item() {
    let f = Fixture::new();
    let mut job = displaced(&f);
    job.keep_both(0).unwrap();
    clean(&job.run(quiet).unwrap());
    assert_eq!(fs::read(f.dst.join("data")).unwrap(), b"existing");
    assert_eq!(fs::read(f.dst.join("data (2)")).unwrap(), b"incoming");
    assert_eq!(f.names(), ["data", "data (2)"]);
}

#[test]
fn the_old_item_is_kept_when_another_took_its_name() {
    let f = Fixture::new();
    let mut job = displaced(&f);
    fs::write(f.dst.join("data"), b"another").unwrap();
    let error = job.discard().unwrap_err();
    assert!(format!("{error:#}").contains("The replaced item is kept in"));
    assert_eq!(fs::read(f.dst.join("data")).unwrap(), b"another");
    let stage = f.names().into_iter().find(|name| name != "data").unwrap();
    let kept = f.dst.join(stage).join("replaced");
    assert_eq!(fs::read(kept).unwrap(), b"existing");
    // Moving the other one away lets the job finish cleaning up.
    fs::remove_file(f.dst.join("data")).unwrap();
    job.discard().unwrap();
    assert_eq!(fs::read(f.dst.join("data")).unwrap(), b"existing");
    assert_eq!(f.names(), ["data"]);
}

#[test]
fn a_crash_while_moving_the_old_item_aside_resumes_the_overwrite() {
    let f = Fixture::new();
    let on = EXCHANGE_INVAL | NO_REPLACE_INVAL;
    let mut job = overwrite(&f, on);
    // The old item is hard-linked into the stage, still under its own name too.
    with(on | CRASH_AFTER_LINK, || interrupted(job.run(quiet)));
    assert_eq!(fs::read(f.dst.join("data")).unwrap(), b"existing");
    let journal = job.path().to_owned();
    drop(job);
    with(on, || {
        clean(&Job::open(&journal).unwrap().run(quiet).unwrap())
    });
    assert_eq!(fs::read(f.dst.join("data")).unwrap(), b"incoming");
    assert_eq!(f.names(), ["data"]);
}

#[test]
fn a_share_without_modes_still_gets_the_data() {
    let f = Fixture::new();
    let sources = f.sources();
    let outcome = with(NO_CHMOD, || f.job(&sources).run(quiet).unwrap());
    clean(&outcome);
    assert!(outcome.permissions_dropped);
    f.assert_copied();
    // A normal copy reports nothing dropped.
    let g = Fixture::new();
    let outcome = g.job(&g.sources()).run(quiet).unwrap();
    assert!(!outcome.permissions_dropped);
}

#[test]
fn a_share_without_links_fails_that_item_and_cleans_up_without_chmod() {
    let f = Fixture::new();
    let sources = f.sources();
    let mut job = f.job(&sources);
    let outcome = with(NO_CHMOD | NO_SYMLINK, || job.run(quiet).unwrap());
    assert_eq!(outcome.completed, 1, "the plain file still copies");
    assert_eq!(outcome.errors.len(), 1);
    let message = format!("{:#}", outcome.errors[0].error);
    assert!(message.contains("Links can't be created"), "{message}");
    // Discarding removes the stage although chmod is refused.
    with(NO_CHMOD | NO_SYMLINK, || job.discard().unwrap());
    assert_eq!(f.names(), ["data"]);
}

#[test]
fn names_a_share_refuses_get_a_message_naming_them() {
    let err = crate::tree::name_error(rustix::io::Errno::INVAL.into(), OsStr::new("what?"));
    assert_eq!(err.kind(), io::ErrorKind::InvalidFilename);
    assert!(err.to_string().contains("“what?” can't be used"), "{err}");
    let missing = crate::tree::name_error(rustix::io::Errno::NOENT.into(), OsStr::new("plain"));
    assert_eq!(
        missing.kind(),
        io::ErrorKind::NotFound,
        "a real ENOENT stays one"
    );
    let odd = crate::tree::name_error(
        rustix::io::Errno::NOSPC.into(),
        std::os::unix::ffi::OsStrExt::from_bytes(b"caf\xe9"),
    );
    assert_eq!(odd.kind(), io::ErrorKind::InvalidFilename);
}

#[test]
fn a_share_that_ignores_chmod_is_reported_too() {
    let f = Fixture::new();
    let sources = f.sources();
    let outcome = with(CHMOD_IGNORED, || f.job(&sources).run(quiet).unwrap());
    clean(&outcome);
    assert!(outcome.permissions_dropped);
    f.assert_copied();
}

#[test]
fn gvfs_mounts_are_found_by_device() {
    // Lines as /proc/self/mountinfo shows them on the owner's machine.
    let table = "\
26 1 0:25 / / rw,relatime shared:1 - zfs zpcachyos/ROOT/cos rw,xattr,posixacl
61 35 0:51 / /mnt/nas rw shared:41 - nfs4 nas:/export rw
88 30 0:63 / /run/user/1000/gvfs rw,nosuid,nodev,relatime shared:48 - fuse.gvfsd-fuse gvfsd-fuse rw,user_id=1000
";
    assert!(crate::tree::gvfs_device(table, 0, 63));
    assert!(
        !crate::tree::gvfs_device(table, 0, 51),
        "kernel NFS flushes"
    );
    assert!(!crate::tree::gvfs_device(table, 0, 25));
    assert!(!crate::tree::gvfs_device(table, 0, 6), "an unknown device");
}

#[test]
fn a_local_destination_has_no_cached_writes() {
    let f = Fixture::new();
    let outcome = f.job(&f.sources()).run(quiet).unwrap();
    assert!(!outcome.cached_writes);
}

/// N6: NFS through GVfs is read-only. Every write into it, and every move or removal out of it,
/// is refused before anything is touched; copying off it works.
#[test]
fn nothing_is_written_to_a_gvfs_nfs_share() {
    let root = tempfile::tempdir().unwrap();
    let share = root.path().join("gvfs/nfs:host=nas,prefix=%2Fsrv");
    let local = root.path().join("local");
    let jobs = root.path().join("jobs");
    fs::create_dir_all(share.join("folder")).unwrap();
    fs::create_dir(&local).unwrap();
    fs::write(share.join("on-share.txt"), b"remote").unwrap();
    fs::write(local.join("mine.txt"), b"local").unwrap();
    let refused = |result: anyhow::Result<_>| {
        let error = result.expect_err("refused");
        assert!(xx_core::shares::is_read_only_share(&error), "{error:#}");
    };
    let before = || {
        let mut names: Vec<_> = fs::read_dir(&share)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        names.sort();
        names
    };
    let listed = before();

    for operation in [Transfer::Copy, Transfer::Move, Transfer::Link] {
        refused(Job::create(&jobs, &[local.join("mine.txt")], &share, operation, quiet).map(drop));
    }
    refused(
        Job::create(
            &jobs,
            &[share.join("on-share.txt")],
            &local,
            Transfer::Move,
            quiet,
        )
        .map(drop),
    );
    refused(
        Job::rename(
            &jobs,
            &share,
            &[(share.join("folder"), "renamed".into())],
            quiet,
        )
        .map(drop),
    );
    refused(crate::make_folder(&share, OsStr::new("new")).map(drop));
    refused(crate::make_file(&share.join("folder"), OsStr::new("new.txt"), None).map(drop));
    refused(crate::ErasePlan::prepare(&share.join("on-share.txt")).map(drop));
    let trash = crate::Trash::new(&root.path().join("data"));
    refused(trash.put(&share.join("on-share.txt")).map(drop));
    let attributes =
        crate::EntryAttributes::from(&fs::symlink_metadata(share.join("on-share.txt")).unwrap());
    let error = attributes
        .chmod(&share.join("on-share.txt"), 0o600)
        .unwrap_err();
    assert!(
        error
            .get_ref()
            .is_some_and(|e| e.is::<xx_core::shares::ReadOnlyShare>())
    );
    assert_eq!(before(), listed, "nothing changed on the share");
    assert!(local.join("mine.txt").exists());

    // Copying off the share is what it's for.
    Job::create(
        &jobs,
        &[share.join("on-share.txt")],
        &local,
        Transfer::Copy,
        quiet,
    )
    .unwrap()
    .run(quiet)
    .unwrap();
    assert_eq!(fs::read(local.join("on-share.txt")).unwrap(), b"remote");
    assert_eq!(before(), listed);
}

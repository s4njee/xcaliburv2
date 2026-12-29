//! WIN-O10. Native NTFS attribute changes, fault injection and persisted recovery.
#![cfg(windows)]

use std::{
    ffi::{OsStr, OsString},
    fs,
    io::{self, Write},
    os::windows::{ffi::OsStringExt, fs::MetadataExt},
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use xx_ops::windows::{
    Dir,
    attributes::{
        AttributeCheckpoint, AttributeJob, AttributePatch, EditableAttribute,
        pending_attribute_jobs,
    },
};

const JOB: &str = "attr-test.jsonl";
const HIDDEN: u32 = 2;
const ARCHIVE: u32 = 32;
const READONLY: u32 = 1;

fn attrs(path: &Path) -> io::Result<u32> {
    Ok(fs::symlink_metadata(path)?.file_attributes())
}

fn set_readonly(path: &Path, value: bool) -> io::Result<()> {
    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_readonly(value);
    fs::set_permissions(path, permissions)
}

fn fixture() -> io::Result<(tempfile::TempDir, Dir, Dir)> {
    let disk = tempfile::tempdir()?;
    fs::create_dir(disk.path().join("tree"))?;
    fs::create_dir(disk.path().join("jobs"))?;
    let parent = Dir::open_absolute(disk.path())?;
    let jobs = Dir::open_absolute(&disk.path().join("jobs"))?;
    Ok((disk, parent, jobs))
}

fn plan(jobs: &Dir, parent: &Dir, flags: &[(EditableAttribute, bool)]) -> io::Result<AttributeJob> {
    AttributeJob::create(
        jobs,
        JOB,
        parent,
        OsStr::new("tree"),
        AttributePatch::new(flags)?,
    )
}

fn security_descriptor(path: &Path) -> io::Result<Vec<u8>> {
    let result = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command",
            "$ErrorActionPreference = 'Stop'; Import-Module Microsoft.PowerShell.Security; (Get-Acl -LiteralPath $env:XXPLORER_ATTR_ACL_ITEM).Sddl"])
        .env_remove("PSModulePath")
        .env("XXPLORER_ATTR_ACL_ITEM", path)
        .output()?;
    assert!(
        result.status.success(),
        "reading test ACL: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(result.stdout)
}

fn junction(name: &Path, target: &Path) -> io::Result<()> {
    let result = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command",
            "$ErrorActionPreference = 'Stop'; New-Item -ItemType Junction -Path $env:XXPLORER_ATTR_LINK -Target $env:XXPLORER_ATTR_TARGET | Out-Null"])
        .env("XXPLORER_ATTR_LINK", name)
        .env("XXPLORER_ATTR_TARGET", target)
        .output()?;
    assert!(
        result.status.success(),
        "creating test junction: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(())
}

#[test]
fn applies_only_chosen_bits_without_following_links_or_changing_acls() -> io::Result<()> {
    let (disk, parent, jobs) = fixture()?;
    let tree = disk.path().join("tree");
    let nested = tree.join("nested");
    let outside = disk.path().join("outside");
    let named = nested.join(OsString::from_wide(&[b'x' as u16, 0xd800]));
    fs::create_dir(&nested)?;
    fs::create_dir(&outside)?;
    fs::write(&named, b"raw name, unmodified bytes")?;
    let ordinary = tree.join("file");
    fs::write(&ordinary, b"content")?;
    let outside_file = outside.join("outside-file");
    fs::write(&outside_file, b"outside")?;
    let outside_attrs = attrs(&outside_file)?;
    let before = attrs(&ordinary)?;
    let before_times = fs::metadata(&ordinary)?;
    let before_security = security_descriptor(&ordinary)?;
    junction(&nested.join("outer"), &outside)?;
    junction(&nested.join("loop"), &tree)?;
    let mut job = plan(&jobs, &parent, &[(EditableAttribute::Hidden, true)])?;
    assert_eq!(job.item_count(), 4);
    assert_eq!(attrs(&ordinary)?, before, "planning must not edit the file");
    fs::write(nested.join("unplanned"), b"late file")?;
    let done = job.run(|_| Ok(()))?;
    assert!(done.finished, "{done:?}");
    assert_eq!((done.applied, done.opaque), (4, 2));
    assert_eq!(attrs(&ordinary)?, before | HIDDEN);
    assert_eq!(attrs(&ordinary)? & ARCHIVE, before & ARCHIVE);
    assert_eq!(fs::read(&ordinary)?, b"content");
    let after = fs::metadata(&ordinary)?;
    assert_eq!(before_times.creation_time(), after.creation_time());
    assert_eq!(before_times.last_write_time(), after.last_write_time());
    assert_eq!(security_descriptor(&ordinary)?, before_security);
    assert_ne!(attrs(&tree)? & HIDDEN, 0);
    assert_ne!(attrs(&named)? & HIDDEN, 0);
    assert_eq!(attrs(&nested.join("unplanned"))? & HIDDEN, 0);
    assert_eq!(attrs(&outside_file)?, outside_attrs);
    assert_eq!(fs::read(&outside_file)?, b"outside");
    println!("WIN-O10 kept nonselected bits, metadata times, ACL and off-tree target unchanged");
    Ok(())
}

#[test]
fn persists_failures_and_accepts_retry_and_skip_after_reopen() -> io::Result<()> {
    let (disk, parent, jobs) = fixture()?;
    let tree = disk.path().join("tree");
    let retry = tree.join("retry");
    let skip = tree.join("skip");
    fs::write(&retry, b"retry")?;
    fs::write(&skip, b"skip")?;
    let mut job = plan(
        &jobs,
        &parent,
        &[
            (EditableAttribute::Hidden, true),
            (EditableAttribute::ReadOnly, false),
        ],
    )?;
    set_readonly(&retry, true)?;
    set_readonly(&skip, true)?;
    let first = job.run(|_| Ok(()))?;
    assert_eq!(first.failed.len(), 2, "{first:?}");
    assert!(!first.finished);
    assert!(
        AttributeJob::open(&jobs, JOB).is_err(),
        "second writer must fail"
    );
    drop(job);
    let discovery = pending_attribute_jobs(&jobs).expect("list the reopened Windows jobs folder");
    assert!(discovery.unavailable.is_empty(), "{discovery:?}");
    assert_eq!(discovery.pending.len(), 1);
    assert_eq!(discovery.pending[0].outcome.failed.len(), 2);

    let mut job = AttributeJob::open(&jobs, JOB)?;
    let reopened = job.outcome();
    let retry_index = reopened
        .failed
        .iter()
        .find(|f| f.path.ends_with("retry"))
        .unwrap()
        .index;
    let skip_index = reopened
        .failed
        .iter()
        .find(|f| f.path.ends_with("skip"))
        .unwrap()
        .index;
    job.retry(retry_index)?;
    job.skip(skip_index)?;
    drop(job);
    let mut job = AttributeJob::open(&jobs, JOB)?;
    let final_state = job.run(|_| Ok(()))?;
    assert!(final_state.finished, "{final_state:?}");
    assert_eq!((final_state.applied, final_state.skipped), (2, 1));
    assert_eq!(attrs(&retry)? & (HIDDEN | READONLY), HIDDEN);
    assert_eq!(attrs(&skip)? & (HIDDEN | READONLY), READONLY);
    set_readonly(&skip, false)?;
    drop(job);
    assert!(
        pending_attribute_jobs(&jobs)
            .expect("list the finished Windows jobs folder")
            .pending
            .is_empty()
    );
    Ok(())
}

#[test]
fn replacement_and_unselected_hard_link_are_never_mutated() -> io::Result<()> {
    let (disk, parent, jobs) = fixture()?;
    let tree = disk.path().join("tree");
    let path = tree.join("swap");
    let outside = disk.path().join("outside");
    fs::write(&path, b"original")?;
    fs::write(&outside, b"shared link data")?;
    fs::hard_link(&outside, tree.join("aliased"))?;
    let mut job = plan(&jobs, &parent, &[(EditableAttribute::Hidden, true)])?;
    fs::rename(&path, disk.path().join("moved-aside"))?;
    fs::write(&path, b"substitute")?;
    let out = job.run(|_| Ok(()))?;
    assert_eq!(out.failed.len(), 2, "{out:?}");
    let swapped = out
        .failed
        .iter()
        .find(|f| f.path.ends_with("swap"))
        .unwrap()
        .index;
    assert!(
        job.retry(swapped).is_err(),
        "retry must not adopt the replacement"
    );
    assert_eq!(attrs(&path)? & HIDDEN, 0);
    assert_eq!(attrs(&outside)? & HIDDEN, 0);
    assert_eq!(attrs(&disk.path().join("moved-aside"))? & HIDDEN, 0);
    assert_eq!(fs::read(&outside)?, b"shared link data");
    Ok(())
}

#[test]
fn replacing_the_root_refuses_the_entire_job() -> io::Result<()> {
    let (disk, parent, jobs) = fixture()?;
    let tree = disk.path().join("tree");
    fs::write(tree.join("file"), b"original")?;
    let mut job = plan(&jobs, &parent, &[(EditableAttribute::Hidden, true)])?;
    fs::rename(&tree, disk.path().join("moved-root"))?;
    fs::create_dir(&tree)?;
    fs::write(tree.join("file"), b"substitute")?;
    assert!(job.run(|_| Ok(())).is_err());
    assert_eq!(job.outcome().applied, 0);
    assert_eq!(attrs(&tree.join("file"))? & HIDDEN, 0);
    assert_eq!(attrs(&disk.path().join("moved-root/file"))? & HIDDEN, 0);
    Ok(())
}

#[test]
fn repairs_only_a_torn_tail_and_refuses_an_invalid_complete_record() -> io::Result<()> {
    let (disk, parent, jobs) = fixture()?;
    let journal = disk.path().join("jobs").join(JOB);
    let job = plan(&jobs, &parent, &[(EditableAttribute::Hidden, true)])?;
    drop(job);
    let pristine = fs::read(&journal)?;
    fs::OpenOptions::new()
        .append(true)
        .open(&journal)?
        .write_all(b"{\"record\":")?;
    drop(AttributeJob::open(&jobs, JOB)?);
    assert_eq!(fs::read(&journal)?, pristine);
    fs::OpenOptions::new()
        .append(true)
        .open(&journal)?
        .write_all(b"{\"record\":\"done\",\"index\":42}\n")?;
    let corrupt = fs::read(&journal)?;
    assert!(AttributeJob::open(&jobs, JOB).is_err());
    assert_eq!(fs::read(&journal)?, corrupt);
    assert_eq!(attrs(&disk.path().join("tree"))? & HIDDEN, 0);
    Ok(())
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn termination_before_and_after_native_write_resumes_without_replaying_it() -> io::Result<()> {
    const ROOT: &str = "XXPLORER_ATTR_CRASH_ROOT";
    const PHASE: &str = "XXPLORER_ATTR_CRASH_PHASE";
    if let Some(root) = std::env::var_os(ROOT) {
        let root = Path::new(&root);
        let phase = std::env::var(PHASE).expect("fixture phase");
        let jobs = Dir::open_absolute(&root.join("jobs"))?;
        let mut job = AttributeJob::open(&jobs, JOB)?;
        return job
            .run(|checkpoint| {
                if (phase == "before" && checkpoint == (AttributeCheckpoint::Before { index: 1 }))
                    || (phase == "after"
                        && checkpoint == (AttributeCheckpoint::Applied { index: 1 }))
                {
                    fs::write(root.join("checkpoint"), b"ready")?;
                    loop {
                        std::thread::park();
                    }
                }
                Ok(())
            })
            .map(|_| ());
    }
    for phase in ["before", "after"] {
        let (disk, parent, jobs) = fixture()?;
        let item = disk.path().join("tree/item");
        fs::write(&item, b"data")?;
        drop(plan(&jobs, &parent, &[(EditableAttribute::Hidden, true)])?);
        let mut child = ChildGuard(
            Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "termination_before_and_after_native_write_resumes_without_replaying_it",
                ])
                .env(ROOT, disk.path())
                .env(PHASE, phase)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()?,
        );
        let started = Instant::now();
        while !disk.path().join("checkpoint").exists() {
            assert!(child.0.try_wait()?.is_none(), "fixture child exited early");
            assert!(
                started.elapsed() < Duration::from_secs(25),
                "fixture never reached {phase}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(attrs(&item)? & HIDDEN != 0, phase == "after");
        drop(child);
        let mut reopened = AttributeJob::open(&jobs, JOB)?;
        assert_eq!(
            reopened.outcome().applied,
            1,
            "only the root has a Done record"
        );
        let mut writes = 0;
        let resumed = reopened.run(|point| {
            if point == (AttributeCheckpoint::Applied { index: 1 }) {
                writes += 1;
            }
            Ok(())
        })?;
        assert!(resumed.finished, "{resumed:?}");
        assert_eq!(resumed.applied, 2);
        assert_eq!(writes, if phase == "before" { 1 } else { 0 });
        assert_eq!(fs::read(&item)?, b"data");
        assert_ne!(attrs(&item)? & HIDDEN, 0);
        println!(
            "WIN-O10 resumed after terminating at {phase} write with {writes} remaining native writes"
        );
    }
    Ok(())
}

/// The shell's names for the same jobs.
#[test]
fn a_folder_is_changed_as_properties_asks_and_an_interrupted_job_is_offered() -> anyhow::Result<()>
{
    use xx_ops::{AttributeChange, AttributeJob, EntryAttributes, pending_attribute_jobs};
    let disk = tempfile::tempdir()?;
    let (tree, jobs) = (disk.path().join("tree"), disk.path().join("jobs"));
    fs::create_dir_all(tree.join("inside"))?;
    let file = tree.join("inside").join("a.txt");
    fs::write(&file, "x")?;
    let known = EntryAttributes::from(&fs::symlink_metadata(&tree)?);
    let edit = AttributeChange::Windows {
        mask: READONLY | HIDDEN,
        desired: READONLY | HIDDEN,
    };
    let mut job = AttributeJob::create(&jobs, &tree, known, edit)?;
    assert_eq!(job.item_count(), 3);
    let stopped = job.run(|done, _| {
        if done == 1 {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(())
    });
    assert!(stopped.is_err());
    assert_eq!(attrs(&file)? & 3, 0);
    drop(job);

    let pending = pending_attribute_jobs(&jobs);
    assert_eq!(pending.len(), 1);
    assert_eq!((pending[0].done, pending[0].items), (1, 3));
    assert_eq!(pending[0].root.file_name(), Some(OsStr::new("tree")));
    let mut job = AttributeJob::open(&pending[0].journal)?;
    let outcome = job.run(|_, _| Ok(()))?;
    assert_eq!((outcome.updated, outcome.failed.len()), (3, 0));
    assert_eq!(attrs(&tree)? & 3, HIDDEN, "a folder isn't read-only itself");
    assert_eq!(attrs(&file)? & 3, READONLY | HIDDEN);
    drop(job);
    assert!(pending_attribute_jobs(&jobs).is_empty());
    // What was known of the folder no longer holds.
    assert!(AttributeJob::create(&jobs, &tree, known, edit).is_err());
    set_readonly(&file, false)?;
    Ok(())
}

/// WIN-O10: the same in the folders that `XXPLORER_TEST_FAT` names, on sticks or a share.
#[test]
#[ignore = "needs a stick or a share"]
fn a_folder_on_a_stick_is_changed_with_its_contents() -> anyhow::Result<()> {
    use xx_ops::{AttributeChange, AttributeJob, EntryAttributes, pending_attribute_jobs};
    let places = std::env::var("XXPLORER_TEST_FAT").expect("folders on sticks or a share");
    let here = tempfile::tempdir()?;
    for (n, place) in places.split(';').enumerate() {
        println!("{place}");
        let disk = tempfile::tempdir_in(place)?;
        let (tree, jobs) = (disk.path().join("tree"), here.path().join(n.to_string()));
        let inside = tree.join("inside");
        fs::create_dir_all(&inside)?;
        let files: Vec<_> = (0..30).map(|i| inside.join(format!("{i}.txt"))).collect();
        for file in &files {
            fs::write(file, "x")?;
        }
        let edit = |desired| AttributeChange::Windows {
            mask: READONLY | HIDDEN,
            desired,
        };
        let known = || Ok::<_, io::Error>(EntryAttributes::from(&fs::symlink_metadata(&tree)?));

        // Stopped halfway, and gone on with.
        let mut job = AttributeJob::create(&jobs, &tree, known()?, edit(READONLY | HIDDEN))?;
        assert_eq!(job.item_count(), 32);
        let stopped = job.run(|done, _| match done {
            10 => Err(io::ErrorKind::Interrupted.into()),
            _ => Ok(()),
        });
        assert!(stopped.is_err());
        drop(job);
        let pending = pending_attribute_jobs(&jobs);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].done, 10);
        let mut job = AttributeJob::open(&pending[0].journal)?;
        let outcome = job.run(|_, _| Ok(()))?;
        assert!(outcome.failed.is_empty(), "{:?}", outcome.failed);
        assert_eq!(outcome.updated, 32);
        drop(job);
        assert_eq!(attrs(&tree)? & 3, HIDDEN);
        for file in &files {
            assert_eq!(attrs(file)? & 3, READONLY | HIDDEN);
            assert_eq!(fs::read(file)?, b"x");
        }

        // Back, but for one that another file has taken the place of.
        let mut job = AttributeJob::create(&jobs, &tree, known()?, edit(0))?;
        set_readonly(&files[7], false)?;
        fs::rename(&files[7], disk.path().join("moved"))?;
        std::thread::sleep(std::time::Duration::from_millis(2100));
        fs::write(&files[7], "another")?;
        let outcome = job.run(|_, _| Ok(()))?;
        // A WebDAV server gives no ID and no date to tell the two apart by (WIN-N07).
        let place = std::path::Path::new(place);
        let told = !xx_winapi::volumes::is_remote(place)
            || xx_winapi::file_identity::filesystem_of(place)? != "FAT";
        assert_eq!(outcome.updated, 32 - usize::from(told));
        assert_eq!(outcome.failed.len(), usize::from(told));
        for failed in &outcome.failed {
            assert!(failed.path.ends_with("7.txt"));
        }
        assert_eq!(fs::read(&files[7])?, b"another");
        job.discard()?;
        assert_eq!(attrs(&tree)? & 3, 0);
        assert_eq!(attrs(&files[8])? & 3, 0);
        assert!(pending_attribute_jobs(&jobs).is_empty());
    }
    Ok(())
}

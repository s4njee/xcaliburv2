//! Copy and move jobs on Windows: conflicts, a stop at every step, and undo. Those between two
//! drives need `XXPLORER_TEST_MOVE_VOLUME`, a folder on a second NTFS drive. Those for sticks need
//! `XXPLORER_TEST_FAT`, empty FAT32 and exFAT disks made for the test, with `;` between them. A
//! network share made for the test goes through the same ones.
#![cfg(windows)]

use std::ffi::OsStr;
use std::fs::{self, File, FileTimes};
use std::io;
use std::os::windows::fs::{
    FileTimesExt, FileTypeExt, MetadataExt, OpenOptionsExt, symlink_dir, symlink_file,
};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use xx_core::names::Rules;
use xx_ops::windows::Dir;
use xx_ops::windows::delete::ReadOnlyPolicy;
use xx_ops::{Job, JobOutcome, JobProgress, NoSpace, Transfer, Trash, pending_jobs};
use xx_winapi::directory::Directory;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const TAGS: &[u8] = "Rechnung,für Tee".as_bytes();
const ZONE: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\n";

struct Fixture {
    _dirs: Vec<tempfile::TempDir>,
    from: PathBuf,
    to: PathBuf,
    jobs: PathBuf,
}

impl Fixture {
    fn new(second: Option<PathBuf>) -> Result<Self> {
        let first = tempfile::tempdir()?;
        let other = match second {
            Some(second) => tempfile::tempdir_in(second)?,
            None => tempfile::tempdir()?,
        };
        let fixture = Self {
            from: first.path().join("from"),
            to: other.path().join("to"),
            jobs: first.path().join("jobs"),
            _dirs: vec![first, other],
        };
        fs::create_dir(&fixture.from)?;
        fs::create_dir(&fixture.to)?;
        let album = fixture.album();
        fs::create_dir_all(album.join("Été 雪").join("empty"))?;
        fs::write(album.join("a.txt"), b"first")?;
        fs::write(ads(&album.join("a.txt")), ZONE)?;
        fs::write(album.join("Été 雪").join("b.bin"), vec![7; 300_000])?;
        fs::write(album.join("none"), b"")?;
        for (item, tags) in [("a.txt", TAGS), ("Été 雪", TAGS), ("", b"Album")] {
            let item = fs::canonicalize(album.join(item))?;
            fs::write(noted(&item), tags)?;
        }
        let mut hidden = fs::OpenOptions::new();
        hidden.write(true).create_new(true).attributes(2);
        hidden.open(album.join("hidden.ini"))?;
        fs::write(album.join("locked.txt"), b"read only")?;
        let mut mode = fs::metadata(album.join("locked.txt"))?.permissions();
        mode.set_readonly(true);
        fs::set_permissions(album.join("locked.txt"), mode)?;
        let dates = FileTimes::new().set_modified(old()).set_created(old());
        File::options()
            .write(true)
            .open(album.join("a.txt"))?
            .set_times(dates)?;
        // The dates of the folders last, since what is made in them changes those.
        for folder in [
            album.join("Été 雪").join("empty"),
            album.join("Été 雪"),
            album,
        ] {
            date_folder(&folder)?;
        }
        Ok(fixture)
    }

    fn album(&self) -> PathBuf {
        self.from.join("Album")
    }

    fn job(&self, operation: Transfer) -> Result<Job> {
        let sources = [self.album()];
        Ok(Job::create(
            &self.jobs,
            &sources,
            &self.to,
            operation,
            |_| Ok(()),
        )?)
    }

    /// Nothing of ours is left in either folder.
    fn tidy(&self) -> Result {
        for dir in [&self.from, &self.to] {
            for entry in fs::read_dir(dir)? {
                let name = entry?.file_name();
                assert!(!name.to_string_lossy().starts_with(".xxpart"), "{name:?}");
            }
        }
        Ok(())
    }
}

fn date_folder(folder: &Path) -> Result {
    let dates = FileTimes::new().set_modified(old()).set_created(old());
    fs::OpenOptions::new()
        .access_mode(0x100) // FILE_WRITE_ATTRIBUTES
        .custom_flags(0x0200_0000) // FILE_FLAG_BACKUP_SEMANTICS, to open a folder
        .open(folder)?
        .set_times(dates)?;
    Ok(())
}

fn old() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000)
}

fn ads(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(":Zone.Identifier");
    name.into()
}

/// Where xxplorer keeps tags.
fn noted(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(":xdg.tags");
    name.into()
}

fn whole(album: &Path) -> Result {
    assert_eq!(fs::read(ads(&album.join("a.txt")))?, ZONE);
    assert_eq!(fs::read(noted(&album.join("a.txt")))?, TAGS);
    assert_eq!(fs::read(noted(&album.join("Été 雪")))?, TAGS);
    assert_eq!(fs::read(noted(album))?, b"Album");
    whole_without_mark(album)
}

/// `whole`, on a disk that can't hold the mark of a downloaded file.
fn whole_without_mark(album: &Path) -> Result {
    let text = album.join("a.txt");
    assert_eq!(fs::read(&text)?, b"first");
    let inner = album.join("Été 雪");
    assert_eq!(fs::read(inner.join("b.bin"))?, vec![7; 300_000]);
    assert_eq!(fs::read_dir(inner.join("empty"))?.count(), 0);
    assert_eq!(fs::read(album.join("none"))?, b"");
    assert_eq!(fs::read_dir(album)?.count(), 5);
    let meta = fs::metadata(&text)?;
    if through_webdav()? {
        assert!(!keeps_dates() || meta.modified()? == old());
        return Ok(());
    }
    assert_eq!((meta.modified()?, meta.created()?), (old(), old()));
    for folder in [album, &inner, &inner.join("empty")] {
        assert_eq!(fs::metadata(folder)?.modified()?, old(), "{folder:?}");
    }
    assert_ne!(
        fs::metadata(album.join("hidden.ini"))?.file_attributes() & 2,
        0
    );
    assert!(
        fs::metadata(album.join("locked.txt"))?
            .permissions()
            .readonly()
    );
    assert_eq!(fs::metadata(album)?.file_attributes() & 0x2002, 0);
    Ok(())
}

/// Whether the test's drive is a WebDAV server's. That keeps no attributes, and dates as it likes
/// (WIN-N07).
fn through_webdav() -> io::Result<bool> {
    let Some(place) = std::env::var_os("XXPLORER_TEST_FAT") else {
        return Ok(false);
    };
    let place = Path::new(&place);
    Ok(xx_winapi::volumes::is_remote(place)
        && xx_winapi::file_identity::filesystem_of(place)? == "FAT")
}

fn junction(link: &Path, target: &Path) -> Result {
    let made = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .args([link, target])
        .output()?;
    assert!(made.status.success(), "{made:?}");
    Ok(())
}

/// A folder of links of every kind, one of them back to the folder itself, and what they lead to.
fn links(fixture: &Fixture) -> Result<PathBuf> {
    let folder = fixture.from.join("Links");
    let outside = fixture.from.join("outside");
    fs::create_dir(&outside)?;
    fs::write(outside.join("kept"), b"kept")?;
    fs::create_dir(&folder)?;
    junction(&folder.join("junction"), &outside)?;
    junction(&folder.join("loop"), &folder)?;
    // The test machine's account may make these.
    symlink_file(r"..\outside\kept", folder.join("relative"))?;
    symlink_file(outside.join("kept"), folder.join("absolute"))?;
    symlink_file("nowhere", folder.join("broken"))?;
    symlink_dir(r"..\outside", folder.join("folder"))?;
    Ok(folder)
}

fn same_links(fixture: &Fixture, folder: &Path) -> Result {
    let outside = fixture.from.join("outside");
    let leads = |name: &str| fs::read_link(folder.join(name));
    assert_eq!(leads("junction")?, outside);
    assert_eq!(leads("loop")?, fixture.from.join("Links"));
    assert_eq!(leads("relative")?, Path::new(r"..\outside\kept"));
    assert_eq!(leads("absolute")?, outside.join("kept"));
    assert_eq!(leads("broken")?, Path::new("nowhere"));
    assert_eq!(leads("folder")?, Path::new(r"..\outside"));
    let kind = |name: &str| fs::symlink_metadata(folder.join(name)).map(|meta| meta.file_type());
    assert!(kind("broken")?.is_symlink_file() && kind("folder")?.is_symlink_dir());
    assert_eq!(fs::read_dir(folder)?.count(), 6);
    assert_eq!(fs::read(outside.join("kept"))?, b"kept");
    assert_eq!(fs::read_dir(&outside)?.count(), 1);
    Ok(())
}

fn run(job: &mut Job) -> Result<JobOutcome> {
    Ok(job.run(|_| Ok(()))?)
}

fn done(job: &mut Job) -> Result {
    let outcome = run(job)?;
    if let Some(error) = outcome.errors.first() {
        return Err(format!("{:#}", error.error).into());
    }
    // A WebDAV server's dates may be out of reach of anything here.
    assert!(outcome.metadata_dropped.is_empty() || through_webdav()?);
    Ok(())
}

/// Stop the job at every report it makes, one run each, and go on from the journal as after a
/// crash. `then` finishes the job and looks at the result.
fn stop_everywhere(
    second: Option<PathBuf>,
    operation: Transfer,
    prepare: impl Fn(&Fixture, &mut Job) -> Result,
    then: impl Fn(&Fixture, Job, bool) -> Result,
) -> Result {
    for at in 0.. {
        let fixture = Fixture::new(second.clone())?;
        let mut job = fixture.job(operation)?;
        prepare(&fixture, &mut job)?;
        let mut left = at;
        let mut last = String::new();
        let stopped = job.run(|progress| {
            if left == 0 {
                last = format!("{progress:?}");
                return Err(io::ErrorKind::Interrupted.into());
            }
            left -= 1;
            Ok(())
        });
        let path = job.path().to_owned();
        drop(job);
        let ended = stopped.is_ok();
        let job = Job::open(&path)?;
        then(&fixture, job, ended).map_err(|error| format!("stopped at {at}, {last}: {error}"))?;
        if ended {
            assert!(at > 8, "only {at} steps");
            return Ok(());
        }
    }
    unreachable!()
}

fn second_drive() -> Option<PathBuf> {
    Some(
        std::env::var_os("XXPLORER_TEST_MOVE_VOLUME")
            .expect("a folder on a second NTFS drive")
            .into(),
    )
}

#[test]
fn a_folder_is_copied_whole_and_undo_recycles_the_copy() -> Result {
    let fixture = Fixture::new(None)?;
    let mut job = fixture.job(Transfer::Copy)?;
    let mut entered = 0;
    let mut bytes = 0;
    let outcome = job.run(|progress| {
        match progress {
            JobProgress::Entering { .. } => entered += 1,
            JobProgress::Copying { bytes: now, .. } => bytes = now,
            _ => {}
        }
        Ok(())
    })?;
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!((entered, outcome.completed), (8, 1));
    assert!(
        !outcome.cached_writes,
        "a drive of this computer confirms it"
    );
    assert!(bytes >= 300_014);
    whole(&fixture.album())?;
    whole(&fixture.to.join("Album"))?;
    fixture.tidy()?;
    assert!(pending_jobs(&fixture.jobs).is_empty());
    let path = job.path().to_owned();
    drop(job);
    assert_eq!(Job::open(&path)?.undo(&Trash)?, 1);
    assert!(!fixture.to.join("Album").try_exists()?);
    whole(&fixture.album())?;
    Ok(())
}

#[test]
fn a_move_on_one_drive_goes_and_comes_back() -> Result {
    let fixture = Fixture::new(None)?;
    let mut job = fixture.job(Transfer::Move)?;
    done(&mut job)?;
    whole(&fixture.to.join("Album"))?;
    assert!(!fixture.album().try_exists()?);
    assert_eq!(job.undo(&Trash)?, 1);
    assert_eq!(job.undo(&Trash)?, 0);
    whole(&fixture.album())?;
    assert_eq!(fs::read_dir(&fixture.to)?.count(), 0);
    Ok(())
}

#[test]
fn undo_leaves_what_changed_since() -> Result {
    let fixture = Fixture::new(None)?;
    let mut job = fixture.job(Transfer::Copy)?;
    done(&mut job)?;
    fs::write(fixture.to.join("Album").join("new.txt"), b"mine")?;
    assert!(job.undo(&Trash).is_err());
    assert_eq!(fs::read(fixture.to.join("Album").join("new.txt"))?, b"mine");
    Ok(())
}

#[test]
fn a_taken_name_is_a_question_with_three_answers() -> Result {
    let fixture = Fixture::new(None)?;
    // Another spelling of the same name.
    let taken = fixture.to.join("NOTE.txt");
    let note = fixture.from.join("note.TXT");
    fs::write(&note, b"new")?;
    let start = || -> Result<Job> {
        fs::write(&taken, b"older one")?;
        let sources = [note.clone()];
        let mut job = Job::create(&fixture.jobs, &sources, &fixture.to, Transfer::Copy, |_| {
            Ok(())
        })?;
        let outcome = run(&mut job)?;
        let error = &outcome.errors[0];
        assert!(error.conflict && error.unlock.is_none());
        assert_eq!(
            (&error.source, &error.destination),
            (&note, &fixture.to.join("note.TXT"))
        );
        let details = error.conflict_details.unwrap();
        assert_eq!(
            (details.source.size, details.destination.size),
            (Some(3), Some(9))
        );
        assert_eq!(fs::read(&taken)?, b"older one");
        assert_eq!(pending_jobs(&fixture.jobs).len(), 0, "this one is held");
        Ok(job)
    };

    let mut job = start()?;
    assert_eq!(job.keep_both(0)?, OsStr::new("note (2).TXT"));
    done(&mut job)?;
    assert_eq!(fs::read(fixture.to.join("note (2).TXT"))?, b"new");
    assert_eq!(fs::read(&taken)?, b"older one");

    let mut job = start()?;
    job.skip(0)?;
    assert_eq!(run(&mut job)?.skipped, 1);
    assert_eq!(fs::read(&taken)?, b"older one");

    let mut job = start()?;
    let permit = |job: &mut Job| -> Result<_> {
        let outcome = run(job)?;
        Ok(outcome.errors[0]
            .conflict_details
            .unwrap()
            .overwrite
            .unwrap())
    };
    let agreed = permit(&mut job)?;
    fs::write(&taken, b"changed while the question was open")?;
    assert!(job.overwrite(agreed).is_err());
    let agreed = permit(&mut job)?;
    job.overwrite(agreed)?;
    done(&mut job)?;
    assert_eq!(fs::read(&taken)?, b"new");
    let names: Vec<_> = fs::read_dir(&fixture.to)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<io::Result<_>>()?;
    assert!(names.contains(&"note.TXT".into()), "{names:?}");
    assert_eq!(job.undo(&Trash)?, 0, "what it replaced is gone");
    fixture.tidy()
}

/// Two files whose names differ only in case, in a new folder that tells case apart, as WSL's do.
fn two_cases(folder: &Path) -> Result {
    fs::create_dir(folder)?;
    let made = Command::new("fsutil")
        .args(["file", "setCaseSensitiveInfo"])
        .arg(folder)
        .arg("enable")
        .output()?;
    assert!(made.status.success(), "{made:?}");
    fs::write(folder.join("note.txt"), b"small")?;
    fs::write(folder.join("NOTE.txt"), b"capital")?;
    Ok(())
}

#[test]
#[ignore = "needs a Windows that lets folders tell case apart"]
fn names_that_differ_in_case_each_folder_by_its_own_rule() -> Result {
    let fixture = Fixture::new(None)?;
    let (small, capital) = ("note.txt", "NOTE.txt");
    let ours = fixture.from.join("two");
    two_cases(&ours)?;
    assert!(Rules::of(&ours).case_sensitive);
    assert!(!Rules::of(&fixture.to).case_sensitive);
    let copy = |sources: &[PathBuf], to: &Path| {
        Job::create(&fixture.jobs, sources, to, Transfer::Copy, |_| Ok(()))
    };

    // Both can't be in an ordinary folder, and neither replaces the other.
    let both = [ours.join(small), ours.join(capital)];
    assert!(copy(&both, &fixture.to).is_err());
    let mut job = copy(std::slice::from_ref(&ours), &fixture.to)?;
    let outcome = run(&mut job)?;
    assert_eq!(outcome.errors.len(), 1);
    assert!(!fixture.to.join("two").exists());
    job.discard()?;
    assert_eq!(fs::read_dir(&fixture.to)?.count(), 0);

    // In a folder that tells them apart, only the same spelling is a conflict.
    let theirs = fixture.to.join("apart");
    two_cases(&theirs)?;
    fs::remove_file(theirs.join(small))?;
    fs::write(theirs.join("NOTE (2).txt"), b"other")?;
    done(&mut copy(&both[..1], &theirs)?)?;
    assert_eq!(fs::read(theirs.join(small))?, b"small");
    let mut job = copy(&both[..1], &theirs)?;
    assert!(run(&mut job)?.errors[0].conflict);
    assert_eq!(job.keep_both(0)?, OsStr::new("note (2).txt"));
    done(&mut job)?;
    assert_eq!(fs::read(theirs.join("note (2).txt"))?, b"small");
    assert_eq!(fs::read(theirs.join("NOTE (2).txt"))?, b"other");
    assert_eq!(fs::read(theirs.join(capital))?, b"capital");

    // Merged into an ordinary folder, the second one asks.
    let plain = fixture.to.join("two");
    fs::create_dir(&plain)?;
    let mut job = copy(std::slice::from_ref(&ours), &fixture.to)?;
    assert!(run(&mut job)?.errors[0].conflict);
    let merge = job.merge(0)?;
    run(&mut job)?;
    for (at, source) in merge.sources.iter().enumerate() {
        let mut one = copy(std::slice::from_ref(source), &merge.destination)?;
        let outcome = run(&mut one)?;
        assert_eq!(outcome.errors.len(), at);
        if at == 1 {
            assert!(outcome.errors[0].conflict);
            assert!(one.keep_both(0)?.to_str().unwrap().contains(" (2)"));
            done(&mut one)?;
        }
    }
    assert_eq!(fs::read_dir(&plain)?.count(), 2);
    fixture.tidy()
}

#[test]
#[ignore = "needs FAT32 and exFAT disks"]
fn on_a_stick_a_name_in_other_case_is_taken() -> Result {
    on_sticks(|stick| {
        let fixture = Fixture::new(Some(stick))?;
        assert!(!Rules::of(&fixture.to).case_sensitive);
        let (taken, note) = (fixture.to.join("NOTE.txt"), fixture.from.join("note.TXT"));
        fs::write(&taken, b"older")?;
        fs::write(&note, b"new")?;
        let mut job = Job::create(&fixture.jobs, &[note], &fixture.to, Transfer::Copy, |_| {
            Ok(())
        })?;
        assert!(run(&mut job)?.errors[0].conflict);
        assert_eq!(job.keep_both(0)?, OsStr::new("note (2).TXT"));
        done_on_a_stick(&mut job)?;
        assert_eq!(fs::read(&taken)?, b"older");
        assert_eq!(fs::read(fixture.to.join("note (2).TXT"))?, b"new");
        fixture.tidy()
    })
}

#[test]
fn a_folder_merges_into_the_one_that_is_there() -> Result {
    let fixture = Fixture::new(None)?;
    let there = fixture.to.join("Album");
    fs::create_dir(&there)?;
    fs::write(there.join("kept.txt"), b"kept")?;
    let mut job = fixture.job(Transfer::Move)?;
    let outcome = run(&mut job)?;
    assert!(outcome.errors[0].conflict);
    assert!(
        outcome.errors[0]
            .conflict_details
            .unwrap()
            .overwrite
            .is_none()
    );
    let merge = job.merge(0)?;
    run(&mut job)?;
    assert_eq!(merge.sources.len(), 5);
    let mut inner = Job::create(
        &fixture.jobs,
        &merge.sources,
        &merge.destination,
        merge.operation,
        |_| Ok(()),
    )?;
    done(&mut inner)?;
    fs::remove_dir(merge.emptied_source.unwrap())?;
    assert_eq!(fs::read(there.join("kept.txt"))?, b"kept");
    fs::remove_file(there.join("kept.txt"))?;
    // That folder was there before, and has dates and tags of its own.
    assert!(!noted(&there).try_exists()?);
    fs::write(noted(&there), b"Album")?;
    date_folder(&there)?;
    whole(&there)
}

#[test]
fn what_cannot_be_done_is_refused_before_anything_is_written() -> Result {
    let fixture = Fixture::new(None)?;
    let create = |source: &Path, target: &Path, operation| {
        Job::create(
            &fixture.jobs,
            &[source.to_owned()],
            target,
            operation,
            |_| Ok(()),
        )
        .err()
        .map(|error| format!("{error:#}"))
        .unwrap_or_default()
    };
    let album = fixture.album();
    for operation in [Transfer::Copy, Transfer::Move] {
        let error = create(&album, &album.join("Été 雪"), operation);
        assert!(error.contains("into itself"), "{error}");
        let error = create(&album, &album, operation);
        assert!(error.contains("into itself"), "{error}");
    }
    let error = create(&album, &fixture.from, Transfer::Move);
    assert!(error.contains("different destination"), "{error}");
    junction(&album.join("junction"), &fixture.to)?;
    // On one drive a move takes links along as they are.
    done(&mut fixture.job(Transfer::Move)?)?;
    assert!(
        fs::symlink_metadata(fixture.to.join("Album").join("junction"))?
            .file_type()
            .is_symlink()
    );
    Ok(())
}

#[test]
fn a_file_in_use_fails_alone_and_can_be_tried_again() -> Result {
    let fixture = Fixture::new(None)?;
    let busy = fixture.from.join("busy.txt");
    let free = fixture.from.join("free.txt");
    fs::write(&busy, b"busy")?;
    fs::write(&free, b"free")?;
    let held = File::options().read(true).share_mode(0).open(&busy);
    let sources = [busy.clone(), free];
    let create = || {
        Job::create(&fixture.jobs, &sources, &fixture.to, Transfer::Copy, |_| {
            Ok(())
        })
    };
    let mut job = match create() {
        Ok(job) => job,
        Err(error) => return Err(format!("{error:#}").into()),
    };
    let outcome = run(&mut job)?;
    assert_eq!((outcome.completed, outcome.errors.len()), (1, 1));
    assert!(!outcome.errors[0].conflict);
    assert_eq!(fs::read(fixture.to.join("free.txt"))?, b"free");
    drop(held);
    done(&mut job)?;
    assert_eq!(fs::read(fixture.to.join("busy.txt"))?, b"busy");
    fixture.tidy()
}

/// Another program has a file open and works in a folder. Both are named, and are one kind of
/// failure for "Skip all like this".
#[test]
fn a_program_in_the_way_is_named() -> Result {
    let fixture = Fixture::new(None)?;
    let (file, folder) = (fixture.from.join("log.txt"), fixture.from.join("Work"));
    fs::create_dir_all(folder.join("deep"))?;
    fs::write(folder.join("deep").join("other.txt"), b"other")?;
    let free = fixture.from.join("free.txt");
    fs::write(&free, b"free")?;
    let holds = |file: File, folder: &Path| {
        Command::new("cmd.exe")
            .args(["/d", "/q", "/k"])
            .current_dir(folder)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            // It prints nothing there.
            .stderr(file)
            .spawn()
    };
    let output = File::options()
        .write(true)
        .create_new(true)
        .share_mode(1)
        .open(&file)?;
    let mut child = holds(output, &folder.join("deep"))?;
    let check = || -> Result {
        let sources = [file.clone(), folder.clone(), free.clone()];
        let mut job = Job::create(&fixture.jobs, &sources, &fixture.to, Transfer::Move, |_| {
            Ok(())
        })
        .map_err(|error| format!("{error:#}"))?;
        let outcome = run(&mut job)?;
        let said: Vec<_> = (outcome.errors.iter())
            .map(|error| error.error.to_string())
            .collect();
        println!("{said:?}");
        assert_eq!(outcome.errors.len(), 2, "{said:?}");
        for (said, what) in said.iter().zip(["“log.txt” is", "Something in “Work” is"]) {
            assert_eq!(said, &format!("{what} open in cmd.exe"));
        }
        assert!(outcome.errors[0].is_like(&outcome.errors[0]));
        for index in 0..2 {
            job.skip(index).map_err(|error| format!("{error:#}"))?;
        }
        done(&mut job)?;

        let history = xx_ops::UndoHistory::new(fixture.jobs.clone());
        let (recycled, errors) = history.trash(&Trash, std::slice::from_ref(&file));
        assert_eq!(recycled, 0);
        assert_eq!(errors[0].to_string(), "“log.txt” is open in cmd.exe");
        Ok(())
    };
    let result = check();
    drop(child.stdin.take());
    child.wait()?;
    result
}

#[test]
fn a_copy_stopped_anywhere_goes_on() -> Result {
    stop_everywhere(
        None,
        Transfer::Copy,
        |_, _| Ok(()),
        |fixture, mut job, _| {
            done(&mut job)?;
            whole(&fixture.album())?;
            whole(&fixture.to.join("Album"))?;
            fixture.tidy()
        },
    )
}

/// T-NAME-01 for jobs (WIN-C01): halves of characters, which no text can hold, in the names of the
/// folder that is copied, what is in it and where it goes. The journal and Undo keep them.
#[test]
fn names_that_are_no_text_survive_a_stop_and_undo() -> Result {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    let odd = |half: u16, rest: &str| {
        let units: Vec<u16> = [half].into_iter().chain(rest.encode_utf16()).collect();
        OsString::from_wide(&units)
    };
    for operation in [Transfer::Copy, Transfer::Move] {
        for at in 0.. {
            let fixture = Fixture::new(None)?;
            let source = fixture.from.join(odd(0xd800, " folder"));
            let inner = odd(0xdc00, ".txt");
            fs::create_dir(&source)?;
            fs::write(source.join(&inner), b"inner")?;
            // The same but for the half: one mustn't become the other.
            fs::write(source.join(odd(0xdc01, ".txt")), b"other")?;
            let to = fixture.to.join(odd(0xdbff, ""));
            fs::create_dir(&to)?;
            let target = to.join(source.file_name().unwrap());
            let whole = |folder: &Path| -> Result {
                assert_eq!(fs::read(folder.join(&inner))?, b"inner");
                assert_eq!(fs::read(folder.join(odd(0xdc01, ".txt")))?, b"other");
                assert_eq!(fs::read_dir(folder)?.count(), 2);
                Ok(())
            };
            let sources = std::slice::from_ref(&source);
            let mut job = Job::create(&fixture.jobs, sources, &to, operation, |_| Ok(()))?;
            let mut left = at;
            let stopped = job.run(|_| {
                if left == 0 {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                left -= 1;
                Ok(())
            });
            let (path, ended) = (job.path().to_owned(), stopped.is_ok());
            drop(job);
            if !ended {
                let pending = pending_jobs(&fixture.jobs);
                assert_eq!(pending.len(), 1, "{operation:?} stopped at {at}");
                assert_eq!(pending[0].destination, to);
            }
            done(&mut Job::open(&path)?)?;
            whole(&target)?;
            assert_eq!(source.try_exists()?, operation == Transfer::Copy);

            // As after a restart.
            let undone = xx_ops::UndoHistory::new(fixture.jobs.clone()).undo(&Trash)?;
            assert_eq!(undone, Some(1), "{operation:?} stopped at {at}");
            whole(&source)?;
            assert!(!target.try_exists()?);
            if ended {
                break;
            }
        }
    }
    Ok(())
}

#[test]
fn a_copy_stopped_anywhere_can_be_given_up() -> Result {
    stop_everywhere(
        None,
        Transfer::Copy,
        |_, _| Ok(()),
        |fixture, mut job, _| {
            job.discard()?;
            whole(&fixture.album())?;
            let copy = fixture.to.join("Album");
            if copy.try_exists()? {
                whole(&copy)?;
            }
            assert!(pending_jobs(&fixture.jobs).is_empty());
            fixture.tidy()
        },
    )
}

/// `Album` is a file here, which replaces another.
fn replacing(fixture: &Fixture, job: &mut Job) -> Result {
    let outcome = run(job)?;
    let agreed = outcome.errors[0].conflict_details.unwrap().overwrite;
    job.overwrite(agreed.unwrap())?;
    assert_eq!(fs::read(fixture.to.join("one"))?, b"old");
    Ok(())
}

#[test]
fn a_replacement_stopped_anywhere_loses_neither() -> Result {
    for operation in [Transfer::Copy, Transfer::Move] {
        for give_up in [false, true] {
            replace_stopped_everywhere(None, operation, give_up)?;
        }
    }
    Ok(())
}

fn replace_stopped_everywhere(
    second: Option<PathBuf>,
    operation: Transfer,
    give_up: bool,
) -> Result {
    for at in 0..40 {
        let fixture = Fixture::new(second.clone())?;
        let one = fixture.from.join("one");
        let there = fixture.to.join("one");
        fs::write(&one, b"new")?;
        fs::write(&there, b"old")?;
        let sources = [one.clone()];
        let mut job = Job::create(&fixture.jobs, &sources, &fixture.to, operation, |_| Ok(()))?;
        replacing(&fixture, &mut job)?;
        let mut left = at;
        let ended = job
            .run(|_| {
                left -= 1;
                if left < 0 {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Ok(())
            })
            .is_ok();
        let path = job.path().to_owned();
        drop(job);
        let mut job = Job::open(&path)?;
        if give_up {
            job.discard()?;
            let now = fs::read(&there)?;
            assert!(now == b"old" || now == b"new", "stopped at {at}");
            if now == b"old" {
                assert_eq!(fs::read(&one)?, b"new", "stopped at {at}");
            }
        } else {
            done(&mut job)?;
            assert_eq!(fs::read(&there)?, b"new", "stopped at {at}");
        }
        fixture.tidy()?;
        if ended {
            return Ok(());
        }
    }
    unreachable!()
}

#[test]
#[ignore = "needs a second drive"]
fn a_move_between_drives_stopped_anywhere_goes_on() -> Result {
    stop_everywhere(
        second_drive(),
        Transfer::Move,
        |_, _| Ok(()),
        |fixture, mut job, _| {
            done(&mut job)?;
            whole(&fixture.to.join("Album"))?;
            assert!(!fixture.album().try_exists()?);
            fixture.tidy()
        },
    )
}

#[test]
#[ignore = "needs a second drive"]
fn a_move_between_drives_given_up_keeps_a_whole_original_or_copy() -> Result {
    stop_everywhere(
        second_drive(),
        Transfer::Move,
        |_, _| Ok(()),
        |fixture, mut job, ended| {
            let gave_up = job.discard();
            let moved = !fixture.album().try_exists()?;
            if gave_up.is_err() || ended || moved {
                // It had begun to remove the original, so it has to be finished, or it was done.
                done(&mut job)?;
                whole(&fixture.to.join("Album"))?;
                assert!(!fixture.album().try_exists()?);
            } else {
                whole(&fixture.album())?;
            }
            fixture.tidy()
        },
    )
}

#[test]
#[ignore = "needs a second drive"]
fn an_original_changed_while_it_moves_is_kept() -> Result {
    let fixture = Fixture::new(second_drive())?;
    let mut job = fixture.job(Transfer::Move)?;
    let late = fixture.album().join("Été 雪").join("late.txt");
    let outcome = job.run(|progress| {
        if matches!(progress, JobProgress::Ready { .. }) {
            fs::write(&late, b"written during the move")?;
            // `whole` looks at the dates as well.
            date_folder(late.parent().unwrap())
                .map_err(|error| io::Error::other(error.to_string()))?;
        }
        Ok(())
    })?;
    let error = format!("{:#}", outcome.errors[0].error);
    assert!(error.contains("Both are kept"), "{error}");
    assert_eq!(fs::read(&late)?, b"written during the move");
    whole(&fixture.album())?;
    whole(&fixture.to.join("Album"))?;
    job.skip(0)?;
    fixture.tidy()
}

/// What a swap puts in the place of a file: as long, and with the same dates and attributes.
fn twin_of(data: &[u8]) -> Vec<u8> {
    data.iter().map(|byte| byte ^ 0x55).collect()
}

/// Every file below `folder`, in our own hidden folders too.
fn files_in(folder: &Path, found: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            files_in(&entry.path(), found)?;
        } else {
            found.push(entry.path());
        }
    }
    Ok(())
}

/// Put another file where the original of that name is, which goes to `aside`. False if Windows
/// did not allow it at this moment, or the original is gone.
fn swap(from: &Path, name: &str, aside: &Path) -> io::Result<bool> {
    let mut files = Vec::new();
    files_in(from, &mut files)?;
    let Some(path) = files
        .into_iter()
        .find(|path| path.ends_with(name) || path.ends_with("item"))
    else {
        return Ok(false);
    };
    let (data, meta) = match (fs::read(&path), fs::metadata(&path)) {
        (Ok(data), Ok(meta)) => (data, meta),
        _ => return Ok(false),
    };
    let folder = path.parent().expect("a file's folder");
    let above = fs::metadata(folder)?;
    if fs::rename(&path, aside).is_err() {
        return Ok(false);
    }
    fs::write(&path, twin_of(&data))?;
    let dates = |meta: &fs::Metadata| {
        io::Result::Ok(
            FileTimes::new()
                .set_modified(meta.modified()?)
                .set_created(meta.created()?),
        )
    };
    let file = File::options().write(true).open(&path)?;
    file.set_times(dates(&meta)?)?;
    drop(file);
    // The dates of its folder tell nothing either.
    if let Ok(folder) = File::options()
        .access_mode(0x100)
        .custom_flags(0x0200_0000)
        .open(folder)
    {
        folder.set_times(dates(&above)?)?;
    }
    Ok(true)
}

/// Swap a file for another at every report a job makes, once each. The other must not be lost,
/// and what was selected must not arrive as something else.
fn swap_everywhere(
    second: Option<PathBuf>,
    operation: Transfer,
    selected: &str,
    name: &str,
) -> Result {
    let (mut swaps, mut refused) = (0, 0);
    for at in 0.. {
        let fixture = Fixture::new(second.clone())?;
        let sources = [fixture.from.join(selected)];
        let mut job = Job::create(&fixture.jobs, &sources, &fixture.to, operation, |_| Ok(()))?;
        let original = fs::read(fixture.album().join(name))?;
        let twin = twin_of(&original);
        let aside = fixture.from.parent().unwrap().join("aside");
        let (mut left, mut last, mut swapped) = (at, None, false);
        let result = job.run(|progress| {
            if last.is_none() {
                if left == 0 {
                    last = Some(format!("{progress:?}"));
                    swapped = swap(&fixture.from, name, &aside)?;
                }
                left -= 1;
            }
            Ok(())
        });
        let when = format!("{operation:?} of {selected}, {name} swapped at {at}, {last:?}");
        let outcome = result.map_err(|error| format!("{when}: {error:#}"))?;
        let Some(_) = last else {
            assert!(at > 3, "{when}: only {at} steps");
            assert!(swaps > 0, "{when}: no swap");
            assert!(refused > 0, "{when}: none was noticed");
            return Ok(());
        };
        if !swapped {
            continue;
        }
        swaps += 1;
        refused += usize::from(!outcome.errors.is_empty());
        assert_eq!(fs::read(&aside)?, original, "{when}");
        let contents = |folder: &Path| -> Result<Vec<Vec<u8>>> {
            let mut files = Vec::new();
            files_in(folder, &mut files)?;
            let named = files.into_iter().filter(|path| {
                path.ends_with(name) || path.file_name() == Some(OsStr::new("item"))
            });
            Ok(named.map(fs::read).collect::<io::Result<_>>()?)
        };
        let (here, there) = (contents(&fixture.from)?, contents(&fixture.to)?);
        for data in here.iter().chain(&there) {
            assert!(*data == original || *data == twin, "{when}: a mixed file");
        }
        assert!(
            here.contains(&twin) || operation == Transfer::Move && there.contains(&twin),
            "{when}: the other file is lost, {:?}",
            outcome.errors
        );
        if selected.ends_with(name) {
            assert!(!there.contains(&twin), "{when}: it arrived as another");
        }
    }
    unreachable!()
}

#[test]
fn a_file_swapped_during_a_copy_is_noticed() -> Result {
    swap_everywhere(None, Transfer::Copy, r"Album\Été 雪\b.bin", r"Été 雪\b.bin")
}

#[test]
fn a_file_swapped_during_a_move_on_one_drive_is_noticed() -> Result {
    swap_everywhere(None, Transfer::Move, r"Album\Été 雪\b.bin", r"Été 雪\b.bin")
}

#[test]
#[ignore = "needs a second drive"]
fn a_file_swapped_while_it_moves_between_drives_is_kept() -> Result {
    swap_everywhere(
        second_drive(),
        Transfer::Move,
        r"Album\Été 雪\b.bin",
        r"Été 雪\b.bin",
    )
}

#[test]
#[ignore = "needs a second drive"]
fn a_file_swapped_in_a_folder_that_moves_between_drives_is_kept() -> Result {
    for name in ["a.txt", r"Été 雪\b.bin"] {
        swap_everywhere(second_drive(), Transfer::Move, "Album", name)?;
    }
    Ok(())
}

#[test]
#[ignore = "needs a second drive"]
fn what_is_added_while_a_move_between_drives_removes_the_original_stays() -> Result {
    let fixture = Fixture::new(second_drive())?;
    let mut job = fixture.job(Transfer::Move)?;
    let mut late = None;
    let outcome = job.run(|progress| {
        if matches!(progress, JobProgress::SourcePurgeStarted { .. }) {
            let mut files = Vec::new();
            files_in(&fixture.from, &mut files)?;
            let beside = files.into_iter().find(|path| path.ends_with("b.bin"));
            let path = beside.unwrap().with_file_name("late.txt");
            fs::write(&path, b"written during the removal")?;
            late = Some(path);
        }
        Ok(())
    })?;
    let error = format!("{:#}", outcome.errors[0].error);
    assert!(
        error.contains("late.txt was added after the copy"),
        "{error}"
    );
    assert_eq!(fs::read(late.unwrap())?, b"written during the removal");
    whole(&fixture.to.join("Album"))
}

#[test]
#[ignore = "needs a second drive"]
fn a_move_between_drives_comes_back() -> Result {
    let fixture = Fixture::new(second_drive())?;
    let mut job = fixture.job(Transfer::Move)?;
    done(&mut job)?;
    assert_eq!(job.undo(&Trash)?, 1);
    whole(&fixture.album())?;
    assert_eq!(fs::read_dir(&fixture.to)?.count(), 0);
    fixture.tidy()
}

/// WIN-O05/O06: stop during an alternate stream, before the move can retire its source.
#[test]
#[ignore = "needs a second NTFS drive"]
fn interrupted_stream_move_between_drives_resumes_and_can_be_undone() -> Result {
    let fixture = Fixture::new(second_drive())?;
    let source = fixture.from.join("item.bin");
    let destination = fixture.to.join("item.bin");
    let extra_stream = |file: &Path| {
        let mut name = file.as_os_str().to_owned();
        name.push(":fixture-stream");
        PathBuf::from(name)
    };
    let primary = b"main data";
    let extra = vec![0x7e; 512 * 1024];
    fs::write(&source, primary)?;
    fs::write(ads(&source), ZONE)?;
    fs::write(extra_stream(&source), &extra)?;

    let verify = |file: &Path| -> Result {
        assert_eq!(fs::read(file)?, primary);
        assert_eq!(fs::read(ads(file))?, ZONE);
        assert_eq!(fs::read(extra_stream(file))?, extra);
        Ok(())
    };
    let mut job = Job::create(
        &fixture.jobs,
        std::slice::from_ref(&source),
        &fixture.to,
        Transfer::Move,
        |_| Ok(()),
    )?;
    let mut interrupted = false;
    let result = job.run(|progress| {
        if let JobProgress::Copying { bytes, .. } = progress
            && bytes > (primary.len() + ZONE.len()) as u64
            && bytes < extra.len() as u64
        {
            interrupted = true;
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(())
    });
    assert!(interrupted && result.is_err(), "{result:?}");
    assert!(!destination.try_exists()?);
    verify(&source)?;

    let journal = job.path().to_owned();
    drop(job);
    let mut job = Job::open(&journal)?;
    done(&mut job)?;
    assert!(!source.try_exists()?);
    verify(&destination)?;

    assert_eq!(job.undo(&Trash)?, 1);
    assert!(!destination.try_exists()?);
    verify(&source)?;
    fixture.tidy()
}

/// T-OPS-02: the payloads fit by byte count, but each named stream needs its own cluster.
#[test]
#[ignore = "fills a disposable VHDX supplied by the Windows job"]
fn a_cross_volume_move_refuses_before_staging_when_clusters_do_not_fit() -> Result {
    const MIB: u64 = 1 << 20;
    let volume = PathBuf::from(
        std::env::var_os("XXPLORER_TEST_PREFLIGHT_VOLUME").expect("disposable preflight VHDX"),
    );
    let (_, total) = xx_core::fs::free_space(&volume)?;
    assert!(total <= 512 * MIB, "expected a small disposable disk");
    let fixture = Fixture::new(Some(volume))?;
    let target = Directory::open_verbatim(&fixture.to.canonicalize()?)?;
    let source = Directory::open_verbatim(&fixture.from.canonicalize()?)?;
    assert!(source.is_cross_volume_with(&target)?);

    // Leave a few MiB for the test's payload. The filler is outside the destination
    // folder so any publication or invisible staging there will fail the assertion.
    let filler = tempfile::NamedTempFile::new_in(fixture.to.parent().unwrap())?;
    let before = target.volume_space()?.available_to_caller;
    filler
        .as_file()
        .set_len(before.checked_sub(4 * MIB).expect("empty test disk"))?;
    filler.as_file().sync_all()?;
    let space = target.volume_space()?;
    let available = space.available_to_caller;
    assert!(
        (2..=16 * MIB).contains(&available),
        "free bytes: {available}"
    );
    assert!(
        target.holds_named_streams()?,
        "expected NTFS stream support"
    );
    let payload = vec![0x5a; usize::try_from(available - 2 * space.allocation_unit - 1)?];
    let first = fixture.from.join("first.bin");
    let second = fixture.from.join("second.bin");
    let extra = |path: &Path| path.with_file_name("first.bin:notes");
    fs::write(&first, &payload)?;
    fs::write(ads(&first), ZONE)?;
    fs::write(extra(&first), b"notes")?;
    fs::write(&second, b"x")?;
    let mut job = Job::create(
        &fixture.jobs,
        &[first.clone(), second.clone()],
        &fixture.to,
        Transfer::Move,
        |_| Ok(()),
    )?;
    let mut started = false;
    let error = job
        .run(|progress| {
            if matches!(progress, JobProgress::Started { .. }) {
                started = true;
                return Err(io::Error::other(
                    "job started before ruling out insufficient space",
                ));
            }
            Ok(())
        })
        .expect_err("the destination is one cluster short");
    let shortage = error
        .downcast_ref::<NoSpace>()
        .unwrap_or_else(|| panic!("expected NoSpace, got {error:#}"));
    assert_eq!(shortage.available, available);
    assert_eq!(shortage.needed, available + space.allocation_unit);
    assert!(!started);
    assert!(fs::read_dir(&fixture.to)?.next().is_none());
    assert_eq!(fs::read(&first)?, payload);
    assert_eq!(fs::read(ads(&first))?, ZONE);
    assert_eq!(fs::read(extra(&first))?, b"notes");
    assert_eq!(fs::read(&second)?, b"x");

    filler.close()?;
    // Reopen the same journal as a new process would, after space was freed.
    let journal = job.path().to_owned();
    drop(job);
    let mut job = Job::open(&journal)?;
    job.run(|progress| match progress {
        JobProgress::Ready { index: 0 } => Err(io::ErrorKind::Interrupted.into()),
        _ => Ok(()),
    })
    .expect_err("stop with the first copy staged");
    drop(job);

    let stages = fs::read_dir(&fixture.to)?.collect::<io::Result<Vec<_>>>()?;
    assert_eq!(stages.len(), 1);
    assert!(
        stages[0]
            .file_name()
            .to_string_lossy()
            .starts_with(".xxpart-")
    );
    let missing = stages[0].path().join("item");
    assert!(missing.is_file());
    fs::remove_file(&missing)?;

    let filler = tempfile::NamedTempFile::new_in(fixture.to.parent().unwrap())?;
    let free = target.volume_space()?.available_to_caller;
    filler.as_file().set_len(
        free.checked_sub(shortage.needed / 2)
            .expect("test disk has room"),
    )?;
    filler.as_file().sync_all()?;
    let mut job = Job::open(&journal)?;
    let error = job
        .run(|progress| match progress {
            JobProgress::Started { .. } => {
                Err(io::Error::other("preflight trusted a missing stage"))
            }
            _ => Ok(()),
        })
        .expect_err("recreating the missing staged file needs more space than is free");
    let resumed_shortage = error
        .downcast_ref::<NoSpace>()
        .unwrap_or_else(|| panic!("reopened job should report NoSpace, got {error:#}"));
    assert_eq!(resumed_shortage.needed, shortage.needed);
    assert!(resumed_shortage.available < resumed_shortage.needed);
    assert!(!missing.exists() && !fixture.to.join("first.bin").exists());
    assert!(first.is_file() && second.is_file());
    filler.close()?;
    drop(job);

    done(&mut Job::open(&journal)?)?;
    assert!(!first.try_exists()? && !second.try_exists()?);
    let copied = fixture.to.join("first.bin");
    assert_eq!(fs::read(&copied)?, payload);
    assert_eq!(fs::read(ads(&copied))?, ZONE);
    assert_eq!(fs::read(extra(&copied))?, b"notes");
    assert_eq!(fs::read(fixture.to.join("second.bin"))?, b"x");
    fixture.tidy()
}

/// The marks of downloaded files are all that a stick may leave out. A WebDAV server may leave out
/// more, and then it is said.
fn done_on_a_stick(job: &mut Job) -> Result<Vec<&'static str>> {
    let outcome = run(job)?;
    if let Some(error) = outcome.errors.first() {
        return Err(format!("{:#}", error.error).into());
    }
    let lost = &outcome.metadata_dropped;
    let webdav = through_webdav()?;
    assert!(
        lost.iter()
            .all(|&what| what == "the marks of downloaded files"
                || what == "tags, comments and ratings"
                || webdav && what != "extra data streams"),
        "{lost:?}"
    );
    assert!(
        !lost.contains(&"modification dates") || !keeps_dates(),
        "{lost:?}"
    );
    Ok(outcome.metadata_dropped)
}

/// Whether a server is known to keep the dates it is given.
fn keeps_dates() -> bool {
    std::env::var_os("XXPLORER_TEST_DATES").is_some_and(|dates| dates == "kept")
}

fn on_sticks(test: impl Fn(PathBuf) -> Result) -> Result {
    let sticks = std::env::var("XXPLORER_TEST_FAT").expect("disks made for this test");
    for stick in sticks.split(';') {
        test(stick.into()).map_err(|error| {
            let causes = std::iter::successors(error.source(), |cause| cause.source());
            let causes: Vec<_> = causes.map(ToString::to_string).collect();
            format!("on {stick}: {error}: {}", causes.join(": "))
        })?;
    }
    Ok(())
}

#[test]
#[ignore = "needs FAT32 and exFAT disks"]
fn a_folder_goes_onto_a_stick_and_back() -> Result {
    on_sticks(|stick| {
        for operation in [Transfer::Copy, Transfer::Move] {
            if operation == Transfer::Move && through_webdav()? {
                // For a minute Windows gives the dates of what had the same path before. A move
                // off the drive would then keep both.
                std::thread::sleep(std::time::Duration::from_secs(65));
            }
            // Into the top folder, which has neither dates nor an ID.
            let fixture = Fixture::new(None)?;
            let sources = [fixture.album()];
            let mut job = Job::create(&fixture.jobs, &sources, &stick, operation, |_| Ok(()))?;
            let lost = done_on_a_stick(&mut job)?;
            if through_webdav()? {
                assert_eq!(!lost.contains(&"modification dates"), keeps_dates());
            }
            let there = stick.join("Album");
            whole_without_mark(&there)?;
            if lost.contains(&"tags, comments and ratings") {
                let refused = xx_core::tags::write(&there, &["Tax".into()]).unwrap_err();
                assert_eq!(refused.kind(), std::io::ErrorKind::Unsupported, "{refused}");
            } else {
                assert_eq!(xx_core::tags::read(&there), ["Album"]);
            }
            assert_eq!(fixture.album().try_exists()?, operation == Transfer::Copy);

            // Again: the name is taken, and nothing is replaced unasked.
            if operation == Transfer::Copy {
                let mut again =
                    Job::create(&fixture.jobs, &sources, &stick, operation, |_| Ok(()))?;
                assert!(run(&mut again)?.errors[0].conflict);
                again.discard()?;
            }

            let mut back = Job::create(
                &fixture.jobs,
                std::slice::from_ref(&there),
                &fixture.to,
                Transfer::Move,
                |_| Ok(()),
            )?;
            done(&mut back)?;
            whole_without_mark(&fixture.to.join("Album"))?;
            assert!(!there.try_exists()?);
            fixture.tidy()?;
            for entry in fs::read_dir(&stick)? {
                let name = entry?.file_name();
                assert!(!name.to_string_lossy().starts_with(".xxpart"), "{name:?}");
            }
        }
        Ok(())
    })
}

#[test]
#[ignore = "needs FAT32 and exFAT disks"]
fn undo_of_a_move_takes_it_off_a_stick_and_a_copy_stays() -> Result {
    on_sticks(|stick| {
        let fixture = Fixture::new(Some(stick))?;
        let mut job = fixture.job(Transfer::Copy)?;
        done_on_a_stick(&mut job)?;
        // Taking it back would need a Recycle Bin.
        assert_eq!(job.undo(&Trash)?, 0);
        // Windows remembers for a while that a name is gone from a WebDAV server, also once it is
        // back.
        if !through_webdav()? {
            fs::remove_file(fixture.to.join("Album").join("hidden.ini"))?;
        }
        fs::rename(fixture.to.join("Album"), fixture.to.join("first"))?;
        let mut job = fixture.job(Transfer::Move)?;
        done_on_a_stick(&mut job)?;
        assert!(!fixture.album().try_exists()?);
        assert_eq!(job.undo(&Trash)?, 1);
        whole_without_mark(&fixture.album())?;
        fixture.tidy()
    })
}

#[test]
#[ignore = "needs FAT32 and exFAT disks"]
fn a_move_within_a_stick_stopped_anywhere_goes_on_and_comes_back() -> Result {
    on_sticks(|stick| {
        for at in 0..20 {
            let fixture = Fixture::new(Some(stick.clone()))?;
            done_on_a_stick(&mut fixture.job(Transfer::Copy)?)?;
            let (here, there) = (fixture.to.join("Album"), fixture.to.join("inner"));
            fs::create_dir(&there)?;
            let mut job = Job::create(
                &fixture.jobs,
                std::slice::from_ref(&here),
                &there,
                Transfer::Move,
                |_| Ok(()),
            )?;
            let mut left = at;
            let ended = job
                .run(|_| {
                    left -= 1;
                    if left < 0 {
                        return Err(io::ErrorKind::Interrupted.into());
                    }
                    Ok(())
                })
                .is_ok();
            let path = job.path().to_owned();
            drop(job);
            let mut job = Job::open(&path)?;
            done_on_a_stick(&mut job).map_err(|error| format!("stopped at {at}: {error}"))?;
            whole_without_mark(&there.join("Album"))?;
            assert!(!here.try_exists()?);
            assert_eq!(job.undo(&Trash)?, 1);
            whole_without_mark(&here)?;
            assert_eq!(fs::read_dir(&there)?.count(), 0);
            if ended {
                return Ok(());
            }
        }
        unreachable!()
    })
}

#[test]
#[ignore = "needs FAT32 and exFAT disks"]
fn a_move_to_a_stick_stopped_anywhere_goes_on_or_is_given_up_whole() -> Result {
    on_sticks(|stick| {
        for give_up in [false, true] {
            stop_everywhere(
                Some(stick.clone()),
                Transfer::Move,
                |_, _| Ok(()),
                |fixture, mut job, ended| {
                    let gave_up = give_up && job.discard().is_ok();
                    if gave_up && !ended && fixture.album().try_exists()? {
                        whole(&fixture.album())?;
                    } else {
                        done_on_a_stick(&mut job)?;
                        whole_without_mark(&fixture.to.join("Album"))?;
                        assert!(!fixture.album().try_exists()?);
                    }
                    fixture.tidy()
                },
            )?;
        }
        Ok(())
    })
}

#[test]
#[ignore = "needs FAT32 and exFAT disks"]
fn a_replacement_on_a_stick_stopped_anywhere_loses_neither() -> Result {
    on_sticks(|stick| {
        for give_up in [false, true] {
            replace_stopped_everywhere(Some(stick.clone()), Transfer::Copy, give_up)?;
        }
        Ok(())
    })
}

#[test]
#[ignore = "needs FAT32 and exFAT disks"]
fn a_file_too_long_for_fat32_is_refused_before_anything_is_written() -> Result {
    on_sticks(|stick| {
        let fixture = Fixture::new(Some(stick))?;
        let long = fixture.from.join("long.bin");
        let file = File::create(&long)?;
        // Sparse, so that it takes no room here.
        let made = Command::new("fsutil")
            .args(["sparse", "setflag"])
            .arg(&long)
            .status()?;
        assert!(made.success());
        file.set_len(u64::from(u32::MAX) + 1)?;
        drop(file);
        let sources = [long];
        let made = Job::create(&fixture.jobs, &sources, &fixture.to, Transfer::Copy, |_| {
            Ok(())
        });
        // exFAT takes it, and this disk has no room for it, which `run` finds first.
        let error = match made {
            Ok(mut job) => {
                let error = job.run(|_| Ok(())).expect_err("no room");
                job.discard()?;
                error
            }
            Err(error) => error,
        };
        let error = format!("{error:#}");
        assert!(
            error.contains("FAT32") || error.contains("space"),
            "{error}"
        );
        assert_eq!(fs::read_dir(&fixture.to)?.count(), 0);
        Ok(())
    })
}

#[test]
#[ignore = "needs FAT32 and exFAT disks"]
fn deleting_on_a_stick_is_for_good_and_takes_read_only_files_when_asked() -> Result {
    on_sticks(|stick| {
        let fixture = Fixture::new(Some(stick))?;
        done_on_a_stick(&mut fixture.job(Transfer::Copy)?)?;
        let dir = Dir::open_absolute(&fixture.to)?;
        assert!(dir.prepare_trash(OsStr::new("Album")).is_err());
        dir.prepare_permanent_delete(OsStr::new("Album"))?
            .confirm(ReadOnlyPolicy::DeleteConfirmed, |_, _| Ok(()))?;
        assert_eq!(fs::read_dir(&fixture.to)?.count(), 0);
        Ok(())
    })
}

#[test]
#[ignore = "needs the shares Windows makes of whole drives for administrators"]
fn a_folder_reached_through_a_share_is_known_as_the_same() -> Result {
    let fixture = Fixture::new(None)?;
    let local = fixture.album().canonicalize()?;
    let local = local
        .to_str()
        .unwrap()
        .trim_start_matches(r"\\?\")
        .to_owned();
    let (drive, rest) = local.split_once(':').unwrap();
    let shared = PathBuf::from(format!(r"\\localhost\{drive}${rest}"));
    let into = |target: &Path| {
        Job::create(
            &fixture.jobs,
            &[fixture.album()],
            target,
            Transfer::Copy,
            |_| Ok(()),
        )
    };
    let error = into(&shared.join("Été 雪")).err().expect("into itself");
    assert!(format!("{error:#}").contains("into itself"), "{error:#}");
    // Beside itself: its own name is taken, by itself, so replacing isn't offered.
    let one = fixture.from.join("one");
    fs::write(&one, b"one")?;
    let beside = shared.parent().unwrap();
    let mut job = Job::create(
        &fixture.jobs,
        std::slice::from_ref(&one),
        beside,
        Transfer::Copy,
        |_| Ok(()),
    )?;
    let outcome = run(&mut job)?;
    assert!(outcome.errors[0].conflict);
    assert!(
        outcome.errors[0]
            .conflict_details
            .unwrap()
            .overwrite
            .is_none()
    );
    job.discard()?;
    assert_eq!(fs::read(&one)?, b"one");
    fixture.tidy()
}

#[test]
fn links_are_copied_as_links_and_never_followed() -> Result {
    let fixture = Fixture::new(None)?;
    let folder = links(&fixture)?;
    let there = fixture.to.join("Links");
    let one = folder.join("junction");
    let sources = [folder.clone(), one.clone()];
    let mut job = Job::create(&fixture.jobs, &sources, &fixture.to, Transfer::Copy, |_| {
        Ok(())
    })?;
    done(&mut job)?;
    same_links(&fixture, &there)?;
    same_links(&fixture, &folder)?;
    let alone = fixture.to.join("junction");
    assert_eq!(fs::read_link(&alone)?, fixture.from.join("outside"));
    let dates = |path: &Path| -> io::Result<_> {
        let meta = fs::symlink_metadata(path)?;
        Ok((meta.modified()?, meta.created()?, meta.file_attributes()))
    };
    assert_eq!(dates(&alone)?, dates(&one)?);
    assert_eq!(
        dates(&there.join("broken"))?,
        dates(&folder.join("broken"))?
    );
    // Undo takes only the links away.
    assert_eq!(job.undo(&Trash)?, 2);
    assert_eq!(fs::read_dir(&fixture.to)?.count(), 0);
    same_links(&fixture, &folder)?;
    fixture.tidy()
}

#[test]
#[ignore = "needs a folder on a second NTFS drive"]
fn links_move_between_drives_stopped_anywhere() -> Result {
    for at in 0.. {
        let fixture = Fixture::new(second_drive())?;
        let folder = links(&fixture)?;
        let sources = [folder.clone()];
        let mut job = Job::create(&fixture.jobs, &sources, &fixture.to, Transfer::Move, |_| {
            Ok(())
        })?;
        let mut left = at;
        let stopped = job.run(|_| {
            if left == 0 {
                return Err(io::ErrorKind::Interrupted.into());
            }
            left -= 1;
            Ok(())
        });
        let path = job.path().to_owned();
        drop(job);
        let mut job = Job::open(&path)?;
        if stopped.is_err() {
            done(&mut job)?;
        }
        same_links(&fixture, &fixture.to.join("Links"))?;
        assert!(!folder.try_exists()?);
        fixture.tidy()?;
        assert_eq!(job.undo(&Trash)?, 1);
        same_links(&fixture, &folder)?;
        if stopped.is_ok() {
            assert!(at > 8, "only {at} steps");
            return Ok(());
        }
    }
    unreachable!()
}

#[test]
#[ignore = "needs empty FAT32 and exFAT disks"]
fn links_are_refused_for_a_stick_before_anything_is_written() -> Result {
    on_sticks(|stick| {
        let fixture = Fixture::new(Some(stick))?;
        let sources = [links(&fixture)?];
        let error = Job::create(&fixture.jobs, &sources, &fixture.to, Transfer::Copy, |_| {
            Ok(())
        })
        .err()
        .expect("refused");
        assert!(format!("{error:#}").contains("is a link"), "{error:#}");
        assert_eq!(fs::read_dir(&fixture.to)?.count(), 0);
        fixture.tidy()
    })
}

/// WIN-O05: a copy on ReFS shares its blocks with the original, so a file can be copied that is
/// larger than what is free. Elsewhere the same is refused before anything is written.
#[test]
#[ignore = "needs a ReFS disk"]
fn a_copy_on_refs_needs_no_space() -> Result {
    let disk = PathBuf::from(std::env::var_os("XXPLORER_TEST_REFS").expect("a ReFS disk"));
    let fixture = Fixture::new(None)?;
    let folder = tempfile::tempdir_in(&disk)?;
    let (from, to) = (folder.path().join("large"), folder.path().join("to"));
    fs::create_dir(&to)?;
    const MB: u64 = 1 << 20;
    let data: Vec<u8> = (0..MB as u32).map(|n| (n % 251) as u8).collect();
    let size = 600 * MB;
    let mut file = File::create(&from)?;
    for _ in 0..600 {
        io::Write::write_all(&mut file, &data)?;
    }
    file.sync_all()?;
    drop(file);
    // Windows reserves this without writing anything.
    let (free, _) = xx_core::fs::free_space(&disk)?;
    File::create(folder.path().join("filler"))?.set_len(free - 400 * MB)?;
    let (left, _) = xx_core::fs::free_space(&disk)?;
    assert!(left < size, "{left} bytes are free, for {size}");

    let sources = [from.clone()];
    let mut job = Job::create(&fixture.jobs, &sources, &to, Transfer::Copy, |_| Ok(()))?;
    let outcome = job.run(|_| Ok(()))?;
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    let copy = to.join("large");
    assert_eq!(fs::metadata(&copy)?.len(), size);
    let mut file = File::open(&copy)?;
    let mut part = vec![0; data.len()];
    for _ in 0..600 {
        io::Read::read_exact(&mut file, &mut part)?;
        assert!(part == data);
    }
    Ok(())
}

/// WIN-N05: `XXPLORER_TEST_NFS_FOLDER` is `folder;shared`, a folder of this computer that is
/// exported read-only, and the name Windows' NFS client opens it under.
#[test]
#[ignore = "needs an NFS export"]
fn a_folder_comes_off_an_nfs_share_and_nothing_goes_onto_it() -> Result {
    let given = std::env::var("XXPLORER_TEST_NFS_FOLDER")?;
    let (folder, shared) = given.split_once(';').unwrap();
    let source = Path::new(folder).join("Off");
    fs::create_dir_all(source.join("inner"))?;
    fs::write(source.join("a.txt"), b"first")?;
    fs::write(source.join("inner").join("b.bin"), vec![7; 3_000_000])?;
    let shared = Path::new(shared);
    let fixture = Fixture::new(None)?;
    let create = |sources: &[PathBuf], to: &Path, operation| {
        Job::create(&fixture.jobs, sources, to, operation, |_| Ok(()))
    };
    let off = [shared.join("Off")];
    let mut job = create(&off, &fixture.to, Transfer::Copy)?;
    done(&mut job)?;
    let copy = fixture.to.join("Off");
    assert_eq!(fs::read(copy.join("a.txt"))?, b"first");
    assert_eq!(
        fs::read(copy.join("inner").join("b.bin"))?,
        vec![7; 3_000_000]
    );
    for (sources, to, operation) in [
        (&off[..], &*fixture.from, Transfer::Move),
        (&[fixture.album()][..], shared, Transfer::Copy),
    ] {
        let error = match create(sources, to, operation) {
            Err(error) => error,
            Ok(mut job) => run(&mut job)?.errors.remove(0).error,
        };
        assert!(xx_core::shares::is_read_only_share(&error), "{error:#}");
    }
    assert_eq!(fs::read(source.join("a.txt"))?, b"first");
    Ok(())
}

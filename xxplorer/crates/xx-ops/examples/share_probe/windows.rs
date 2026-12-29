//! Native Windows share probe. Unsupported server capabilities are reported separately
//! from the transfer invariants the probe requires.

use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
    time::Instant,
};

use anyhow::{Context, ensure};
use xx_ops::{Job, JobProgress, Transfer};
use xx_winapi::directory::{Directory, FlushStatus};

const MARK: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\n";
const BODY: &[u8] = b"disposable xxplorer share probe\n";
const CHUNK: usize = 1 << 20;

fn line(name: &str, verdict: &str, detail: impl std::fmt::Display) {
    println!("{name}\t{verdict}\t{detail}");
}

pub(super) fn run() -> anyhow::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mut folder = || {
        args.next()
            .map(PathBuf::from)
            .context("usage: share-probe MOUNTED_DIR SCRATCH_DIR [BIG_MIB] [SMALL_FILES]")
    };
    let mounted = folder()?.canonicalize()?;
    let scratch = folder()?.canonicalize()?;
    let big: usize = args
        .next()
        .map_or(Ok(64), |arg| arg.to_string_lossy().parse())?;
    let small: usize = args
        .next()
        .map_or(Ok(500), |arg| arg.to_string_lossy().parse())?;
    ensure!(args.next().is_none(), "Too many share-probe arguments");
    ensure!(
        fs::read_dir(&mounted)?.next().is_none(),
        "{} must be empty",
        mounted.display()
    );
    ensure!(
        !Directory::open_verbatim(&scratch)?.is_remote()?,
        "SCRATCH_DIR must be local"
    );
    if std::env::var_os("XX_PROBE_REQUIRE_REMOTE").is_some() {
        ensure!(
            Directory::open_verbatim(&mounted)?.is_remote()?,
            "MOUNTED_DIR must be remote for this run"
        );
    }

    let target = tempfile::Builder::new()
        .prefix("xxplorer-share-probe-")
        .tempdir_in(&mounted)?
        .keep();
    let local = tempfile::Builder::new()
        .prefix("xxplorer-share-probe-")
        .tempdir_in(&scratch)?
        .keep();
    line(
        "fixtures",
        "ok",
        format_args!("share={} scratch={}", target.display(), local.display()),
    );
    let directory = Directory::open_verbatim(&target)?;
    let space = directory.volume_space()?;
    line(
        "volume",
        "ok",
        format_args!(
            "filesystem={} remote={} allocation unit={} B",
            xx_winapi::file_identity::filesystem_of(&target)?,
            directory.is_remote()?,
            space.allocation_unit,
        ),
    );
    let flush = directory.flush_namespace()?;
    line(
        "namespace flush",
        if flush == FlushStatus::Acknowledged {
            "ok"
        } else {
            "no"
        },
        format_args!("{flush:?}"),
    );

    capability_checks(&target, &directory)?;
    transfer_checks(&target, &local)?;
    throughput(&target, big, small)?;
    Ok(())
}

fn capability_checks(target: &Path, directory: &Directory) -> anyhow::Result<()> {
    let first = target.join("Case.txt");
    let renamed = target.join("renamed.txt");
    let mut file = File::create_new(&first)?;
    file.write_all(BODY)?;
    file.sync_all()?;
    drop(file);
    ensure!(
        fs::read(&first)? == BODY,
        "File contents changed after flushing"
    );
    line("write+read", "ok", "payload survived close and reopen");
    ensure!(
        File::create_new(&first).is_err_and(|err| err.kind() == io::ErrorKind::AlreadyExists),
        "Create-new did not report an existing file"
    );
    line("exclusive create", "ok", "existing file refused");
    let sensitive = !directory
        .name_case()?
        .same_name(OsStr::new("Case.txt"), OsStr::new("case.txt"))?;
    line(
        "case sensitive",
        if sensitive { "ok" } else { "no" },
        "native directory policy",
    );

    let old_name = OsStr::new("Case.txt");
    let new_name = OsStr::new("renamed.txt");
    let observed = directory.inspect_rename(old_name)?;
    File::create_new(&renamed)?.write_all(b"existing target")?;
    let conflict = directory.rename_item_from(directory, old_name, observed, new_name, false);
    ensure!(
        conflict.is_err_and(|err| err.kind() == io::ErrorKind::AlreadyExists)
            && fs::read(&renamed)? == b"existing target"
            && fs::read(&first)? == BODY,
        "Native no-replace rename did not preserve both files"
    );
    line("rename no-replace", "ok", "both files kept");
    let new_name = OsStr::new("moved.txt");
    directory.rename_item_from(directory, old_name, observed, new_name, false)?;
    let renamed = target.join(new_name);
    let stamp = observed.stamp;
    let after = directory.open_entry(new_name)?.stamp()?;
    let stable = stamp.file_id == after.file_id && stamp.volume_guid == after.volume_guid;
    line(
        "identity across rename",
        if stable { "ok" } else { "no" },
        format_args!("before={:?} after={:?}", stamp.file_id, after.file_id),
    );
    ensure!(
        fs::read(&renamed)? == BODY,
        "File contents changed after renaming"
    );

    let hard_link = match fs::hard_link(&renamed, target.join("hardlink.txt")) {
        Ok(()) => {
            ensure!(
                fs::read(target.join("hardlink.txt"))? == BODY,
                "Hard link changed the payload"
            );
            line("hard link", "ok", "linked the probe file");
            true
        }
        Err(error) => {
            line("hard link", "no", error);
            false
        }
    };
    if hard_link {
        match fs::hard_link(&renamed, target.join("hardlink.txt")) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                line("hard link no-replace", "ok", "existing name refused")
            }
            Err(error) => line("hard link no-replace", "no", error),
            Ok(()) => anyhow::bail!("Hard link unexpectedly reused an existing name"),
        }
    }
    Ok(())
}

fn transfer_checks(target: &Path, local: &Path) -> anyhow::Result<()> {
    let source = local.join("source");
    let dest = target.join("transfer");
    fs::create_dir_all(source.join("nested"))?;
    fs::create_dir(&dest)?;
    let payload = vec![7u8; 3 * CHUNK + 17];
    fs::write(source.join("nested/data.bin"), &payload)?;
    fs::write(source.join("top.txt"), BODY)?;
    fs::write(source.join("top.txt:Zone.Identifier"), MARK)
        .context("Writing a mark in local scratch")?;
    let job_dir = local.join("journal");
    let copy = || {
        Job::create(
            &job_dir,
            std::slice::from_ref(&source),
            &dest,
            Transfer::Copy,
            |_| Ok(()),
        )
    };
    let mut interrupted = copy()?;
    let mut ready = false;
    let stopped = interrupted.run(|progress| {
        if matches!(progress, JobProgress::Ready { .. }) {
            ready = true;
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(())
    });
    ensure!(
        ready && stopped.is_err(),
        "Copy did not stop after staging: {stopped:?}"
    );
    let published = dest.join("source");
    ensure!(
        !published.try_exists()?,
        "The staged copy was published before resuming"
    );
    let journal = interrupted.path().to_owned();
    drop(interrupted);

    let outcome = Job::open(&journal)?.run(|_| Ok(()))?;
    ensure!(
        outcome.completed == 1 && outcome.errors.is_empty(),
        "Resuming copy: {:?}",
        outcome.errors
    );
    ensure!(
        fs::read(published.join("nested/data.bin"))? == payload,
        "Copied payload differs"
    );
    ensure!(
        fs::read(published.join("top.txt"))? == BODY,
        "Copied text differs"
    );
    ensure!(
        fs::read_dir(&dest)?.count() == 1,
        "A stage was left after publishing"
    );
    line(
        "copy after reopening journal",
        "ok",
        format_args!(
            "metadata dropped={:?} durability unconfirmed={}",
            outcome.metadata_dropped, outcome.cached_writes
        ),
    );

    let mark_path = published.join("top.txt:Zone.Identifier");
    let mark = match fs::read(&mark_path) {
        Ok(bytes) => {
            ensure!(bytes == MARK, "The mark of the web changed");
            line("mark of the web", "ok", "preserved byte for byte");
            true
        }
        Err(error) => {
            ensure!(
                outcome
                    .metadata_dropped
                    .contains(&"the marks of downloaded files"),
                "The mark was lost without a report: {error}"
            );
            line(
                "mark of the web",
                "no",
                "target did not store it and the copy reported the loss",
            );
            false
        }
    };

    fs::write(source.join("top.txt"), b"different source")?;
    let mut collision = copy()?;
    let outcome = collision.run(|_| Ok(()))?;
    ensure!(
        outcome.completed == 0 && outcome.errors.len() == 1 && outcome.errors[0].conflict,
        "The second copy did not report the existing name: {:?}",
        outcome.errors
    );
    ensure!(
        fs::read(published.join("top.txt"))? == BODY,
        "The existing target was overwritten"
    );
    collision.discard()?;
    line(
        "copy no-replace",
        "ok",
        "different source refused and original bytes retained",
    );

    let returned = local.join("returned");
    fs::create_dir(&returned)?;
    let outcome = Job::create(
        &job_dir,
        std::slice::from_ref(&published),
        &returned,
        Transfer::Move,
        |_| Ok(()),
    )?
    .run(|_| Ok(()))?;
    ensure!(
        outcome.completed == 1 && outcome.errors.is_empty(),
        "Moving back: {:?}",
        outcome.errors
    );
    ensure!(
        fs::read_dir(&dest)?.next().is_none(),
        "The move left source data or staging behind"
    );
    ensure!(
        fs::read(returned.join("source/nested/data.bin"))? == payload,
        "Moved payload differs"
    );
    ensure!(
        fs::read(returned.join("source/top.txt"))? == BODY,
        "Moved text differs"
    );
    if mark {
        ensure!(
            fs::read(returned.join("source/top.txt:Zone.Identifier"))? == MARK,
            "The move lost the mark"
        );
    }
    line(
        "move back",
        "ok",
        "verified local copy and retired the share source",
    );
    Ok(())
}

fn throughput(target: &Path, big: usize, small: usize) -> io::Result<()> {
    let path = target.join("large.bin");
    let bytes = vec![0x5a; CHUNK];
    let start = Instant::now();
    let mut file = BufWriter::new(File::create_new(&path)?);
    for _ in 0..big {
        file.write_all(&bytes)?;
    }
    file.flush()?;
    file.get_ref().sync_all()?;
    drop(file);
    line(
        "big write",
        "ok",
        format_args!("{big} MiB in {:?}", start.elapsed()),
    );
    let start = Instant::now();
    let read = io::copy(&mut File::open(path)?, &mut io::sink())?;
    if read != big as u64 * CHUNK as u64 {
        return Err(io::Error::other(
            "Large read did not return the written length",
        ));
    }
    line(
        "big read",
        "ok",
        format_args!("{read} bytes in {:?} (may be cached)", start.elapsed()),
    );

    let many = target.join("many");
    fs::create_dir(&many)?;
    let start = Instant::now();
    for index in 0..small {
        File::create_new(many.join(format!("{index:05}.bin")))?.write_all(&bytes[..4096])?;
    }
    line(
        "small create",
        "ok",
        format_args!("{small} files in {:?}", start.elapsed()),
    );
    let start = Instant::now();
    let listed =
        fs::read_dir(&many)?.try_fold(0, |count, entry| entry?.metadata().map(|_| count + 1))?;
    if listed != small {
        return Err(io::Error::other(
            "Small-file listing did not return the written count",
        ));
    }
    line(
        "small list+stat",
        "ok",
        format_args!("{listed} files in {:?}", start.elapsed()),
    );
    Ok(())
}

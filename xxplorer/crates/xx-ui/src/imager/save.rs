//! Create Image… (IMG-I5): everything on a drive saved to a file, as a job on its own card.
//! The drive is only read ([`xx_sys::imager::save`]).

use std::ffi::OsStr;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use xx_core::format_size;
use xx_image::Phase;
use xx_image::engine::Error;
use xx_image::targets::Target;
use xx_ops::JobControl;
use xx_sys::imager::Failed;

use super::meter::Meter;
use super::run::{image_name, progress_text};

/// A drive to save, and the new file.
pub(crate) struct SaveRequest {
    pub drive: Target,
    pub output: PathBuf,
}

/// The drive that the volume `block` is on, if it can be saved. Reads the disks.
pub(crate) fn drive_of(block: &str) -> Result<Target, String> {
    let snapshot = xx_sys::imager::read_snapshot()?;
    let (targets, refused) = xx_sys::imager::drives_for(&snapshot, None);
    let whole = whole_disk(&snapshot, &xx_sys::imager::block_name(block))
        .ok_or("The drive is no longer there.")?;
    match targets.into_iter().find(|t| t.block.object == whole.object) {
        Some(target) => Ok(target),
        None => Err(
            match refused.iter().find(|(device, _)| *device == whole.device) {
                Some((_, why)) => format!("The drive can't be saved: {why}."),
                None => "The drive can't be saved.".into(),
            },
        ),
    }
}

fn whole_disk<'a>(
    snapshot: &'a xx_image::Snapshot,
    block: &str,
) -> Option<&'a xx_image::targets::Block> {
    let mut at = snapshot.blocks.iter().find(|b| b.object == block)?;
    // As deep as a volume in a container in a partition; a loop in bad data ends too.
    for _ in 0..8 {
        let Some(up) = at.partition_of.as_ref().or(at.crypto_backing.as_ref()) else {
            break;
        };
        at = snapshot.blocks.iter().find(|b| &b.object == up)?;
    }
    Some(at)
}

/// What the image of a drive called `name` is called at first.
pub(crate) fn suggested(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| if c == '/' || c.is_control() { '-' } else { c })
        .collect();
    match name.trim().trim_start_matches('.') {
        "" => "Drive.img".into(),
        name => format!("{name}.img"),
    }
}

fn failure(failed: Failed) -> anyhow::Error {
    match failed {
        Failed::Untouched(why) => anyhow::anyhow!("{why}"),
        Failed::Write(Error::Cancelled { .. }) => anyhow::anyhow!("Cancelled. No image was made."),
        Failed::Write(Error::Image { offset, error }) => anyhow::anyhow!(
            "The drive couldn't be read at {}, so no image was made: {error}",
            format_size(offset)
        ),
        Failed::Write(Error::TooLarge { .. }) => {
            anyhow::anyhow!("The disk is full, so no image was made.")
        }
        Failed::Write(error) => anyhow::anyhow!("The image couldn't be written: {error}"),
    }
}

/// Save the drive on this thread. Until it is whole the image is in a hidden folder beside its
/// place, which goes with it if this fails. It never replaces a file.
pub(crate) fn run(
    request: SaveRequest,
    control: &JobControl,
    card: impl Fn(String, Option<f32>) + Sync,
) -> anyhow::Result<()> {
    let name = request.drive.name();
    let (Some(folder), Some(output)) = (request.output.parent(), request.output.file_name()) else {
        anyhow::bail!("Choose where to save the image.");
    };
    let exists = || anyhow::anyhow!("“{}” already exists.", image_name(&request.output));
    if std::fs::symlink_metadata(&request.output).is_ok() {
        return Err(exists());
    }
    card(format!("Opening {name}"), None);
    let job = xx_sys::imager::Save {
        drive: request.drive.identity(),
        folder: folder.to_owned(),
        tests_in: xx_sys::imager::allowed_loop_folder(),
    };
    save_and_publish(folder, output, |file| {
        let cancel = AtomicBool::new(control.is_cancelled());
        let state = std::sync::Mutex::new((Meter::default(), None::<Instant>));
        xx_sys::imager::save(&job, file, &cancel, &|progress| {
            // Pausing holds the reading here, between two blocks.
            if control.check().is_err() {
                cancel.store(true, Ordering::Relaxed);
                return;
            }
            let now = Instant::now();
            let Ok(mut state) = state.lock() else { return };
            let (meter, last) = &mut *state;
            meter.record(now, progress.done);
            let syncing = progress.phase == Phase::Syncing;
            let soon =
                |last: Instant| now.duration_since(last) < Duration::from_millis(100) && !syncing;
            if last.is_some_and(soon) {
                return;
            }
            *last = Some(now);
            let what = if syncing { "Finishing" } else { "Saving" };
            let size = request.drive.block.size.max(1);
            card(
                format!("{what} {name} · {}", progress_text(&progress, meter, now)),
                Some((progress.done as f32 / size as f32).min(1.)),
            );
        })
        .map(|_| ())
        .map_err(failure)
    })
    .map_err(|error| match error.downcast_ref::<std::io::Error>() {
        Some(io) if io.kind() == std::io::ErrorKind::AlreadyExists => exists(),
        _ => error,
    })?;
    card(
        format!("{} has everything on {name}", image_name(&request.output)),
        Some(1.),
    );
    Ok(())
}

/// Have `save` fill a file in a stage in `folder`, then give it its name.
fn save_and_publish(
    folder: &Path,
    output: &OsStr,
    save: impl FnOnce(File) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    const STAGED: &str = "drive.img";
    let stage = tempfile::Builder::new()
        .prefix(".xxpart-")
        .tempdir_in(folder)?;
    let file = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(stage.path().join(STAGED))?;
    save(file)?;
    #[cfg(unix)]
    {
        let directory = File::open(folder)?;
        xx_ops::publish_complete(
            &File::open(stage.path())?,
            OsStr::new(STAGED),
            &directory,
            output,
        )?;
        let _ = directory.sync_all();
    }
    #[cfg(windows)]
    tempfile::TempPath::try_from_path(stage.path().join(STAGED))?
        .persist_noclobber(folder.join(output))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn an_image_gets_its_name_only_when_it_is_whole() {
        let dir = tempfile::tempdir().unwrap();
        let output = OsStr::new("Photos.img");
        let names = || -> Vec<_> {
            (std::fs::read_dir(dir.path()).unwrap())
                .map(|e| e.unwrap().file_name())
                .collect()
        };
        let failed = save_and_publish(dir.path(), output, |mut file| {
            file.write_all(b"half")?;
            anyhow::bail!("the drive was pulled")
        });
        assert!(failed.is_err());
        assert!(names().is_empty(), "{:?}", names());

        let full = |mut file: File| Ok(file.write_all(b"whole")?);
        save_and_publish(dir.path(), output, full).unwrap();
        assert_eq!(names(), [output]);
        assert_eq!(std::fs::read(dir.path().join(output)).unwrap(), b"whole");

        // A file that came there meanwhile stays.
        let again = save_and_publish(dir.path(), output, |mut file| Ok(file.write_all(b"new")?));
        let again = again.unwrap_err();
        #[cfg(unix)]
        let kind = again.downcast_ref::<std::io::Error>().map(|e| e.kind());
        #[cfg(windows)]
        let kind = again
            .downcast_ref::<tempfile::PathPersistError>()
            .map(|e| e.error.kind());
        assert_eq!(kind, Some(std::io::ErrorKind::AlreadyExists));
        assert_eq!(std::fs::read(dir.path().join(output)).unwrap(), b"whole");
        assert_eq!(names(), [output]);
    }

    #[test]
    fn a_volume_leads_to_its_whole_disk() {
        use xx_image::targets::Block;
        let block = |object: &str, partition: Option<&str>, container: Option<&str>| Block {
            object: object.into(),
            partition_of: partition.map(Into::into),
            crypto_backing: container.map(Into::into),
            ..Default::default()
        };
        let snapshot = xx_image::Snapshot {
            blocks: vec![
                block("disk4", None, None),
                block("disk4s2", Some("disk4"), None),
                block("disk5s1", None, Some("disk4s2")),
                block("round", Some("round"), None),
            ],
            ..Default::default()
        };
        let whole = |object| whole_disk(&snapshot, object).map(|b| b.object.as_str());
        assert_eq!(whole("disk5s1"), Some("disk4"));
        assert_eq!(whole("disk4"), Some("disk4"));
        assert_eq!(whole("disk9"), None);
        assert_eq!(whole("round"), Some("round"), "it ends");
    }

    #[test]
    fn a_drives_name_becomes_a_file_name() {
        assert_eq!(suggested("Photos"), "Photos.img");
        assert_eq!(suggested("../a/b\n"), "-a-b-.img");
        assert_eq!(suggested(" "), "Drive.img");
    }
}

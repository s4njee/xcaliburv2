//! The Disk Imager's side of the system (plan-imager.md §4, §6; MAC-D6): the drives an image
//! may go to, judged by `xx_image::targets` from the snapshot Format uses, and one confirmed
//! write from the last checks to the read back.
//!
//! On a Mac the raw device (`/dev/rdiskN`) is written ([`mac`]). Rights: a device the user owns
//! (a disk image they attached) is opened directly. Any other goes through
//! `/usr/libexec/authopen -stdoutpipe`, which asks for an administrator in the system's own
//! dialog and hands back the open descriptor over a socket; no root helper, and the password
//! never passes through here. That path couldn't be tried over ssh (spike notes in
//! `spikes/mac-imager/RESULTS.md`). On Linux udisks2 opens it ([`linux`]).
//! On Windows the app itself does, started once more as an administrator ([`windows`]).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use xx_image::targets::{self, Block, Changed, Drive, Identity, Snapshot, Target};

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod mac;
#[cfg(windows)]
pub mod windows;

/// Whether images can be written here. The app offers nothing where they can't. On Linux
/// and Windows it is off until someone has run it on a real desktop: `XXPLORER_IMAGER=1`, or the
/// test folder, turns it on.
pub fn available() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    cfg!(target_os = "macos")
        || *ON.get_or_init(|| {
            std::env::var_os("XXPLORER_IMAGER").is_some_and(|v| v == "1")
                || allowed_loop_folder().is_some()
        })
}

/// Open the drive's device for writing and reading back, unmounted, with the size every write
/// must be a multiple of.
#[cfg(target_os = "macos")]
fn open(_: &Snapshot, target: &Target) -> Result<(mac::RawDisk, usize), String> {
    with_block_size(mac::open(&target.block.device))
}

#[cfg(target_os = "macos")]
fn with_block_size(opened: std::io::Result<mac::RawDisk>) -> Result<(mac::RawDisk, usize), String> {
    let disk = opened.map_err(|e| match e.kind() {
        std::io::ErrorKind::PermissionDenied => "macOS didn't give access to the drive.".into(),
        _ => e.to_string(),
    })?;
    let align = disk.block_size();
    Ok((disk, align))
}

#[cfg(target_os = "linux")]
fn open(snapshot: &Snapshot, target: &Target) -> Result<(linux::BlockDisk, usize), String> {
    let disk = crate::udisks::UDisks::system()
        .map_err(|e| e.to_string())?
        .open_for_writing(snapshot, target)?;
    let align = disk.block_size();
    Ok((disk, align))
}

#[cfg(windows)]
fn open(_: &Snapshot, target: &Target) -> Result<(windows::BlockDisk, usize), String> {
    windows::open(target, true)
}

#[cfg(windows)]
fn open_for_reading(_: &Snapshot, target: &Target) -> Result<(windows::BlockDisk, usize), String> {
    windows::open(target, false)
}

/// Once the device is closed: have the system see what is on it now.
fn rescan(_target: &Target) {
    // On Windows the disk does it when it is let go.
    // macOS looks by itself when the raw device closes.
    #[cfg(target_os = "linux")]
    if let Err(e) = crate::udisks::UDisks::system().and_then(|u| u.rescan(&_target.block.object)) {
        tracing::warn!("imager: couldn't rescan the drive: {e}");
    }
}

/// The imager's view of the disks, from Format's: whole disks, their partitions, and APFS
/// volumes as cleartext on the partition that holds their container (so their mounts count).
pub fn snapshot(disks: &crate::format::Snapshot) -> Snapshot {
    Snapshot {
        drives: disks
            .drives
            .iter()
            .map(|d| Drive {
                object: d.object.clone(),
                vendor: d.vendor.clone(),
                model: d.model.clone(),
                serial: d.serial.clone(),
                wwn: d.wwn.clone(),
                size: d.size,
                removable: d.removable,
                media_removable: d.media_removable,
                bus: d.bus.clone(),
            })
            .collect(),
        blocks: disks
            .blocks
            .iter()
            .map(|b| Block {
                object: b.object.clone(),
                device: b.device.clone(),
                number: 0,
                drive: b.drive.clone(),
                partition_of: b.partition_of.clone(),
                crypto_backing: b.crypto_backing.clone(),
                size: b.size,
                label: b.label.clone(),
                fs_type: b.fs_type.clone(),
                mount_points: b.mount_points.clone(),
                swap_active: b.swap_active,
                hint_system: b.hint_system,
                loop_file: b.loop_file.clone(),
                time_machine: b.time_machine,
            })
            .collect(),
    }
}

/// Every disk, read now.
#[cfg(windows)]
pub fn read_snapshot() -> Result<Snapshot, String> {
    windows::read_snapshot().map_err(|e| e.to_string())
}

/// Every disk, read now.
#[cfg(unix)]
pub fn read_snapshot() -> Result<Snapshot, String> {
    #[cfg(target_os = "macos")]
    let disks = crate::diskutil::read_snapshot()?;
    #[cfg(target_os = "linux")]
    let disks = crate::udisks::UDisks::system()
        .map_err(|e| e.to_string())?
        .format_snapshot()
        .map_err(|e| e.to_string())?;
    Ok(snapshot(&disks))
}

/// What a [`Snapshot`] calls the drive that the sidebar calls `block`. Only Windows has two names.
pub fn block_name(block: &str) -> String {
    #[cfg(windows)]
    if let Some(whole) = windows::whole_disk(block) {
        return whole;
    }
    block.to_owned()
}

/// The one folder whose disk images count as drives (`XXPLORER_IMAGER_ALLOW_LOOP`), for tests;
/// never set in normal use.
pub fn allowed_loop_folder() -> Option<PathBuf> {
    static FOLDER: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    FOLDER
        .get_or_init(|| {
            let folder = PathBuf::from(std::env::var_os("XXPLORER_IMAGER_ALLOW_LOOP")?);
            tracing::warn!("disk images in the test folder can be written to");
            folder.is_absolute().then_some(folder)
        })
        .clone()
}

/// The drive that `path` is on, also when a link or a drive letter of `subst` leads there.
fn holding(snapshot: &Snapshot, path: &std::path::Path) -> Option<String> {
    let real = xx_core::paths::canonicalize(path);
    targets::holding(snapshot, real.as_deref().unwrap_or(path))
}

/// The drives `image` may go to: every rule of plan-imager.md §4.1.
pub fn drives_for(
    snapshot: &Snapshot,
    image: Option<&xx_image::Image>,
) -> (Vec<Target>, Vec<(PathBuf, targets::Refusal)>) {
    let on = image.and_then(|i| holding(snapshot, &i.path));
    targets::sort(
        snapshot,
        on.as_deref(),
        image.and_then(|i| i.size),
        allowed_loop_folder().as_deref(),
    )
}

/// [`list`] for the disks as they are now, and for an image file if one is named.
pub fn list_targets(image: Option<&std::path::Path>) -> Result<Vec<String>, String> {
    let image = image
        .map(|path| xx_image::inspect(path).map_err(|e| format!("{}: {e}", path.display())))
        .transpose()?;
    Ok(list(&read_snapshot()?, image.as_ref()))
}

/// Every whole disk, whether an image may go to it and if not why: a line each
/// (`xximg --list-targets`). Only reads.
fn list(snapshot: &Snapshot, image: Option<&xx_image::Image>) -> Vec<String> {
    let (targets, refused) = drives_for(snapshot, image);
    let line = |device: &std::path::Path, verdict: String| {
        let block = snapshot.blocks.iter().find(|b| b.device == device);
        let drive = block
            .and_then(|b| b.drive.as_ref())
            .and_then(|object| snapshot.drives.iter().find(|d| &d.object == object));
        let name = drive.map_or(String::new(), |d| format!("{} {}", d.vendor, d.model));
        // Drives pad their names, and a hostile one could hold anything.
        let name: String = name.chars().filter(|c| !c.is_control()).collect();
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        let size = xx_core::format_size(block.map_or(0, |b| b.size));
        let name = if name.is_empty() { "Unnamed" } else { &name };
        format!("{}\t{size}\t{name}\t{verdict}", device.display())
    };
    let good = (targets.iter()).map(|t| line(&t.block.device, "can be written to".into()));
    let bad = (refused.iter()).map(|(device, why)| line(device, format!("not offered: {why}")));
    let mut lines: Vec<_> = good.chain(bad).collect();
    lines.sort();
    lines
}

/// One image to write to one drive, as the user confirmed them.
pub struct Job {
    pub image: xx_image::Image,
    pub drive: Identity,
    pub verify: bool,
}

/// How a write ended early.
#[derive(Debug)]
pub enum Failed {
    /// Before the first byte: the drive is as it was.
    Untouched(String),
    Write(xx_image::engine::Error),
}

/// Check, open, write, sync and read back (§4.4, §5). The drive is checked against a fresh
/// snapshot before it is unmounted, and once more while it is held open and before the first
/// byte, so a stick swapped during the password prompt is caught.
pub fn flash(
    job: &Job,
    cancel: &AtomicBool,
    progress: &(dyn Fn(xx_image::Progress) + Sync),
) -> Result<xx_image::Report, Failed> {
    let image = xx_image::inspect(&job.image.path).map_err(|e| Failed::Untouched(e.to_string()))?;
    if image != job.image {
        return Err(Failed::Untouched(
            "The image changed since you chose it. Choose it again.".into(),
        ));
    }
    let check = || -> Result<(Snapshot, Target), Failed> {
        let snapshot = read_snapshot().map_err(Failed::Untouched)?;
        let on = holding(&snapshot, &image.path);
        let target = targets::recheck(
            &job.drive,
            &snapshot,
            on.as_deref(),
            image.size,
            allowed_loop_folder().as_deref(),
        )
        .map_err(|why| {
            Failed::Untouched(match why {
                Changed::Gone => {
                    "The drive is no longer there, or another one took its place.".into()
                }
                Changed::Refused(why) => format!("The drive can't be written to now: {why}."),
            })
        })?;
        Ok((snapshot, target))
    };
    let (snapshot, target) = check()?;
    let (mut disk, align) = open(&snapshot, &target).map_err(Failed::Untouched)?;
    if check()?.1.block.device != target.block.device {
        return Err(Failed::Untouched(
            "The drive changed while it was opened.".into(),
        ));
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(Failed::Write(xx_image::engine::Error::Cancelled {
            written: 0,
        }));
    }
    let options = xx_image::Options {
        align,
        verify: job.verify,
        ..Default::default()
    };
    tracing::info!(device = %target.block.device.display(), "imager: writing");
    let result = xx_image::write(&image, &mut disk, &options, cancel, progress);
    tracing::info!(ok = result.is_ok(), "imager: finished");
    drop(disk);
    rescan(&target);
    result.map_err(Failed::Write)
}

/// A drive to save as an image (IMG-I5).
pub struct Save {
    pub drive: Identity,
    /// Where the image is going, which can't be on the drive.
    pub folder: PathBuf,
    /// [`allowed_loop_folder`], outside tests.
    pub tests_in: Option<PathBuf>,
}

/// Read a whole drive into `file`, new and empty. The drive is only opened for reading. It is
/// unmounted meanwhile, so that it doesn't change halfway, and mounted again at the end.
/// [`Failed::Untouched`] here means that nothing was read.
pub fn save(
    job: &Save,
    file: std::fs::File,
    cancel: &AtomicBool,
    progress: &(dyn Fn(xx_image::Progress) + Sync),
) -> Result<xx_image::Report, Failed> {
    let check = || -> Result<(Snapshot, Target), Failed> {
        let snapshot = read_snapshot().map_err(Failed::Untouched)?;
        let on = holding(&snapshot, &job.folder);
        let target = targets::recheck(
            &job.drive,
            &snapshot,
            on.as_deref(),
            None,
            job.tests_in.as_deref(),
        )
        .map_err(|why| {
            Failed::Untouched(match why {
                Changed::Gone => {
                    "The drive is no longer there, or another one took its place.".into()
                }
                Changed::Refused(targets::Refusal::HoldsImage) => {
                    "An image of a drive can't be saved on that drive.".into()
                }
                Changed::Refused(why) => format!("The drive can't be saved: {why}."),
            })
        })?;
        Ok((snapshot, target))
    };
    let (snapshot, target) = check()?;
    let size = target.block.size;
    // Holes may save some of it, but nobody can tell before the drive is read.
    if let Ok((free, _)) = xx_core::fs::free_space(&job.folder)
        && free < size
    {
        return Err(Failed::Untouched(format!(
            "The image needs {}, and {} is free there.",
            xx_core::format_size(size),
            xx_core::format_size(free)
        )));
    }
    tracing::info!(device = %target.block.device.display(), "imager: saving");
    let result = open_for_reading(&snapshot, &target)
        .map_err(Failed::Untouched)
        .and_then(|(disk, align)| {
            if check()?.1.block.device != target.block.device {
                return Err(Failed::Untouched(
                    "The drive changed while it was opened.".into(),
                ));
            }
            xx_image::save(disk, size, file, align, cancel, progress).map_err(Failed::Write)
        });
    tracing::info!(ok = result.is_ok(), "imager: finished");
    if target.mounted() {
        mount_again(&snapshot, &target);
    }
    result
}

#[cfg(target_os = "macos")]
fn open_for_reading(_: &Snapshot, target: &Target) -> Result<(mac::RawDisk, usize), String> {
    with_block_size(mac::open_for_reading(&target.block.device))
}

#[cfg(target_os = "linux")]
fn open_for_reading(
    snapshot: &Snapshot,
    target: &Target,
) -> Result<(linux::BlockDisk, usize), String> {
    let disk = crate::udisks::UDisks::system()
        .map_err(|e| e.to_string())?
        .open_for_reading(snapshot, target)?;
    let align = disk.block_size();
    Ok((disk, align))
}

fn mount_again(_snapshot: &Snapshot, target: &Target) {
    // Windows does it by itself, once somebody looks at the drive.
    #[cfg(windows)]
    let _ = target;
    #[cfg(target_os = "macos")]
    if let Err(e) = mac::mount_again(&target.block.device) {
        tracing::info!("the drive isn't mounted again: {e}");
    }
    #[cfg(target_os = "linux")]
    match crate::udisks::UDisks::system() {
        Ok(udisks) => udisks.mount_again(_snapshot, target),
        Err(e) => tracing::info!("the drive isn't mounted again: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_disk_is_listed_with_the_reason_it_is_not_offered() {
        let drive = |name: &str, model: &str, bus: &str| Drive {
            object: name.into(),
            vendor: "Acme  ".into(),
            model: model.into(),
            serial: name.into(),
            size: 32_000_000_000,
            removable: bus == "usb",
            bus: bus.into(),
            ..Default::default()
        };
        let block = |name: &str| Block {
            object: name.into(),
            device: format!("/dev/{name}").into(),
            drive: Some(name.into()),
            size: 32_000_000_000,
            ..Default::default()
        };
        let snapshot = Snapshot {
            drives: vec![
                drive("sda", "Disk", "sata"),
                // A name from the stick itself: it can't add a line or a column.
                drive("sdb", "Ultra\n\t\u{1b}[2K Fit", "usb"),
            ],
            blocks: vec![block("sdb"), block("sda")],
        };
        let lines = list(&snapshot, None);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(
            lines[0].starts_with("/dev/sda\t") && lines[0].contains("\tAcme Disk\tnot offered: "),
            "{lines:?}"
        );
        let size = xx_core::format_size(32_000_000_000);
        assert_eq!(
            lines[1],
            format!("/dev/sdb\t{size}\tAcme Ultra[2K Fit\tcan be written to")
        );
    }
}

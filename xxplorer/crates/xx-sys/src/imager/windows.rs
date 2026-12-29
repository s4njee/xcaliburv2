//! Windows' whole disks for the Disk Imager (WIN-I00).
//!
//! Only an administrator may open a disk. The app doesn't become one: it starts itself once more
//! as one ([`HOLD`]), for which Windows asks the user, and that process checks the drive by the
//! same rules, locks it, hands it over and ends. Nothing is written with those rights.

use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use xx_image::targets::{self, Block, Drive, Identity, Snapshot, Target};
use xx_winapi::elevated::{self, Asked};
use xx_winapi::raw_disk::{self, Disk, Held, Member, Part};

/// The first argument of the process that holds a drive. The name of a pipe follows.
pub const HOLD: &str = "--hold-drive";

const WHOLE: &str = r"\\.\PhysicalDrive";

/// Windows' name for a disk, to open it by.
fn device(disk: &Disk) -> String {
    format!("{WHOLE}{}", disk.number)
}

/// The number in what [`device`] made.
pub(crate) fn number_of(block: &str) -> Option<u32> {
    block.strip_prefix(WHOLE)?.parse().ok()
}

/// The whole disk behind a drive of the sidebar: `E:`, or one that has no letter.
pub(super) fn whole_disk(block: &str) -> Option<String> {
    let number = match block.strip_prefix(crate::drives::NO_LETTER) {
        Some(usb) => xx_winapi::eject::disk_of_usb(usb)?,
        None if block.len() == 2 && block.ends_with(':') => {
            xx_winapi::eject::disk_with(block.chars().next()?).ok()?
        }
        None => return None,
    };
    Some(format!("{WHOLE}{number}"))
}

fn part_block(disk: &Disk, part: &Part, page_files: &[PathBuf]) -> Block {
    let device = format!("{}, partition {}", device(disk), part.number);
    Block {
        object: format!("{device} at {}", part.offset),
        device: device.into(),
        partition_of: Some(self::device(disk)),
        size: part.size,
        label: part.label.clone(),
        fs_type: match part.member {
            Some(Member::Spaces) => "storage_spaces".into(),
            Some(Member::Dynamic) => "dynamic_disk".into(),
            None => part.filesystem.clone(),
        },
        mount_points: part.mounts.clone(),
        swap_active: (part.mounts.iter())
            .any(|mount| page_files.iter().any(|file| file.starts_with(mount))),
        hint_system: part.system,
        ..Block::default()
    }
}

/// The imager's view of Windows' disks.
fn snapshot(disks: &[Disk], page_files: &[PathBuf]) -> Snapshot {
    let mut snapshot = Snapshot::default();
    for disk in disks {
        let bus = match disk.bus {
            raw_disk::USB => "usb",
            raw_disk::SD => "sdio",
            raw_disk::MMC => "mmc",
            _ => "other",
        };
        snapshot.drives.push(Drive {
            object: disk.path.clone(),
            vendor: disk.maker.clone(),
            model: disk.model.clone(),
            serial: disk.serial.clone(),
            wwn: disk.unique.clone(),
            size: disk.size,
            bus: bus.into(),
            ..Drive::default()
        });
        snapshot.blocks.push(Block {
            object: device(disk),
            device: device(disk).into(),
            number: disk.number.into(),
            drive: Some(disk.path.clone()),
            size: disk.size,
            hint_system: disk.system,
            loop_file: disk.image.clone(),
            ..Block::default()
        });
        let parts = disk.parts.iter();
        (snapshot.blocks).extend(parts.map(|part| part_block(disk, part, page_files)));
    }
    snapshot
}

pub fn read_snapshot() -> io::Result<Snapshot> {
    Ok(snapshot(&raw_disk::disks()?, &raw_disk::page_files()?))
}

/// A drive for `xx_image`. Windows looks at what is on it when this is dropped.
pub struct BlockDisk(Option<Held>);

impl BlockDisk {
    fn held(&mut self) -> io::Result<&mut Held> {
        self.0.as_mut().ok_or(io::ErrorKind::NotConnected.into())
    }
}

impl From<Held> for BlockDisk {
    fn from(held: Held) -> Self {
        Self(Some(held))
    }
}

impl Drop for BlockDisk {
    fn drop(&mut self) {
        if let Some(Err(error)) = self.0.take().map(Held::release) {
            tracing::warn!("imager: Windows didn't look at the drive again: {error}");
        }
    }
}

impl io::Read for BlockDisk {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.held()?.read(buf)
    }
}

impl io::Write for BlockDisk {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.held()?.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.held()?.flush()
    }
}

impl io::Seek for BlockDisk {
    fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
        self.held()?.seek(to)
    }
}

impl xx_image::Device for BlockDisk {
    fn sync(&mut self) -> io::Result<()> {
        io::Write::flush(self)
    }
}

/// What the app asks of the process that holds the drive.
#[derive(Debug, Deserialize, Serialize)]
struct Question {
    drive: String,
    serial: String,
    wwn: String,
    size: u64,
    write: bool,
}

/// The handles that the app has now, or why it has none.
type Answer = Result<Vec<u64>, String>;

fn number(target: &Target) -> io::Result<u32> {
    u32::try_from(target.block.number).map_err(io::Error::other)
}

/// Lock all that is on the drive, and open it.
fn hold(target: &Target, write: bool) -> io::Result<Held> {
    let number = number(target)?;
    let disks = raw_disk::disks()?;
    let same = |disk: &&Disk| disk.number == number && disk.path == target.drive.object;
    let image = |disk: &&Disk| disk.number == number && disk.image == target.block.loop_file;
    let disk = match &target.block.loop_file {
        None => disks.iter().find(same),
        Some(_) => disks.iter().find(image),
    };
    let disk = disk.ok_or_else(|| io::Error::other("The drive is no longer there."))?;
    let volumes: Vec<String> = (disk.parts.iter())
        .filter_map(|part| part.volume.clone())
        .collect();
    raw_disk::hold(number, &volumes, write)
}

/// The drive, held for this process: by itself if it may, or else with an administrator's help.
pub fn open(target: &Target, write: bool) -> Result<(BlockDisk, usize), String> {
    let held = match hold(target, write) {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            let program = std::env::current_exe().map_err(|e| e.to_string())?;
            hold_through(&program, target, write)
        }
        held => held.map_err(|e| e.to_string()),
    }?;
    let size = held.block_size().map_err(|e| e.to_string())?;
    Ok((held.into(), size))
}

/// [`open`] through `program`, which answers to [`HOLD`] with [`answer`].
pub fn hold_through(
    program: &std::path::Path,
    target: &Target,
    write: bool,
) -> Result<Held, String> {
    let Identity {
        drive,
        serial,
        wwn,
        size,
    } = target.identity();
    let question = Question {
        drive,
        serial,
        wwn,
        size,
        write,
    };
    let question = serde_json::to_vec(&question).map_err(|e| e.to_string())?;
    let answer = elevated::ask(program, HOLD, &question).map_err(|e| match e.kind() {
        io::ErrorKind::PermissionDenied => "Windows didn't give access to the drive.".into(),
        _ => format!("Couldn't open the drive as an administrator: {e}"),
    })?;
    let answer: Answer = serde_json::from_slice(&answer).map_err(|e| e.to_string())?;
    // SAFETY: from the process that was just started, which makes these handles here for this call.
    let held = unsafe { Held::taken(&answer?) }.map_err(|e| e.to_string())?;
    if held.number().ok() != number(target).ok() {
        return Err("Another drive was opened.".into());
    }
    Ok(held)
}

/// The process that [`HOLD`] starts, as an administrator. It decides for itself whether the drive
/// may be written: the one that asks could be any program.
pub fn answer(pipe: &str) -> io::Result<()> {
    let asked = Asked::new(pipe)?;
    let question: Question = serde_json::from_slice(&asked.question)?;
    let answer = held_for(&question, asked.process);
    asked.answer(&serde_json::to_vec(&answer)?)
}

fn held_for(question: &Question, process: u32) -> Answer {
    let identity = Identity {
        drive: question.drive.clone(),
        serial: question.serial.clone(),
        wwn: question.wwn.clone(),
        size: question.size,
    };
    let snapshot = read_snapshot().map_err(|e| e.to_string())?;
    let loops = super::allowed_loop_folder();
    let target =
        targets::recheck(&identity, &snapshot, None, None, loops.as_deref()).map_err(|why| {
            match why {
                targets::Changed::Gone => {
                    "The drive is no longer there, or another one took its place.".to_owned()
                }
                targets::Changed::Refused(why) => format!("The drive can't be opened: {why}."),
            }
        })?;
    let held = hold(&target, question.write).map_err(|e| e.to_string())?;
    held.hand_over(process).map_err(|e| e.to_string())
}

/// Changes when a disk comes, goes or gets another size, without asking for all about it.
pub fn fingerprint() -> Vec<String> {
    xx_winapi::eject::disks()
}

#[cfg(test)]
mod tests {
    use super::*;
    use xx_image::Refusal;

    fn disk(number: u32, bus: i32) -> Disk {
        Disk {
            number,
            path: format!("disk {number}"),
            model: "Fit".into(),
            size: 32_000_000_000,
            bus,
            ..Disk::default()
        }
    }

    fn part(mount: &str) -> Part {
        Part {
            number: 1,
            offset: 1 << 20,
            mounts: vec![mount.into()],
            ..Part::default()
        }
    }

    #[test]
    fn only_a_stick_that_windows_does_not_need_is_offered() {
        let verdict = |disk: Disk, page_files: &[PathBuf]| {
            let snapshot = snapshot(&[disk], page_files);
            let (mut targets, mut refused) = targets::sort(&snapshot, None, None, None);
            match targets.pop() {
                Some(target) => Ok(target),
                None => Err(refused.remove(0).1),
            }
        };
        let stick = || Disk {
            parts: vec![part(r"E:\")],
            ..disk(1, raw_disk::USB)
        };
        let target = verdict(stick(), &[PathBuf::from(r"C:\pagefile.sys")]).unwrap();
        assert_eq!((target.block.number, target.mounted()), (1, true));
        // SATA or NVMe.
        assert_eq!(verdict(disk(0, 11), &[]), Err(Refusal::NotRemovable));
        let mut image = disk(2, raw_disk::IMAGE);
        image.image = Some(r"C:\a.vhdx".into());
        assert_eq!(verdict(image, &[]), Err(Refusal::Loop));

        let mut to_go = stick();
        to_go.system = true;
        assert!(matches!(verdict(to_go, &[]), Err(Refusal::System(_))));
        let mut starts = stick();
        starts.parts[0].system = true;
        assert!(matches!(verdict(starts, &[]), Err(Refusal::System(_))));
        assert_eq!(
            verdict(stick(), &[PathBuf::from(r"E:\pagefile.sys")]),
            Err(Refusal::System("swap".into()))
        );
        for member in [Member::Spaces, Member::Dynamic] {
            let mut piece = stick();
            piece.parts[0].member = Some(member);
            assert!(matches!(verdict(piece, &[]), Err(Refusal::Volume(_))));
        }
        let mut empty = stick();
        empty.size = 0;
        assert_eq!(verdict(empty, &[]), Err(Refusal::NoMedia));
    }
}

//! A whole drive opened for writing through udisks2 (plan-imager.md §4.4, §6). polkit asks for
//! the administrator's password in the desktop's own dialog; it never passes through here.

use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;

use rustix::fs::OFlags;
use xx_image::targets::{Block, Snapshot, Target};
use zbus::zvariant::Value;

use crate::udisks::{BUS, UDisks, busy_processes, is_busy};

const BLOCK: &str = "org.freedesktop.UDisks2.Block";
/// Buffered writes reach the drive this often, so that progress stays honest (§5.2).
const SYNC_EVERY: u64 = 64 << 20;
/// Something often looks at a volume for a moment right after it is mounted.
const UNMOUNT_TRIES: u32 = 6;

/// A drive's block device for `xx_image::write`, opened with `O_EXCL`, and with `O_DIRECT`
/// where the drive takes it.
#[derive(Debug)]
pub struct BlockDisk {
    file: File,
    direct: bool,
    unsynced: u64,
}

impl BlockDisk {
    pub fn new(file: File, direct: bool) -> Self {
        Self {
            file,
            direct,
            unsynced: 0,
        }
    }

    /// The size every write must be a multiple of; 4096 when the device doesn't say.
    pub fn block_size(&self) -> usize {
        match rustix::fs::ioctl_blksszget(&self.file) {
            Ok(size) if size.is_power_of_two() && size >= 512 => size as usize,
            _ => 4096,
        }
    }
}

impl io::Read for BlockDisk {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read(buf)
    }
}

impl io::Write for BlockDisk {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.file.write(buf)?;
        if !self.direct {
            self.unsynced += n as u64;
            if self.unsynced >= SYNC_EVERY {
                self.file.sync_data()?;
                self.unsynced = 0;
            }
        }
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl io::Seek for BlockDisk {
    fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
        self.file.seek(pos)
    }
}

impl xx_image::Device for BlockDisk {
    fn sync(&mut self) -> io::Result<()> {
        self.file.sync_all()?;
        self.unsynced = 0;
        if !self.direct {
            // Drop what is cached, so that the read back comes from the drive.
            rustix::fs::fadvise(&self.file, 0, None, rustix::fs::Advice::DontNeed)?;
        }
        Ok(())
    }
}

fn no_options() -> HashMap<&'static str, Value<'static>> {
    HashMap::new()
}

fn said(e: &zbus::Error) -> String {
    match e {
        zbus::Error::MethodError(_, Some(detail), _) => detail.clone(),
        other => other.to_string(),
    }
}

fn not_authorized(e: &zbus::Error) -> bool {
    matches!(e, zbus::Error::MethodError(name, _, _) if name.as_str().contains(".NotAuthorized"))
}

/// The target's whole disk, its partitions, and what is unlocked on them.
fn on_disk<'a>(snapshot: &'a Snapshot, target: &Target) -> Vec<&'a Block> {
    let mut found: Vec<&Block> = (snapshot.blocks.iter())
        .filter(|b| b.object == target.block.object)
        .chain(
            (snapshot.blocks.iter())
                .filter(|b| b.partition_of.as_deref() == Some(target.block.object.as_str())),
        )
        .collect();
    let unlocked: Vec<&Block> = (snapshot.blocks.iter())
        .filter(|b| {
            (b.crypto_backing.as_ref()).is_some_and(|on| found.iter().any(|f| &f.object == on))
        })
        .collect();
    found.extend(unlocked);
    found
}

impl UDisks {
    /// Unmount everything on `target`, lock what is unlocked on it, and open it for writing
    /// and reading back. An error says what stood in the way; nothing was written.
    pub fn open_for_writing(
        &self,
        snapshot: &Snapshot,
        target: &Target,
    ) -> Result<BlockDisk, String> {
        self.open_for(snapshot, target, "rw")
    }

    /// The same for reading only: nothing on the drive can be changed through what this gives.
    pub fn open_for_reading(
        &self,
        snapshot: &Snapshot,
        target: &Target,
    ) -> Result<BlockDisk, String> {
        self.open_for(snapshot, target, "r")
    }

    /// Mount again what was mounted on `target` in `snapshot`, but for encrypted volumes.
    pub fn mount_again(&self, snapshot: &Snapshot, target: &Target) {
        for block in on_disk(snapshot, target) {
            if !block.mount_points.is_empty()
                && block.crypto_backing.is_none()
                && let Err(e) = self.mount_quietly(&block.object)
            {
                tracing::info!("{} isn't mounted again: {e}", block.device.display());
            }
        }
    }

    fn open_for(
        &self,
        snapshot: &Snapshot,
        target: &Target,
        mode: &str,
    ) -> Result<BlockDisk, String> {
        let blocks = on_disk(snapshot, target);
        for block in &blocks {
            // Each mount takes its own call.
            for at in &block.mount_points {
                self.unmount_for_writing(&block.object, at)?;
            }
        }
        for block in &blocks {
            if let Some(container) = &block.crypto_backing {
                self.lock(container)
                    .map_err(|e| format!("Couldn't lock its encrypted volume: {}", said(&e)))?;
            }
        }
        let object = target.block.object.as_str();
        let (fd, direct) = match self.open_device(object, mode, OFlags::EXCL | OFlags::DIRECT) {
            Ok(fd) => (fd, true),
            Err(e) if not_authorized(&e) => return Err(refused(&e)),
            // Not every drive takes O_DIRECT.
            Err(_) => (
                self.open_device(object, mode, OFlags::EXCL)
                    .map_err(|e| refused(&e))?,
                false,
            ),
        };
        // The descriptor must be the drive that was asked about (§4.4 step 4).
        let asked = self
            .device_number(object)
            .map_err(|e| format!("Couldn't check the drive: {}", said(&e)))?;
        let opened = rustix::fs::fstat(fd.as_fd())
            .map_err(|e| format!("Couldn't check the drive: {e}"))?
            .st_rdev;
        if asked == 0 || opened as u64 != asked {
            return Err("The system opened another drive than the one chosen.".into());
        }
        Ok(BlockDisk::new(File::from(fd), direct))
    }

    fn unmount_for_writing(&self, block: &str, at: &Path) -> Result<(), String> {
        let mut tries = 0;
        loop {
            match self.unmount(block) {
                Ok(()) => return Ok(()),
                Err(e) if is_busy(&e) && tries < UNMOUNT_TRIES => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
                Err(e) if is_busy(&e) => {
                    let mut by: Vec<String> = busy_processes(at)
                        .into_iter()
                        .map(|(_, name)| name)
                        .collect();
                    by.dedup();
                    return Err(if by.is_empty() {
                        format!("{} is in use.", at.display())
                    } else {
                        format!("{} is in use by {}.", at.display(), by.join(", "))
                    });
                }
                Err(e) => return Err(format!("Couldn't unmount {}: {}", at.display(), said(&e))),
            }
        }
    }

    fn open_device(&self, block: &str, mode: &str, flags: OFlags) -> zbus::Result<OwnedFd> {
        let mut options = no_options();
        options.insert("flags", Value::I32(flags.bits() as i32));
        let reply = self.conn.call_method(
            Some(BUS),
            block,
            Some(BLOCK),
            "OpenDevice",
            &(mode, options),
        )?;
        let fd: zbus::zvariant::OwnedFd = reply.body().deserialize()?;
        Ok(fd.into())
    }

    fn device_number(&self, block: &str) -> zbus::Result<u64> {
        let reply = self.conn.call_method(
            Some(BUS),
            block,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(BLOCK, "DeviceNumber"),
        )?;
        let value: zbus::zvariant::OwnedValue = reply.body().deserialize()?;
        Ok(u64::try_from(value)?)
    }

    /// Have the kernel read the new partition table (§5.3), once the drive is closed again.
    pub fn rescan(&self, block: &str) -> zbus::Result<()> {
        self.conn
            .call_method(Some(BUS), block, Some(BLOCK), "Rescan", &(no_options(),))?;
        Ok(())
    }
}

fn refused(e: &zbus::Error) -> String {
    if not_authorized(e) {
        "The system didn't give access to the drive.".into()
    } else {
        format!("Couldn't open the drive: {}", said(e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    /// The buffered path: written, synced and read back in a file.
    #[test]
    fn a_buffered_disk_takes_an_image() {
        let folder = tempfile::tempdir().unwrap();
        let image = folder.path().join("a.img");
        std::fs::write(&image, vec![5u8; 70_000_001]).unwrap();
        let image = xx_image::inspect(&image).unwrap();
        let disk = folder.path().join("disk");
        let file = (File::options().read(true).write(true).create_new(true))
            .open(&disk)
            .unwrap();
        let mut disk = BlockDisk::new(file, false);
        assert_eq!(
            disk.block_size(),
            4096,
            "a file has no block size of its own"
        );
        let report = xx_image::write(
            &image,
            &mut disk,
            &xx_image::Options::default(),
            &AtomicBool::new(false),
            &|_| {},
        )
        .unwrap();
        assert!(report.verified);
        assert_eq!(report.written, 70_000_001);
    }
}

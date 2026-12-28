//! Free space of the disks that a job touches (backlog.md G23.3).

use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use nix::sys::statvfs::statvfs;

/// What a finished file is of its source while the ledger has none to compare.
pub const USUAL_RATIO: f64 = 0.4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Space {
    /// Which filesystem it is.
    pub device: u64,
    /// Bytes that you may still write.
    pub free: u64,
}

/// The filesystem of `path`, or of the folder that it will be made in.
pub fn of(path: &Path) -> io::Result<Space> {
    let mut there = path;
    loop {
        match std::fs::metadata(there) {
            Ok(meta) => {
                let stat = statvfs(there)?;
                // The types of these differ between systems.
                #[allow(clippy::useless_conversion)]
                let free = u64::from(stat.blocks_available()) * stat.fragment_size() as u64;
                return Ok(Space {
                    device: meta.dev(),
                    free,
                });
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                there = there.parent().ok_or(error)?;
            }
            Err(error) => return Err(error),
        }
    }
}

/// What a source of `bytes` becomes, about.
pub fn expected(bytes: u64, ratio: Option<f64>) -> u64 {
    (bytes as f64 * ratio.unwrap_or(USUAL_RATIO)) as u64
}

/// Whether a disk with `free` bytes has less than `floor` left once the `incoming` ones are there.
pub fn short(free: u64, floor: u64, incoming: u64) -> bool {
    free < floor.saturating_add(incoming)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_that_is_not_there_yet_has_its_parents_disk() {
        let dir = tempfile::tempdir().unwrap();
        let here = of(dir.path()).unwrap();
        let later = of(&dir.path().join("a/b/c.mkv")).unwrap();
        assert_eq!(here.device, later.device);
        assert!(here.free > 0);
        assert_eq!(expected(1000, None), 400);
        assert_eq!(expected(1000, Some(0.25)), 250);
    }

    #[test]
    fn what_is_on_its_way_needs_room_too() {
        let gib = |n: u64| n << 30;
        assert!(!short(gib(5), gib(4), 0));
        assert!(short(gib(3), gib(4), 0));
        // It fits, but would leave less than the floor.
        assert!(short(gib(12), gib(4), gib(9)));
        assert!(!short(gib(13), gib(4), gib(9)));
        assert!(short(gib(5), u64::MAX, gib(9)));
    }
}

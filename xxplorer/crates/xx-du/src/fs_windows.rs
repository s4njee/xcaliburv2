use super::{DeviceId, Entries, FileId, Fs, Kind, RealFs, Stat};
use crate::native_name;
use std::{
    io,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};
use xx_winapi::directory::disk_usage::{DiskDirectory, DiskMetadata, Shape, stat_root};

impl Fs for RealFs {
    type Dir = DiskDirectory;

    fn stat_path(&self, path: &Path) -> io::Result<Stat> {
        stat_root(path).map(observation)
    }

    fn open_dir(&self, path: &Path) -> io::Result<Self::Dir> {
        DiskDirectory::open(path)
    }

    fn dir_id(&self, dir: &Self::Dir) -> io::Result<(DeviceId, FileId)> {
        Ok(dir.id())
    }

    fn read_entries(&self, dir: &mut Self::Dir, cancel: &AtomicBool) -> io::Result<Entries> {
        let mut entries = Vec::new();
        while !cancel.load(Ordering::Relaxed) {
            let Some(batch) = dir.read_batch()? else {
                break;
            };
            entries.extend(batch.into_iter().map(|(name, data)| {
                (
                    native_name::encode(&name).into_owned(),
                    data.map(observation),
                )
            }));
        }
        Ok(entries)
    }
}

fn observation(data: DiskMetadata) -> Stat {
    const EPOCH_OFFSET: i64 = 11_644_473_600;
    Stat {
        kind: match data.shape {
            Shape::Directory => Kind::Dir,
            Shape::File | Shape::OnlineOnly { directory: false } => Kind::File,
            Shape::OnlineOnly { directory: true } => Kind::Other,
            Shape::Reparse | Shape::VolumeMount => Kind::Symlink,
        },
        apparent: data.apparent,
        allocated: data.allocated,
        mtime: data.last_write_ticks.div_euclid(10_000_000) - EPOCH_OFFSET,
        dev: data.volume,
        ino: data.identity,
        // The native batch omits nlink. The reducer groups repeated IDs.
        nlink: 0,
        bsd_flags: 0,
        hidden: data.hidden,
        online_only: matches!(data.shape, Shape::OnlineOnly { .. }),
        volume_mount: data.shape == Shape::VolumeMount,
        system_area: data.system_area,
        windows_installation: data.windows_installation,
    }
}

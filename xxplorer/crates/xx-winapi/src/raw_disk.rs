//! Whole disks, to write an image to or read one from (WIN-I00): what is on each of them, and one
//! held open with all of its volumes locked. Looking needs no administrator. Holding does, so an
//! administrator's process can do it and hand what it holds to the one that asked.

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::ptr::null_mut;
use std::time::Duration;

use windows::core::w;
use windows_sys::Win32::Foundation::{
    DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_ACCESS_DENIED, ERROR_MORE_DATA,
    ERROR_SHARING_VIOLATION, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_NO_BUFFERING, FILE_FLAG_WRITE_THROUGH, FILE_SHARE_READ, FindFirstVolumeW,
    FindNextVolumeW, FindVolumeClose, GetVolumePathNamesForVolumeNameW,
};
use windows_sys::Win32::System::Ioctl::{
    DISK_GEOMETRY, FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME, IOCTL_DISK_GET_DRIVE_GEOMETRY,
    IOCTL_DISK_UPDATE_PROPERTIES,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcess, PROCESS_DUP_HANDLE};

use crate::eject::{ask, disk_of, open_device};
use crate::management::{STORAGE, rows};

/// How a disk is connected, as Windows' storage management numbers it.
pub const USB: i32 = 7;
pub const SD: i32 = 12;
pub const MMC: i32 = 13;
pub const IMAGE: i32 = 15;

/// Windows' own partition kinds that are pieces of something larger.
const SPACES: &str = "{e75caf8f-f680-4cee-afa3-b001e56efc2d}";
const DYNAMIC: &str = "{af9b60a0-1431-4f62-bc68-3311714a69ad}";
const DYNAMIC_LIST: &str = "{5808c8aa-7e8f-42e0-85d2-e1e90434cfb3}";
const DYNAMIC_MBR: i32 = 0x42;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Disk {
    pub number: u32,
    /// What Windows knows the device by, which another device doesn't get.
    pub path: String,
    pub maker: String,
    pub model: String,
    pub serial: String,
    pub unique: String,
    pub size: u64,
    pub bus: i32,
    /// Windows runs or starts from it.
    pub system: bool,
    /// The file that it is, if it is a disk image.
    pub image: Option<PathBuf>,
    pub parts: Vec<Part>,
}

/// A partition, or a volume without one, as on a stick that has no list of partitions.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Part {
    pub number: u32,
    pub offset: u64,
    pub size: u64,
    pub label: String,
    pub filesystem: String,
    pub mounts: Vec<PathBuf>,
    /// `\\?\Volume{…}\`
    pub volume: Option<String>,
    pub system: bool,
    pub member: Option<Member>,
}

/// A piece of a volume that is on several disks, or may be.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Member {
    Spaces,
    Dynamic,
}

struct Volume {
    name: String,
    mounts: Vec<PathBuf>,
    label: String,
    filesystem: String,
    /// The disk's number, and where on it.
    on: Vec<(u32, u64, u64)>,
}

/// Every disk, with what is on it. Nothing on them is read.
pub fn disks() -> io::Result<Vec<Disk>> {
    let mut disks = rows(STORAGE, "SELECT * FROM MSFT_Disk", |row| {
        let bus = row.number(w!("BusType"))?;
        let text = |name| row.text(name).unwrap_or_default();
        Some(Disk {
            number: row.size(w!("Number"))? as u32,
            path: text(w!("Path")),
            maker: text(w!("Manufacturer")),
            model: text(w!("Model")),
            serial: text(w!("SerialNumber")),
            unique: text(w!("UniqueId")),
            // One without a size, as an empty card reader, takes nothing.
            size: row.size(w!("Size")).unwrap_or(0),
            bus,
            // Without an answer it is better left alone.
            system: [w!("IsSystem"), w!("IsBoot")]
                .into_iter()
                .any(|flag| row.flag(flag).unwrap_or(true)),
            image: (bus == IMAGE).then(|| text(w!("Location")).into()),
            parts: Vec::new(),
        })
    })?;
    let parts = rows(STORAGE, "SELECT * FROM MSFT_Partition", |row| {
        let gpt = row.text(w!("GptType")).unwrap_or_default().to_lowercase();
        let part = Part {
            number: row.size(w!("PartitionNumber"))? as u32,
            offset: row.size(w!("Offset"))?,
            size: row.size(w!("Size"))?,
            system: [w!("IsSystem"), w!("IsBoot")]
                .into_iter()
                .any(|flag| row.flag(flag).unwrap_or(false)),
            member: match gpt.as_str() {
                SPACES => Some(Member::Spaces),
                DYNAMIC | DYNAMIC_LIST => Some(Member::Dynamic),
                _ if row.number(w!("MbrType")) == Some(DYNAMIC_MBR) => Some(Member::Dynamic),
                _ => None,
            },
            ..Part::default()
        };
        Some((row.size(w!("DiskNumber"))? as u32, part))
    })?;
    for (number, part) in parts {
        if let Some(disk) = disks.iter_mut().find(|disk| disk.number == number) {
            disk.parts.push(part);
        }
    }
    for volume in volumes()? {
        for &(number, offset, size) in &volume.on {
            let Some(disk) = disks.iter_mut().find(|disk| disk.number == number) else {
                continue;
            };
            let at = (disk.parts.iter())
                .position(|part| part.offset == offset)
                .unwrap_or_else(|| {
                    disk.parts.push(Part {
                        offset,
                        size,
                        ..Part::default()
                    });
                    disk.parts.len() - 1
                });
            let part = &mut disk.parts[at];
            part.label = volume.label.clone();
            part.filesystem = volume.filesystem.clone();
            part.mounts = volume.mounts.clone();
            part.volume = Some(volume.name.clone());
            if volume.on.len() > 1 {
                part.member = Some(Member::Dynamic);
            }
        }
    }
    Ok(disks)
}

/// The files that Windows swaps to.
pub fn page_files() -> io::Result<Vec<PathBuf>> {
    rows(
        r"ROOT\CIMV2",
        "SELECT Name FROM Win32_PageFileUsage",
        |row| row.text(w!("Name")).map(PathBuf::from),
    )
}

fn volumes() -> io::Result<Vec<Volume>> {
    let mut name = [0u16; 64];
    // SAFETY: the buffer is as long as it says.
    let search = unsafe { FindFirstVolumeW(name.as_mut_ptr(), name.len() as u32) };
    if search == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let mut volumes = Vec::new();
    loop {
        volumes.extend(volume(&name)?);
        // SAFETY: a live search, and a buffer as long as it says.
        if unsafe { FindNextVolumeW(search, name.as_mut_ptr(), name.len() as u32) } == 0 {
            break;
        }
    }
    // SAFETY: the search is open and ends here.
    unsafe { FindVolumeClose(search) };
    Ok(volumes)
}

/// None if it isn't on a disk, as a disc or an empty card reader.
fn volume(name: &[u16; 64]) -> io::Result<Option<Volume>> {
    let text = crate::eject::text(name);
    let Ok(on) = open_volume(&text, 0).and_then(|volume| crate::drive_health::extents(&volume))
    else {
        return Ok(None);
    };
    let mut paths = vec![0u16; 1024];
    loop {
        let mut length = 0;
        // SAFETY: `name` ends in NUL, and the buffer is as long as it says.
        let done = unsafe {
            GetVolumePathNamesForVolumeNameW(
                name.as_ptr(),
                paths.as_mut_ptr(),
                paths.len() as u32,
                &mut length,
            )
        };
        if done != 0 {
            break;
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_MORE_DATA as i32) || length as usize <= paths.len() {
            return Err(error);
        }
        paths.resize(length as usize, 0);
    }
    let info = crate::volumes::volume_info(name).ok();
    let (label, filesystem) = info.map_or_else(Default::default, |i| (i.label, i.filesystem));
    Ok(Some(Volume {
        name: text,
        mounts: (paths.split(|&unit| unit == 0))
            .take_while(|path| !path.is_empty())
            .map(|path| OsString::from_wide(path).into())
            .collect(),
        label,
        filesystem,
        on: (on.iter())
            .map(|e| (e.DiskNumber, e.StartingOffset as u64, e.ExtentLength as u64))
            .collect(),
    }))
}

/// `name` is `\\?\Volume{…}\`; without its last backslash it is the volume and not its root.
fn open_volume(name: &str, access: u32) -> io::Result<File> {
    let name = (name.strip_prefix(r"\\?\")).and_then(|name| name.strip_suffix('\\'));
    open_device(name.ok_or(io::ErrorKind::InvalidInput)?, access)
}

/// A whole disk, open past Windows' cache, and its volumes, which nobody can open until this is
/// dropped. Each read and write begins at a multiple of [`Held::block_size`] and is as long as one.
#[derive(Debug)]
pub struct Held {
    disk: File,
    volumes: Vec<File>,
}

/// Lock and unmount `volumes`, the names of all that is on disk `number`, and open that disk.
pub fn hold(number: u32, volumes: &[String], write: bool) -> io::Result<Held> {
    let access = if write {
        GENERIC_READ | GENERIC_WRITE
    } else {
        GENERIC_READ
    };
    let mut held = Vec::new();
    for name in volumes {
        let volume = open_volume(name, access)?;
        lock(&volume)?;
        held.push(volume);
    }
    // Only once all of them are locked, so that a drive in use stays as it is.
    for volume in &held {
        ask::<(), ()>(volume, FSCTL_DISMOUNT_VOLUME, None)?;
    }
    let disk = OpenOptions::new()
        .access_mode(access)
        // Nobody else writes to it meanwhile.
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_NO_BUFFERING | FILE_FLAG_WRITE_THROUGH)
        .open(format!(r"\\.\PhysicalDrive{number}"))
        .map_err(|error| match error.raw_os_error() {
            Some(code) if code == ERROR_SHARING_VIOLATION as i32 => in_use(),
            _ => error,
        })?;
    Ok(Held {
        disk,
        volumes: held,
    })
}

fn in_use() -> io::Error {
    io::Error::new(
        io::ErrorKind::ResourceBusy,
        "Another program is using this drive.",
    )
}

/// Windows itself looks at a new drive for a moment.
fn lock(volume: &File) -> io::Result<()> {
    for left in (0..20).rev() {
        match ask::<(), ()>(volume, FSCTL_LOCK_VOLUME, None) {
            Err(error) if error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {
                if left > 0 {
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            done => return done,
        }
    }
    Err(in_use())
}

impl Held {
    pub fn block_size(&self) -> io::Result<usize> {
        let about: DISK_GEOMETRY = ask::<(), _>(&self.disk, IOCTL_DISK_GET_DRIVE_GEOMETRY, None)?;
        match about.BytesPerSector as usize {
            size if size.is_power_of_two() && size >= 512 => Ok(size),
            _ => Err(io::Error::other(
                "Windows doesn't say how the drive is divided",
            )),
        }
    }

    /// The number of the disk that this is.
    pub fn number(&self) -> io::Result<u32> {
        Ok(disk_of(&self.disk)?.1)
    }

    /// Have Windows look at what is on the disk now, once the volumes are let go.
    pub fn release(self) -> io::Result<()> {
        let Self { disk, volumes } = self;
        drop(volumes);
        ask::<(), ()>(&disk, IOCTL_DISK_UPDATE_PROPERTIES, None)
    }

    /// Give process `to` this disk and its locks. The answer is for [`Held::taken`] there.
    pub fn hand_over(self, to: u32) -> io::Result<Vec<u64>> {
        // SAFETY: no pointers.
        let process = unsafe { OpenProcess(PROCESS_DUP_HANDLE, 0, to) };
        if process.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a handle that this just opened, and that nobody else has.
        let process = unsafe { OwnedHandle::from_raw_handle(process) };
        std::iter::once(&self.disk)
            .chain(&self.volumes)
            .map(|file| {
                let mut there: HANDLE = null_mut();
                // SAFETY: live handles, and an output that outlives the call.
                let done = unsafe {
                    DuplicateHandle(
                        GetCurrentProcess(),
                        file.as_raw_handle(),
                        process.as_raw_handle(),
                        &mut there,
                        0,
                        0,
                        DUPLICATE_SAME_ACCESS,
                    )
                };
                if done == 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(there as u64)
            })
            .collect()
    }

    /// What [`Held::hand_over`] gave to this process.
    ///
    /// # Safety
    /// `handles` are its answer, from the process that this one asked, and are taken once.
    pub unsafe fn taken(handles: &[u64]) -> io::Result<Self> {
        let mut files = (handles.iter()).map(|&handle| {
            // SAFETY: the caller's promise: each is open here and belongs to nobody else.
            unsafe { File::from_raw_handle(handle as HANDLE) }
        });
        let disk = files.next().ok_or(io::ErrorKind::InvalidData)?;
        Ok(Self {
            disk,
            volumes: files.collect(),
        })
    }
}

impl io::Read for Held {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.disk.read(buf)
    }
}

impl io::Write for Held {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.disk.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.disk.sync_all()
    }
}

impl io::Seek for Held {
    fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
        self.disk.seek(to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_disk_of_windows_is_known() {
        let disks = disks().unwrap();
        println!("{disks:#?}");
        let has = |disk: &&Disk| {
            let mut mounts = disk.parts.iter().flat_map(|part| &part.mounts);
            mounts.any(|mount| mount == std::path::Path::new(r"C:\"))
        };
        let system = disks.iter().find(has).expect("C:");
        assert!(system.system && system.size > 0 && !system.path.is_empty());
        println!("{:?}", page_files().unwrap());
    }
}

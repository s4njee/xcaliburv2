//! Letting go of a drive so that it can be unplugged (WIN-H03), and who keeps it from that.
//!
//! A USB drive is removed as a device, as "Safely Remove Hardware" does it: Windows asks every
//! driver and program, and any of them can refuse. A memory card or a disc is ejected from its
//! reader, and so is a disk image, which Windows detaches then. None needs an administrator, but
//! for an image of a disk.

use std::collections::{BTreeSet, HashMap};
use std::ffi::{OsString, c_void};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Wdk::Storage::FileSystem::{
    FileProcessIdsUsingFileInformation, NtQueryInformationFile,
};
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
use windows_sys::Win32::Devices::Properties::DEVPKEY_Device_InstanceId;
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_BUSY, ERROR_DEVICE_NOT_CONNECTED, ERROR_FILE_NOT_FOUND,
    ERROR_INVALID_FUNCTION, ERROR_NOT_READY, ERROR_NOT_SUPPORTED, ERROR_PATH_NOT_FOUND,
    ERROR_SHARING_VIOLATION, GENERIC_READ, GENERIC_WRITE,
};
use windows_sys::Win32::Storage::FileSystem::{
    BusTypeFileBackedVirtual, BusTypeMmc, BusTypeSd, BusTypeUsb, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_NO_RECALL, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW,
};
use windows_sys::Win32::Storage::Vhd::{
    DETACH_VIRTUAL_DISK_FLAG_NONE, DetachVirtualDisk, GET_STORAGE_DEPENDENCY_FLAG_HOST_VOLUMES,
    GetStorageDependencyInformation, OPEN_VIRTUAL_DISK_FLAG_NONE, OpenVirtualDisk,
    STORAGE_DEPENDENCY_INFO, STORAGE_DEPENDENCY_INFO_VERSION_2, VIRTUAL_DISK_ACCESS_DETACH,
    VIRTUAL_STORAGE_TYPE,
};
use windows_sys::Win32::System::IO::{DeviceIoControl, IO_STATUS_BLOCK};
use windows_sys::Win32::System::Ioctl::{
    DRIVE_LAYOUT_INFORMATION_EX, FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME, GUID_DEVINTERFACE_DISK,
    IOCTL_DISK_GET_DRIVE_LAYOUT_EX, IOCTL_STORAGE_EJECT_MEDIA, IOCTL_STORAGE_GET_DEVICE_NUMBER,
    IOCTL_STORAGE_QUERY_PROPERTY, PARTITION_INFORMATION_EX, PARTITION_STYLE_GPT,
    PARTITION_STYLE_MBR, STORAGE_DEVICE_DESCRIPTOR, STORAGE_DEVICE_NUMBER, STORAGE_PROPERTY_QUERY,
};

use windows_sys::Win32::System::WindowsProgramming::{DRIVE_CDROM, DRIVE_REMOVABLE};
use windows_sys::core::GUID;

use crate::volumes::volume_name_for_letter;

const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

/// How a drive is connected, as far as that matters here.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Bus {
    Usb,
    /// A memory card in the computer's own slot.
    Card,
    /// A disk image that Windows attached.
    Image,
    Other,
}

/// The hardware behind a drive letter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Hardware {
    pub bus: Bus,
    /// The same for every letter that goes when this one is ejected.
    pub id: String,
    /// The USB device to remove. None: the medium is ejected from its drive.
    device: Option<u32>,
    disk: (u32, u32),
}

/// Why a drive couldn't be ejected.
#[derive(Debug)]
pub enum Refused {
    /// Something has it open.
    Busy,
    Failed(io::Error),
}

impl From<io::Error> for Refused {
    fn from(error: io::Error) -> Self {
        let busy = [ERROR_SHARING_VIOLATION, ERROR_BUSY];
        match error.raw_os_error() {
            Some(code) if busy.contains(&(code as u32)) => Self::Busy,
            _ => Self::Failed(error),
        }
    }
}

fn volume(letter: char, access: u32) -> io::Result<File> {
    open_device(&format!(r"\\.\{letter}:"), access)
}

fn open_device(path: &str, access: u32) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(access)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(path)
}

/// Ask a device something. `T` is plain data for which any bytes are valid.
fn ask<I, T: Default>(device: &File, code: u32, input: Option<&I>) -> io::Result<T> {
    let mut answer = T::default();
    ask_into(device, code, input, &mut answer)?;
    Ok(answer)
}

fn ask_into<I, T>(
    device: &File,
    code: u32,
    input: Option<&I>,
    answer: &mut T,
) -> io::Result<usize> {
    let mut written = 0;
    // SAFETY: a live handle. Both buffers are as long as they say and outlive the call, which
    // isn't overlapped.
    let done = unsafe {
        DeviceIoControl(
            device.as_raw_handle(),
            code,
            input.map_or(null(), |input| std::ptr::from_ref(input).cast()),
            input.map_or(0, |_| size_of::<I>() as u32),
            if size_of::<T>() == 0 {
                null_mut()
            } else {
                std::ptr::from_mut(answer).cast::<c_void>()
            },
            size_of::<T>() as u32,
            &mut written,
            null_mut(),
        )
    };
    if done == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(written as usize)
}

fn disk_of(device: &File) -> io::Result<(u32, u32)> {
    let number = storage_number(device)?;
    Ok((number.DeviceType, number.DeviceNumber))
}

fn storage_number(device: &File) -> io::Result<STORAGE_DEVICE_NUMBER> {
    ask::<(), _>(device, IOCTL_STORAGE_GET_DEVICE_NUMBER, None)
}

/// What drive `letter` is on. The drive isn't read, so one that sleeps stays asleep.
pub fn hardware(letter: char) -> io::Result<Hardware> {
    let device = volume(letter, 0)?;
    let disk = disk_of(&device)?;
    let bus = bus_of(&device)?;
    let usb = (bus == Bus::Usb).then(|| usb_device(disk)).flatten();
    Ok(Hardware {
        bus,
        id: match &usb {
            Some((_, id)) => id.clone(),
            None => format!("disk {}:{}", disk.0, disk.1),
        },
        device: usb.map(|(device, _)| device),
        disk,
    })
}

fn bus_of(device: &File) -> io::Result<Bus> {
    // Zero asks for the device's own description.
    let about: STORAGE_DEVICE_DESCRIPTOR = ask(
        device,
        IOCTL_STORAGE_QUERY_PROPERTY,
        Some(&STORAGE_PROPERTY_QUERY::default()),
    )?;
    Ok(match about.BusType {
        kind if kind == BusTypeUsb => Bus::Usb,
        kind if kind == BusTypeSd || kind == BusTypeMmc => Bus::Card,
        kind if kind == BusTypeFileBackedVirtual => Bus::Image,
        _ => Bus::Other,
    })
}

/// What a drive was made for, by the kinds of its partitions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Foreign {
    Zfs,
    Linux,
    Luks,
    Lvm,
    Apfs,
    Hfs,
}

impl Foreign {
    fn of_gpt(kind: GUID) -> Option<Self> {
        let [a, b, c]: [u128; 3] = [kind.data1.into(), kind.data2.into(), kind.data3.into()];
        let number: u128 = a << 96 | b << 80 | c << 64 | u128::from(u64::from_be_bytes(kind.data4));
        Some(match number {
            // Also used by Solaris for /usr; this is a type hint rather than a pool label.
            0x6a898cc3_1dd2_11b2_99a6_080020736631 => Self::Zfs,
            // FreeBSD's own kind for it.
            0x516e7cba_6ecf_11d6_8ff8_00022d09712b => Self::Zfs,
            0x0fc63daf_8483_4772_8e79_3d69d8477de4 => Self::Linux,
            0xca7d7ccb_63ed_4c53_861c_1742536059cc => Self::Luks,
            0xe6d6d379_f507_44c2_a23c_238f2a3df928 => Self::Lvm,
            0x7c3457ef_0000_11aa_aa11_00306543ecac => Self::Apfs,
            0x48465300_0000_11aa_aa11_00306543ecac => Self::Hfs,
            _ => return None,
        })
    }

    fn of_mbr(kind: u8) -> Option<Self> {
        Some(match kind {
            0xbf => Self::Zfs,
            0x83 => Self::Linux,
            0x8e => Self::Lvm,
            0xaf => Self::Hfs,
            _ => return None,
        })
    }
}

/// A disk with a recognizable foreign partition that has no drive letter (WIN-H08).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ForeignDrive {
    pub bus: Bus,
    pub format: Foreign,
    /// The device interface path, stable while the disk is connected.
    pub id: String,
    /// The USB device, to eject it by. None on a card or an image.
    pub usb: Option<String>,
}

/// Foreign partitions without a letter on sticks, cards and disk images. Windows supplies the
/// partition layout, so the app does not read any filesystem data.
pub fn foreign_drives() -> Vec<ForeignDrive> {
    let letters = crate::volumes::letters();
    let lettered: Vec<_> = (0..26u8)
        .filter(|bit| letters & (1 << bit) != 0)
        .filter_map(|bit| storage_number(&volume(char::from(b'A' + bit), 0).ok()?).ok())
        .collect();
    let of = |path: String| {
        let device = (OpenOptions::new().access_mode(0))
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&path)
            .ok()?;
        let bus = bus_of(&device).ok().filter(|bus| *bus != Bus::Other)?;
        let disk = disk_of(&device).ok()?;
        Some(ForeignDrive {
            bus,
            format: foreign(&device, |partition| {
                !lettered.iter().any(|letter| {
                    (letter.DeviceType, letter.DeviceNumber) == disk
                        && letter.PartitionNumber == partition
                })
            })?,
            id: path,
            usb: (bus == Bus::Usb)
                .then(|| usb_device(disk))
                .flatten()
                .map(|usb| usb.1),
        })
    };
    disk_nodes()
        .into_iter()
        .filter_map(|(path, _)| of(path))
        .collect()
}

fn foreign(disk: &File, unlettered: impl Fn(u32) -> bool) -> Option<Foreign> {
    /// Windows writes as many partitions as there are, and fails if there is no room.
    #[repr(C)]
    struct Layout {
        first: DRIVE_LAYOUT_INFORMATION_EX,
        more: [PARTITION_INFORMATION_EX; 127],
    }
    impl Default for Layout {
        fn default() -> Self {
            // SAFETY: plain numbers, for which zero is fine.
            unsafe { std::mem::zeroed() }
        }
    }
    let mut layout = Box::new(Layout::default());
    let written =
        ask_into::<(), _>(disk, IOCTL_DISK_GET_DRIVE_LAYOUT_EX, None, &mut *layout).ok()?;
    let header = std::mem::offset_of!(DRIVE_LAYOUT_INFORMATION_EX, PartitionEntry);
    let count = layout.first.PartitionCount as usize;
    if count > 1 + layout.more.len()
        || written < header + count * size_of::<PARTITION_INFORMATION_EX>()
    {
        return None;
    }
    classify_layout(
        layout.first.PartitionStyle as i32,
        layout
            .first
            .PartitionEntry
            .iter()
            .chain(&layout.more)
            .take(count)
            .filter(|partition| unlettered(partition.PartitionNumber)),
    )
}

fn classify_layout<'a>(
    style: i32,
    partitions: impl Iterator<Item = &'a PARTITION_INFORMATION_EX>,
) -> Option<Foreign> {
    partitions
        .filter(|partition| partition.PartitionStyle == style)
        .filter_map(|partition| {
            // SAFETY: use only the variant named by the partition's reported style.
            unsafe {
                match style {
                    PARTITION_STYLE_GPT => Foreign::of_gpt(partition.Anonymous.Gpt.PartitionType),
                    PARTITION_STYLE_MBR => Foreign::of_mbr(partition.Anonymous.Mbr.PartitionType),
                    _ => None,
                }
            }
        })
        .min_by_key(|kind| *kind != Foreign::Zfs)
}

/// Changes when a disk comes or goes, with or without a letter.
pub fn disks() -> Vec<String> {
    let mut paths: Vec<_> = disk_nodes().into_iter().map(|(path, _)| path).collect();
    paths.sort_unstable();
    paths
}

fn text(wide: &[u16]) -> String {
    let end = wide.iter().position(|&unit| unit == 0);
    String::from_utf16_lossy(&wide[..end.unwrap_or(wide.len())])
}

/// The USB device that a disk is, with its name: what the user pulls out. None if Windows doesn't
/// call it removable, as a reader inside the computer.
fn usb_device(disk: (u32, u32)) -> Option<(u32, String)> {
    let mut node = disk_nodes().into_iter().find_map(|(path, node)| {
        let device = (OpenOptions::new().access_mode(0))
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(path)
            .ok()?;
        (disk_of(&device).ok()? == disk).then_some(node)
    })?;
    // The disk belongs to its USB device, which may be one of several in a box.
    for _ in 0..3 {
        let mut parent = 0;
        // SAFETY: the result outlives the call.
        if unsafe { CM_Get_Parent(&mut parent, node, 0) } != CR_SUCCESS {
            return None;
        }
        node = parent;
        let id = device_id(node)?;
        if !id.starts_with("USB") {
            return None;
        }
        if removable(node) {
            return Some((node, id));
        }
    }
    None
}

fn device_id(node: u32) -> Option<String> {
    let mut id = [0u16; 201];
    // SAFETY: the buffer is as long as it says.
    let done = unsafe { CM_Get_Device_IDW(node, id.as_mut_ptr(), id.len() as u32, 0) };
    (done == CR_SUCCESS).then(|| text(&id))
}

fn removable(node: u32) -> bool {
    let (mut capabilities, mut length) = (0u32, 4);
    // SAFETY: the buffer holds the four bytes it says.
    let done = unsafe {
        CM_Get_DevNode_Registry_PropertyW(
            node,
            CM_DRP_CAPABILITIES,
            null_mut(),
            (&raw mut capabilities).cast(),
            &mut length,
            0,
        )
    };
    done == CR_SUCCESS && capabilities & CM_DEVCAP_REMOVABLE != 0
}

/// Every disk that is there: the path to open it by, and its place among the devices.
fn disk_nodes() -> Vec<(String, u32)> {
    let mut length = 0;
    // SAFETY: the result outlives the call.
    let sized = unsafe {
        CM_Get_Device_Interface_List_SizeW(
            &mut length,
            &GUID_DEVINTERFACE_DISK,
            null(),
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
        )
    };
    // Room for disks that come in between.
    let mut list = vec![0u16; length as usize + 2048];
    // SAFETY: the buffer is as long as it says.
    let listed = unsafe {
        CM_Get_Device_Interface_ListW(
            &GUID_DEVINTERFACE_DISK,
            null(),
            list.as_mut_ptr(),
            list.len() as u32,
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
        )
    };
    if sized != CR_SUCCESS || listed != CR_SUCCESS {
        return Vec::new();
    }
    (list.split_inclusive(|&unit| unit == 0))
        .take_while(|path| path.len() > 1 && path.ends_with(&[0]))
        .filter_map(|path| {
            let mut id = [0u16; 201];
            let (mut kind, mut length) = (0, size_of_val(&id) as u32);
            let mut node = 0;
            // SAFETY: `path` and `id` end in NUL, and the buffer is as long as it says.
            let found = unsafe {
                CM_Get_Device_Interface_PropertyW(
                    path.as_ptr(),
                    &DEVPKEY_Device_InstanceId,
                    &mut kind,
                    id.as_mut_ptr().cast(),
                    &mut length,
                    0,
                ) == CR_SUCCESS
                    && CM_Locate_DevNodeW(&mut node, id.as_ptr(), CM_LOCATE_DEVNODE_NORMAL)
                        == CR_SUCCESS
            };
            found.then(|| (text(path), node))
        })
        .collect()
}

/// The volume identity and hardware selected for an eject, retained across retries.
#[derive(Debug)]
pub struct EjectTarget {
    letter: char,
    name: Option<String>,
    hardware: Hardware,
}

impl EjectTarget {
    /// A sidebar selection supplies its volume GUID or USB device ID. A letter alone captures
    /// the current device for callers without an earlier selection.
    pub fn capture(
        letter: char,
        selected_volume: Option<&str>,
        selected_drive: Option<&str>,
    ) -> io::Result<Self> {
        if !letter.is_ascii_alphabetic() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let letter = letter.to_ascii_uppercase();
        let name = checked_volume(letter, selected_volume)?;
        let hardware = hardware(letter)?;
        if selected_drive.is_some_and(|drive| drive != hardware.id) {
            return Err(replaced());
        }
        if hardware.device.is_none()
            && (name.is_none() || (selected_volume.is_none() && selected_drive.is_some()))
        {
            return Err(io::Error::other(
                "Windows couldn't identify the selected volume",
            ));
        }
        let root = [letter as u16, b':' as u16, b'\\' as u16, 0];
        // SAFETY: root is a NUL-terminated drive root.
        let drive_type = unsafe { GetDriveTypeW(root.as_ptr()) };
        if hardware.bus == Bus::Other && !matches!(drive_type, DRIVE_CDROM | DRIVE_REMOVABLE) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "This drive cannot be ejected",
            ));
        }
        let windows = crate::known_folders::KnownFolder::Windows.path()?;
        let system = crate::volumes::root_of(&windows)?;
        let system = crate::drive_health::mount_volume(&system)
            .ok_or_else(|| io::Error::other("Windows couldn't identify its system volume"))?;
        let system = crate::drive_health::open_volume(&system)?;
        let system_device = disk_of(&system)?;
        if hardware.disk == system_device
            || (hardware.disk.0 == system_device.0
                && crate::drive_health::disk_numbers(&system)?.contains(&hardware.disk.1))
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "This disk runs Windows",
            ));
        }
        let target = Self {
            letter,
            name,
            hardware,
        };
        target.verify()?;
        Ok(target)
    }

    pub fn drive_id(&self) -> &str {
        &self.hardware.id
    }

    pub fn verify(&self) -> io::Result<()> {
        checked_volume(self.letter, self.name.as_deref())?;
        if hardware(self.letter)? != self.hardware {
            return Err(replaced());
        }
        Ok(())
    }

    pub fn eject(&self) -> Result<(), Refused> {
        self.verify()?;
        match self.hardware.device {
            Some(device) => {
                if device_id(device).as_deref() != Some(self.drive_id()) {
                    return Err(replaced().into());
                }
                remove_device(device)
            }
            None => eject_medium(self),
        }
    }

    /// Search the selected disk and any other disks Windows removes with this USB device.
    pub fn holders(&self, limit: Duration) -> Vec<(u32, String)> {
        let mut same_device = HashMap::from([(self.hardware.disk, true)]);
        let mut folders: Vec<PathBuf> = self.name.iter().cloned().map(PathBuf::from).collect();
        for name in crate::volumes::volume_names().unwrap_or_default() {
            if self
                .name
                .as_ref()
                .is_some_and(|selected| selected.eq_ignore_ascii_case(&name))
            {
                continue;
            }
            let Ok(number) = volume_number_by_name(&name) else {
                continue;
            };
            let disk = (number.DeviceType, number.DeviceNumber);
            if *same_device.entry(disk).or_insert_with(|| {
                self.hardware.device.is_some()
                    && usb_device(disk).is_some_and(|(_, id)| id == self.drive_id())
            }) {
                folders.push(name.into());
            }
        }
        if self.name.is_none() {
            folders.insert(0, format!("{}:\\", self.letter).into());
        }
        holders(&folders, limit)
    }
}

/// Eject the volume currently assigned to this letter.
pub fn eject(letter: char) -> Result<(), Refused> {
    EjectTarget::capture(letter, None, None)?.eject()
}

fn checked_volume(letter: char, expected: Option<&str>) -> io::Result<Option<String>> {
    let name = volume_name_for_letter(letter).ok();
    if let Some(expected) = expected
        && !name
            .as_ref()
            .is_some_and(|live| live.eq_ignore_ascii_case(expected))
    {
        return Err(replaced());
    }
    Ok(name)
}

fn replaced() -> io::Error {
    io::Error::other("The drive letter no longer refers to the selected volume")
}

/// Let go of the USB device that [`ForeignDrive::usb`] names.
pub fn eject_usb(id: &str) -> Result<(), Refused> {
    if id.contains('\0')
        || !foreign_drives()
            .iter()
            .any(|drive| drive.usb.as_deref() == Some(id))
    {
        return Err(Refused::Failed(io::ErrorKind::NotFound.into()));
    }
    let wide: Vec<u16> = id.encode_utf16().chain([0]).collect();
    let mut node = 0;
    // SAFETY: `wide` ends in NUL, and the result outlives the call.
    let found = unsafe { CM_Locate_DevNodeW(&mut node, wide.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) };
    if found != CR_SUCCESS || !removable(node) {
        return Err(Refused::Failed(io::ErrorKind::NotFound.into()));
    }
    remove_device(node)
}

// Windows' own names.
#[allow(non_upper_case_globals)]
fn remove_device(device: u32) -> Result<(), Refused> {
    let (mut why, mut who) = (PNP_VetoTypeUnknown, [0u16; 260]);
    // SAFETY: both results outlive the call, and the buffer is as long as it says. With a place
    // for the reason, Windows shows no message of its own.
    let done = unsafe {
        CM_Request_Device_EjectW(device, &mut why, who.as_mut_ptr(), who.len() as u32, 0)
    };
    let failed = |message: String| Err(Refused::Failed(io::Error::other(message)));
    match (done, why) {
        // Windows can say it worked and still give a reason why not.
        (CR_SUCCESS, PNP_VetoTypeUnknown) => Ok(()),
        (_, PNP_VetoInsufficientRights) => {
            failed("Windows lets only an administrator eject it".into())
        }
        (
            _,
            PNP_VetoPendingClose
            | PNP_VetoWindowsApp
            | PNP_VetoWindowsService
            | PNP_VetoOutstandingOpen
            | PNP_VetoDevice
            | PNP_VetoDriver,
        ) => Err(Refused::Busy),
        (code, why) => failed(format!("Windows refused (error {code}, reason {why})")),
    }
}

fn volume_device_path(name: &str) -> io::Result<&str> {
    name.strip_suffix('\\')
        .ok_or_else(|| io::Error::other("Windows didn't return a volume device path"))
}

fn volume_number_by_name(name: &str) -> io::Result<STORAGE_DEVICE_NUMBER> {
    storage_number(&open_device(volume_device_path(name)?, 0)?)
}

fn open_medium_volume(name: &str) -> io::Result<File> {
    let path = volume_device_path(name)?;
    // A disc and a card with its lock on can't be written.
    open_device(path, GENERIC_READ | GENERIC_WRITE).or_else(|_| open_device(path, GENERIC_READ))
}

/// Lock and unmount every volume on the disk, then eject it from its drive, or detach its image.
fn eject_medium(target: &EjectTarget) -> Result<(), Refused> {
    let hardware = &target.hardware;
    let selected = target.name.as_deref().ok_or_else(replaced)?;
    let primary = open_medium_volume(selected)?;
    let number = storage_number(&primary)?;
    if (number.DeviceType, number.DeviceNumber) != hardware.disk {
        return Err(replaced().into());
    }
    let mut partitions = BTreeSet::from([number.PartitionNumber]);
    let mut volumes = vec![primary];
    for name in crate::volumes::volume_names()? {
        if selected.eq_ignore_ascii_case(&name) {
            continue;
        }
        let number = match volume_number_by_name(&name) {
            Ok(number) => number,
            // The volume can have disappeared, be an empty reader, or belong to a provider
            // without a storage device number. Other errors leave its disk unverified.
            Err(error)
                if error.raw_os_error().is_some_and(|code| {
                    matches!(
                        code as u32,
                        ERROR_DEVICE_NOT_CONNECTED
                            | ERROR_FILE_NOT_FOUND
                            | ERROR_INVALID_FUNCTION
                            | ERROR_NOT_READY
                            | ERROR_NOT_SUPPORTED
                            | ERROR_PATH_NOT_FOUND
                    )
                }) =>
            {
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        if (number.DeviceType, number.DeviceNumber) != hardware.disk
            || !partitions.insert(number.PartitionNumber)
        {
            continue;
        }
        let volume = open_medium_volume(&name)?;
        let actual = storage_number(&volume)?;
        if (actual.DeviceType, actual.DeviceNumber) != hardware.disk
            || actual.PartitionNumber != number.PartitionNumber
        {
            return Err(replaced().into());
        }
        volumes.push(volume);
    }
    for volume in &volumes {
        match ask::<(), ()>(volume, FSCTL_LOCK_VOLUME, None) {
            Err(error) if error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {
                return Err(Refused::Busy);
            }
            locked => locked?,
        }
    }
    // Nobody has a file open on any of them, and nobody can open one until they are closed.
    for volume in &volumes {
        ask::<(), ()>(volume, FSCTL_DISMOUNT_VOLUME, None)?;
    }
    if hardware.bus == Bus::Image {
        // Windows says yes to ejecting an image of a disk, and leaves it there.
        return Ok(detach(&image_of(&volumes[0])?)?);
    }
    Ok(ask::<(), ()>(&volumes[0], IOCTL_STORAGE_EJECT_MEDIA, None)?)
}

/// The file that a volume's disk image is.
fn image_of(volume: &File) -> io::Result<PathBuf> {
    // The records, with their text behind them. In words, for their alignment.
    let mut found = vec![0u64; 1024];
    let information = found.as_mut_ptr().cast::<STORAGE_DEPENDENCY_INFO>();
    // SAFETY: the buffer is far larger than the header that is written, and as long as it says.
    // Windows fills in the records that it counts, with pointers into the same buffer to text that
    // ends in NUL.
    unsafe {
        (*information).Version = STORAGE_DEPENDENCY_INFO_VERSION_2;
        check(GetStorageDependencyInformation(
            volume.as_raw_handle(),
            GET_STORAGE_DEPENDENCY_FLAG_HOST_VOLUMES,
            (found.len() * 8) as u32,
            information,
            null_mut(),
        ))?;
        let entry = (*information).Anonymous.Version2Entries[0];
        let named = !entry.HostVolumeName.is_null() && !entry.DependentVolumeRelativePath.is_null();
        if (*information).NumberEntries == 0 || !named {
            return Err(io::Error::other("Windows doesn't say which file it is"));
        }
        let folder = OsString::from_wide(wide_text(entry.HostVolumeName));
        // It begins with a backslash, which would make it a path of its own.
        let path = wide_text(entry.DependentVolumeRelativePath);
        let path = path.strip_prefix(&[u16::from(b'\\')]).unwrap_or(path);
        Ok(PathBuf::from(folder).join(OsString::from_wide(path)))
    }
}

/// # Safety
/// `text` points to units that end in NUL and stay as they are while the answer is used.
unsafe fn wide_text<'a>(text: *const u16) -> &'a [u16] {
    // SAFETY: the caller's promise.
    unsafe {
        let length = (0..).take_while(|&at| *text.add(at) != 0).count();
        std::slice::from_raw_parts(text, length)
    }
}

fn detach(image: &Path) -> io::Result<()> {
    let path: Vec<u16> = image.as_os_str().encode_wide().chain([0]).collect();
    // Windows tells its kind from the file.
    let kind = VIRTUAL_STORAGE_TYPE::default();
    let mut handle = null_mut();
    // SAFETY: `path` ends in NUL, every pointer outlives its call, and the handle is ours alone
    // once it is opened.
    unsafe {
        check(OpenVirtualDisk(
            &kind,
            path.as_ptr(),
            VIRTUAL_DISK_ACCESS_DETACH,
            OPEN_VIRTUAL_DISK_FLAG_NONE,
            null(),
            &mut handle,
        ))?;
        let disk = OwnedHandle::from_raw_handle(handle);
        check(DetachVirtualDisk(
            disk.as_raw_handle(),
            DETACH_VIRTUAL_DISK_FLAG_NONE,
            0,
        ))
    }
}

fn check(code: u32) -> io::Result<()> {
    match code {
        0 => Ok(()),
        code => Err(io::Error::from_raw_os_error(code as i32)),
    }
}

/// The programs that have something open below `folders`, by number and name. It looks at every
/// item, for as long as `limit`: Windows has no quicker answer for a user who isn't an
/// administrator. This program is among them if it does.
pub fn holders(folders: &[PathBuf], limit: Duration) -> Vec<(u32, String)> {
    let end = Instant::now() + limit;
    let mut using = BTreeSet::new();
    let mut folders: std::collections::VecDeque<PathBuf> = folders.iter().cloned().collect();
    // Nearest first: what is open is seldom deep.
    while let Some(folder) = folders.pop_front() {
        using.extend(users_of(&folder).unwrap_or_default());
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            if Instant::now() > end {
                break;
            }
            // A link counts as neither.
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => folders.push_back(entry.path()),
                Ok(kind) if kind.is_file() => {
                    using.extend(users_of(&entry.path()).unwrap_or_default());
                }
                _ => {}
            }
        }
        if Instant::now() > end {
            break;
        }
    }
    named(using)
}

/// The names of the programs that have the item at `path` open, this one left out.
pub(crate) fn users(path: &Path) -> Vec<String> {
    let using = users_of(path).unwrap_or_default().into_iter().collect();
    let mut names: Vec<_> = named(using).into_iter().map(|(_, name)| name).collect();
    names.sort();
    names.dedup();
    names
}

fn named(using: BTreeSet<u32>) -> Vec<(u32, String)> {
    if using.is_empty() {
        return Vec::new();
    }
    let names: HashMap<u32, String> = crate::processes::names().unwrap_or_default();
    (using.into_iter())
        .filter_map(|process| Some((process, names.get(&process)?.clone())))
        .collect()
}

/// The processes that have the item at `path` open. Without our own handle that asks.
fn users_of(path: &Path) -> io::Result<Vec<u32>> {
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(SHARE_ALL)
        .custom_flags(
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL,
        )
        .open(path)?;
    // A count, then as many process numbers, each as wide as a pointer.
    let mut list = [0usize; 256];
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: a live handle, and a buffer that is as long as it says and aligned for its records.
    let result = unsafe {
        NtQueryInformationFile(
            file.as_raw_handle(),
            &mut status,
            list.as_mut_ptr().cast(),
            size_of_val(&list) as u32,
            FileProcessIdsUsingFileInformation,
        )
    };
    if result < 0 {
        return Err(io::Error::other(format!("NTSTATUS {result:#x}")));
    }
    let count = (list[0] as u32 as usize).min(list.len() - 1);
    let ours = std::process::id();
    Ok((list[1..=count].iter())
        .map(|&process| process as u32)
        .filter(|&process| process != ours)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stale_volume_guid_is_rejected_before_opening_for_eject() {
        let system = std::env::var("SystemDrive").unwrap();
        let letter = system.chars().next().unwrap();
        let current = volume_name_for_letter(letter).unwrap();
        assert!(checked_volume(letter, Some(&current)).unwrap().is_some());
        let stale = format!(r"{current}stale");
        let error = EjectTarget::capture(letter, Some(&stale), None).unwrap_err();
        assert_eq!(error.to_string(), replaced().to_string());
    }

    #[test]
    fn foreign_layout_uses_partition_types_and_prioritizes_zfs() {
        use windows_sys::Win32::System::Ioctl::{
            PARTITION_INFORMATION_EX_0, PARTITION_INFORMATION_GPT, PARTITION_INFORMATION_MBR,
            PARTITION_STYLE_RAW,
        };

        let gpt = |kind| PARTITION_INFORMATION_EX {
            PartitionStyle: PARTITION_STYLE_GPT,
            Anonymous: PARTITION_INFORMATION_EX_0 {
                Gpt: PARTITION_INFORMATION_GPT {
                    PartitionType: GUID::from_u128(kind),
                    ..Default::default()
                },
            },
            ..Default::default()
        };
        let linux = gpt(0x0fc63daf_8483_4772_8e79_3d69d8477de4);
        let zfs = gpt(0x6a898cc3_1dd2_11b2_99a6_080020736631);
        let windows = gpt(0xebd0a0a2_b9e5_4433_87c0_68b6b72699c7);
        let linux_mbr = PARTITION_INFORMATION_EX {
            PartitionStyle: PARTITION_STYLE_MBR,
            Anonymous: PARTITION_INFORMATION_EX_0 {
                Mbr: PARTITION_INFORMATION_MBR {
                    PartitionType: 0x83,
                    ..Default::default()
                },
            },
            ..Default::default()
        };
        assert_eq!(
            classify_layout(PARTITION_STYLE_GPT, [&linux, &zfs].into_iter()),
            Some(Foreign::Zfs)
        );
        assert_eq!(
            classify_layout(PARTITION_STYLE_GPT, [&windows, &linux_mbr].into_iter()),
            None
        );
        assert_eq!(
            classify_layout(PARTITION_STYLE_MBR, [&linux_mbr].into_iter()),
            Some(Foreign::Linux)
        );
        assert_eq!(
            classify_layout(PARTITION_STYLE_RAW, [&linux_mbr].into_iter()),
            None
        );
    }

    #[test]
    fn the_system_drive_is_a_disk_that_stays() {
        let system = std::env::var("SystemDrive").unwrap();
        let hardware = hardware(system.chars().next().unwrap()).unwrap();
        assert_eq!(hardware.device, None, "{hardware:?}");
        assert!(!disk_nodes().is_empty());
        assert!(volume('1', 0).is_err());
        let name = volume_name_for_letter(system.chars().next().unwrap()).unwrap();
        let found = crate::volumes::volume_names()
            .unwrap()
            .into_iter()
            .find(|found| found.eq_ignore_ascii_case(&name))
            .unwrap();
        let number = volume_number_by_name(&found).unwrap();
        assert_eq!((number.DeviceType, number.DeviceNumber), hardware.disk);
    }

    #[test]
    fn a_program_that_has_a_file_or_folder_open_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let inside = dir.path().join("folder");
        std::fs::create_dir(&inside).unwrap();
        let root = crate::volumes::root_of(dir.path()).unwrap();
        let name = crate::drive_health::mount_volume(&root).unwrap();
        let relative = dir.path().canonicalize().unwrap();
        // The process uses the ordinary path, as it would through a folder mount.
        let here = [PathBuf::from(name).join(relative.strip_prefix(&root).unwrap())];
        let limit = Duration::from_secs(20);
        assert_eq!(holders(&here, limit), []);
        // It works in the folder until its input ends.
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/d", "/q", "/k"])
            .current_dir(&inside)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let ours = child.id();
        let named =
            |(id, name): &(u32, String)| *id == ours && name.eq_ignore_ascii_case("cmd.exe");
        // It has the folder open only once it runs.
        let start = std::time::Instant::now();
        let mut found = holders(&here, limit);
        while !found.iter().any(named) && start.elapsed() < limit {
            std::thread::sleep(Duration::from_millis(50));
            found = holders(&here, limit);
        }
        drop(child.stdin.take());
        child.wait().unwrap();
        assert!(found.iter().any(named), "{found:?}");
    }
}

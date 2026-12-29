//! What the disks under a drive letter say about their health (WIN-H07). None of it needs an
//! administrator, and none of it writes.

use std::io;
use std::mem::offset_of;
use std::path::Path;

use windows::core::w;
use windows_sys::Win32::Storage::FileSystem::IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS;
use windows_sys::Win32::System::Ioctl::{
    DISK_EXTENT, IOCTL_STORAGE_QUERY_PROPERTY, NVMeDataTypeLogPage, ProtocolTypeNvme,
    STORAGE_PROPERTY_QUERY, STORAGE_PROTOCOL_SPECIFIC_DATA, STORAGE_TEMPERATURE_DATA_DESCRIPTOR,
    StorageDeviceProtocolSpecificProperty, StorageDeviceTemperatureProperty,
};

use crate::eject::{ask, open_device};
use crate::management::{Row, STORAGE, rows};

/// What Windows itself makes of a disk.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Verdict {
    Healthy,
    Warning,
    Unhealthy,
    /// Windows can't tell, or the disk can't: it calls every USB stick and card healthy.
    Unknown,
}

/// A disk under a drive letter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Disk {
    pub number: u32,
    pub name: String,
    pub serial: String,
    /// A spinning disk, or not. None: Windows doesn't know.
    pub rotational: Option<bool>,
    pub verdict: Verdict,
    pub celsius: Option<i16>,
    /// What an NVMe drive writes down about itself.
    pub nvme: Option<NvmeLog>,
}

/// From the "SMART / Health Information" log of the NVMe specification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NvmeLog {
    /// A bit for each thing that is wrong.
    pub critical: u8,
    pub celsius: Option<i16>,
    pub worn_percent: u8,
    pub power_on_hours: u64,
    pub media_errors: u64,
}

const LOG: usize = 512;

/// The question for a log, and its answer, which has a version and a size in the first two places.
#[repr(C)]
struct LogQuery {
    property: i32,
    query: i32,
    about: STORAGE_PROTOCOL_SPECIFIC_DATA,
    log: [u8; LOG],
}

impl Default for LogQuery {
    fn default() -> Self {
        Self {
            property: 0,
            query: 0,
            about: STORAGE_PROTOCOL_SPECIFIC_DATA::default(),
            log: [0; LOG],
        }
    }
}

/// As many disks as one volume is looked at on.
const EXTENTS: usize = 32;

#[repr(C)]
#[derive(Default)]
struct Extents {
    count: u32,
    extents: [DISK_EXTENT; EXTENTS],
}

fn parse_log(log: &[u8; LOG]) -> NvmeLog {
    // The counters have 16 bytes.
    let counter = |at: usize| {
        let bytes = log[at..at + 16].try_into().expect("16 bytes");
        u64::try_from(u128::from_le_bytes(bytes)).unwrap_or(u64::MAX)
    };
    let kelvin = u16::from_le_bytes([log[1], log[2]]);
    NvmeLog {
        critical: log[0],
        celsius: (kelvin > 0).then(|| (i32::from(kelvin) - 273) as i16),
        worn_percent: log[5],
        power_on_hours: counter(128),
        media_errors: counter(160),
    }
}

fn nvme_log(disk: &std::fs::File) -> Option<NvmeLog> {
    let offset = offset_of!(LogQuery, log) - offset_of!(LogQuery, about);
    let query = LogQuery {
        property: StorageDeviceProtocolSpecificProperty,
        about: STORAGE_PROTOCOL_SPECIFIC_DATA {
            ProtocolType: ProtocolTypeNvme,
            DataType: NVMeDataTypeLogPage as u32,
            // SMART / Health Information.
            ProtocolDataRequestValue: 2,
            ProtocolDataOffset: offset as u32,
            ProtocolDataLength: LOG as u32,
            ..Default::default()
        },
        ..Default::default()
    };
    let answer: LogQuery = ask(disk, IOCTL_STORAGE_QUERY_PROPERTY, Some(&query)).ok()?;
    let whole = answer.about.ProtocolDataOffset as usize == offset
        && answer.about.ProtocolDataLength as usize >= LOG;
    // A driver that knows no logs may answer with nothing in it.
    (whole && answer.log.iter().any(|&byte| byte != 0)).then(|| parse_log(&answer.log))
}

fn celsius(disk: &std::fs::File) -> Option<i16> {
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceTemperatureProperty,
        ..Default::default()
    };
    let answer: STORAGE_TEMPERATURE_DATA_DESCRIPTOR =
        ask(disk, IOCTL_STORAGE_QUERY_PROPERTY, Some(&query)).ok()?;
    let now = answer.TemperatureInfo[0].Temperature;
    // The lowest number stands for "not reported", and drivers say 0 for it too.
    (answer.InfoCount > 0 && now != i16::MIN && now != 0).then_some(now)
}

/// The parts of disks that a volume is on.
pub(crate) fn extents(volume: &std::fs::File) -> io::Result<Vec<DISK_EXTENT>> {
    let on: Extents = ask::<(), _>(volume, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, None)?;
    Ok(on.extents[..(on.count as usize).min(EXTENTS)].to_vec())
}

/// The numbers of the disks that a drive's volume is on.
fn disks_under(letter: char) -> io::Result<Vec<u32>> {
    let volume = open_device(&format!("{letter}:"), 0)?;
    let mut numbers: Vec<u32> = (extents(&volume)?.into_iter())
        .map(|extent| extent.DiskNumber)
        .collect();
    numbers.sort_unstable();
    numbers.dedup();
    Ok(numbers)
}

/// The disks that `drive` is on, by its letter. A Storage Space isn't on a disk of its own number,
/// so it has none here.
pub fn disks(drive: &Path) -> io::Result<Vec<Disk>> {
    let letter = crate::drive_dialogs::letter(drive)?;
    let numbers = disks_under(char::from(b'A' + letter as u8))?;
    let mut disks = rows(STORAGE, "SELECT * FROM MSFT_PhysicalDisk", disk)?;
    disks.retain(|disk| numbers.contains(&disk.number));
    for disk in &mut disks {
        if let Ok(device) = open_device(&format!("PhysicalDrive{}", disk.number), 0) {
            disk.nvme = nvme_log(&device);
            disk.celsius = (disk.nvme.and_then(|log| log.celsius)).or_else(|| celsius(&device));
        }
    }
    Ok(disks)
}

fn disk(row: &Row) -> Option<Disk> {
    // USB, a card, a virtual disk and a disk image: nothing asks these for their health.
    let silent = matches!(row.number(w!("BusType")), Some(7 | 12 | 13 | 14 | 15));
    Some(Disk {
        number: row.text(w!("DeviceId"))?.parse().ok()?,
        name: row.text(w!("FriendlyName")).unwrap_or_default(),
        // The other one is made up by Windows for NVMe drives. Older Windows has only that.
        serial: (row
            .text(w!("AdapterSerialNumber"))
            .filter(|serial| !serial.is_empty()))
        .or_else(|| row.text(w!("SerialNumber")))
        .unwrap_or_default(),
        rotational: match row.number(w!("MediaType")) {
            Some(3) => Some(true),
            Some(4 | 5) => Some(false),
            _ => None,
        },
        verdict: match row.number(w!("HealthStatus")) {
            Some(0) if !silent => Verdict::Healthy,
            Some(1) => Verdict::Warning,
            Some(2) => Verdict::Unhealthy,
            _ => Verdict::Unknown,
        },
        celsius: None,
        nvme: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_nvme_log_is_read() {
        let mut log = [0; LOG];
        log[0] = 0b101;
        log[1..3].copy_from_slice(&311u16.to_le_bytes());
        log[5] = 8;
        log[128..136].copy_from_slice(&9000u64.to_le_bytes());
        log[160] = 3;
        let expected = NvmeLog {
            critical: 0b101,
            celsius: Some(38),
            worn_percent: 8,
            power_on_hours: 9000,
            media_errors: 3,
        };
        assert_eq!(parse_log(&log), expected);
        log[143] = 1;
        assert_eq!(parse_log(&log).power_on_hours, u64::MAX);
    }

    /// Of the disk that Windows itself is on.
    #[test]
    fn the_disk_of_windows_is_found() {
        let disks = disks(Path::new(r"C:\")).unwrap();
        println!("{disks:#?}");
        assert!(!disks.is_empty() && disks.iter().all(|disk| !disk.name.is_empty()));
        assert!(super::disks(Path::new(r"C:\Windows")).is_err());
    }
}

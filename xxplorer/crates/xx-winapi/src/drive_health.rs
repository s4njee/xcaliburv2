//! Read Windows' health report for the disks backing a local mount point.

use std::fs::{File, OpenOptions};
use std::io;
use std::marker::PhantomData;
use std::mem::{offset_of, size_of};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr::{null, null_mut};

use windows::Win32::System::{
    Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoSetProxyBlanket, CoUninitialize, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
        RPC_C_IMP_LEVEL_IMPERSONATE,
    },
    Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE},
    Variant::{VARIANT, VT_BSTR, VT_I4, VT_UI2, VariantClear, VariantToUInt16},
    Wmi::{
        IWbemClassObject, IWbemLocator, IWbemServices, WBEM_FLAG_CONNECT_USE_MAX_WAIT,
        WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_GENERIC_FLAG_TYPE, WbemLocator,
    },
};
use windows::core::{BSTR, PCWSTR, w};
use windows_sys::Win32::Foundation::ERROR_MORE_DATA;
use windows_sys::Win32::Storage::FileSystem::{
    BusTypeFileBackedVirtual, BusTypeMmc, BusTypeNvme, BusTypeSd, BusTypeUsb, BusTypeVirtual,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetVolumeNameForVolumeMountPointW,
    IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    DISK_EXTENT, IOCTL_STORAGE_QUERY_PROPERTY, NVMeDataTypeLogPage, PropertyStandardQuery,
    ProtocolTypeNvme, STORAGE_PROTOCOL_DATA_DESCRIPTOR, STORAGE_PROTOCOL_SPECIFIC_DATA,
    StorageAdapterProtocolSpecificProperty, VOLUME_DISK_EXTENTS,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Healthy,
    Warning,
    Unhealthy,
    Unknown,
}

#[derive(Debug, PartialEq, Eq)]
pub struct DiskHealth {
    pub number: u32,
    pub name: String,
    pub serial: String,
    pub status: Status,
    pub nvme: Option<NvmeLog>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NvmeLog {
    pub critical: u8,
    pub celsius: Option<i16>,
    pub worn_percent: u8,
    pub power_on_hours: u64,
    pub media_errors: u64,
}

/// A local volume mount point, including a volume mounted in a folder. `None` for other paths.
/// An identified volume can have an empty disk list when Windows cannot report its backing disks.
pub fn at_mount(path: &Path) -> Option<Vec<DiskHealth>> {
    let volume = mount_volume(path)?;
    Some(read_health(&volume).unwrap_or_default())
}

pub(crate) fn mount_volume(path: &Path) -> Option<std::ffi::OsString> {
    if !path.is_absolute() || crate::volumes::is_remote(path) {
        return None;
    }
    let mut root = crate::names::verbatim(path);
    if root.contains(&0) {
        return None;
    }
    if root.last() != Some(&u16::from(b'\\')) {
        root.push(u16::from(b'\\'));
    }
    root.push(0);
    let mut name = [0; 64];
    // SAFETY: the mount path is NUL-terminated, and the output is a writable UTF-16 buffer.
    if unsafe {
        GetVolumeNameForVolumeMountPointW(root.as_ptr(), name.as_mut_ptr(), name.len() as u32)
    } == 0
    {
        return None;
    }
    let end = name.iter().position(|&unit| unit == 0)?;
    // A volume handle needs the GUID path without its final slash.
    let name = name[..end].strip_suffix(&[u16::from(b'\\')])?;
    Some(std::ffi::OsString::from_wide(name))
}

fn read_health(volume: &std::ffi::OsStr) -> io::Result<Vec<DiskHealth>> {
    let device = open_volume(volume)?;
    let numbers = disk_numbers(&device)?;
    let storage = Storage::connect().ok();
    let mut reports = Vec::with_capacity(numbers.len());
    for number in &numbers {
        let report = storage.as_ref().and_then(|storage| storage.disk(*number));
        let (mut disk, bus) = report.unwrap_or_else(|| {
            (
                DiskHealth {
                    number: *number,
                    name: format!("Disk {number}"),
                    serial: String::new(),
                    status: Status::Unknown,
                    nvme: None,
                },
                None,
            )
        });
        if bus.is_none_or(|bus| bus == BusTypeNvme)
            && let Ok(physical) =
                open_volume(std::ffi::OsStr::new(&format!(r"\\.\PhysicalDrive{number}")))
        {
            disk.nvme = nvme_log(&physical);
        }
        reports.push(disk);
    }
    if disk_numbers(&device)? != numbers {
        return Err(io::Error::other(
            "Windows changed the disks behind this volume",
        ));
    }
    Ok(reports)
}

const LOG_SIZE: usize = 512;

// Windows uses the same buffer for a property query and the descriptor it returns.
#[repr(C)]
struct ProtocolBuffer {
    property_or_version: u32,
    query_or_size: u32,
    protocol: STORAGE_PROTOCOL_SPECIFIC_DATA,
    data: [u8; LOG_SIZE],
}

fn nvme_log(disk: &File) -> Option<NvmeLog> {
    let mut buffer = ProtocolBuffer {
        property_or_version: StorageAdapterProtocolSpecificProperty as u32,
        query_or_size: PropertyStandardQuery as u32,
        protocol: STORAGE_PROTOCOL_SPECIFIC_DATA {
            ProtocolType: ProtocolTypeNvme,
            DataType: NVMeDataTypeLogPage as u32,
            ProtocolDataRequestValue: 2, // SMART / Health Information
            ProtocolDataOffset: size_of::<STORAGE_PROTOCOL_SPECIFIC_DATA>() as u32,
            ProtocolDataLength: LOG_SIZE as u32,
            ..Default::default()
        },
        data: [0; LOG_SIZE],
    };
    let raw = (&raw mut buffer).cast();
    let size = size_of::<ProtocolBuffer>() as u32;
    let mut written = 0;
    // SAFETY: this synchronous property query uses a live handle and a C-layout buffer. Windows
    // documents using this same writable buffer for the input query and output descriptor.
    let ok = unsafe {
        DeviceIoControl(
            disk.as_raw_handle(),
            IOCTL_STORAGE_QUERY_PROPERTY,
            raw,
            size,
            raw,
            size,
            &mut written,
            null_mut(),
        )
    };
    (ok != 0)
        .then(|| parse_protocol_log(&buffer, written))
        .flatten()
}

fn parse_protocol_log(buffer: &ProtocolBuffer, written: u32) -> Option<NvmeLog> {
    let descriptor = size_of::<STORAGE_PROTOCOL_DATA_DESCRIPTOR>() as u32;
    let protocol = buffer.protocol;
    if (written as usize) < offset_of!(ProtocolBuffer, data) + LOG_SIZE
        || buffer.property_or_version != descriptor
        || buffer.query_or_size < descriptor
        || protocol.ProtocolType != ProtocolTypeNvme
        || protocol.DataType != NVMeDataTypeLogPage as u32
        || protocol.ProtocolDataOffset as usize != size_of::<STORAGE_PROTOCOL_SPECIFIC_DATA>()
        || (protocol.ProtocolDataLength as usize) < LOG_SIZE
        || buffer.data.iter().all(|&byte| byte == 0)
    {
        return None;
    }
    let log = &buffer.data;
    let counter = |start| {
        let bytes = log[start..start + 16]
            .try_into()
            .expect("16-byte NVMe counter");
        u64::try_from(u128::from_le_bytes(bytes)).unwrap_or(u64::MAX)
    };
    let kelvin = u16::from_le_bytes([log[1], log[2]]);
    Some(NvmeLog {
        critical: log[0],
        celsius: (1..=1000).contains(&kelvin).then(|| kelvin as i16 - 273),
        worn_percent: log[5],
        power_on_hours: counter(128),
        media_errors: counter(160),
    })
}

pub(crate) fn open_volume(volume: &std::ffi::OsStr) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(0)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .open(volume)
}

#[repr(C)]
struct Extents<const N: usize> {
    count: u32,
    entries: [DISK_EXTENT; N],
}

pub(crate) fn disk_numbers(device: &File) -> io::Result<Vec<u32>> {
    // Even when two extents belong to the same disk, the driver returns each extent separately.
    let mut output = Box::new(Extents {
        count: 0,
        entries: [DISK_EXTENT::default(); 256],
    });
    let mut written = 0;
    // SAFETY: the variable-length Win32 layout is backed by this larger C-layout value.
    // The synchronous handle and writable output buffer are live for the whole call.
    let ok = unsafe {
        DeviceIoControl(
            device.as_raw_handle(),
            IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
            null(),
            0,
            (&raw mut *output).cast(),
            size_of::<Extents<256>>() as u32,
            &mut written,
            null_mut(),
        )
    };
    if ok == 0 {
        let error = io::Error::last_os_error();
        return Err(if error.raw_os_error() == Some(ERROR_MORE_DATA as i32) {
            io::Error::other("Windows reported more disk extents than can be displayed")
        } else {
            error
        });
    }
    let count = output.count as usize;
    let header = offset_of!(VOLUME_DISK_EXTENTS, Extents);
    if count > output.entries.len()
        || (written as usize) < header + count * size_of::<DISK_EXTENT>()
    {
        return Err(io::Error::other("Incomplete Windows disk extent response"));
    }
    let mut disks: Vec<_> = output.entries[..count]
        .iter()
        .map(|extent| extent.DiskNumber)
        .collect();
    disks.sort_unstable();
    disks.dedup();
    Ok(disks)
}

struct ComThread(PhantomData<*const ()>);

impl Drop for ComThread {
    fn drop(&mut self) {
        // SAFETY: connect constructed the guard after initializing COM on this thread.
        unsafe { CoUninitialize() };
    }
}

struct Storage {
    service: IWbemServices,
    _com: ComThread,
}

impl Storage {
    fn connect() -> windows::core::Result<Self> {
        // SAFETY: COM is initialized, used and released on this calling worker thread.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        let com = ComThread(PhantomData);
        // SAFETY: the namespace is local, with default credentials and no custom context.
        let service = unsafe {
            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
            let empty = BSTR::new();
            let service = locator.ConnectServer(
                &BSTR::from(r"ROOT\Microsoft\Windows\Storage"),
                &empty,
                &empty,
                &empty,
                WBEM_FLAG_CONNECT_USE_MAX_WAIT.0,
                &empty,
                None,
            )?;
            CoSetProxyBlanket(
                &service,
                RPC_C_AUTHN_WINNT,
                RPC_C_AUTHZ_NONE,
                PCWSTR::null(),
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            )?;
            service
        };
        Ok(Self { service, _com: com })
    }

    fn disk(&self, number: u32) -> Option<(DiskHealth, Option<i32>)> {
        let query = BSTR::from(format!(
            "SELECT FriendlyName, SerialNumber, BusType, HealthStatus FROM MSFT_Disk WHERE Number = {number}"
        ));
        let flags =
            WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0);
        let mut objects = [None];
        let mut returned = 0;
        // SAFETY: the query is built from a disk number, and the result slice and count are writable.
        unsafe {
            let rows = self
                .service
                .ExecQuery(&BSTR::from("WQL"), &query, flags, None)
                .ok()?;
            rows.Next(1500, &mut objects, &mut returned).ok().ok()?;
        }
        let disk = objects[0].as_ref()?;
        let name = Value::get(disk, w!("FriendlyName"))
            .and_then(|v| v.text())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| format!("Disk {number}"));
        let bus = Value::get(disk, w!("BusType"))
            .and_then(|v| v.number())
            .map(i32::from);
        // These providers can report a nominal healthy status without checking the hardware.
        let silent = [
            BusTypeUsb,
            BusTypeSd,
            BusTypeMmc,
            BusTypeVirtual,
            BusTypeFileBackedVirtual,
        ]
        .into_iter()
        .any(|kind| bus == Some(kind));
        let status = match Value::get(disk, w!("HealthStatus")).and_then(|v| v.number()) {
            Some(0) if !silent => Status::Healthy,
            Some(1) => Status::Warning,
            Some(2) => Status::Unhealthy,
            _ => Status::Unknown,
        };
        let serial = Value::get(disk, w!("SerialNumber"))
            .and_then(|v| v.text())
            .map(|value| value.trim().to_owned())
            .unwrap_or_default();
        Some((
            DiskHealth {
                number,
                name,
                serial,
                status,
                nvme: None,
            },
            bus,
        ))
    }
}

#[derive(Default)]
struct Value(VARIANT);

impl Value {
    fn get(disk: &IWbemClassObject, name: PCWSTR) -> Option<Self> {
        let mut value = Self::default();
        // SAFETY: name points to a static NUL-terminated property, and the variant is writable.
        unsafe { disk.Get(name, 0, &mut value.0, None, None).ok()? };
        Some(value)
    }

    fn text(&self) -> Option<String> {
        // SAFETY: WMI populated the variant. The string member is used only for VT_BSTR.
        unsafe {
            let value = &*self.0.Anonymous.Anonymous;
            (value.vt == VT_BSTR).then(|| value.Anonymous.bstrVal.to_string())
        }
    }

    fn number(&self) -> Option<u16> {
        // SAFETY: WMI populated the variant. Do not coerce an absent value into a healthy zero.
        unsafe {
            match self.0.Anonymous.Anonymous.vt {
                VT_I4 | VT_UI2 => VariantToUInt16(&self.0).ok(),
                _ => None,
            }
        }
    }
}

impl Drop for Value {
    fn drop(&mut self) {
        // SAFETY: WMI initialized the writable variant, whose allocations are freed here.
        let _ = unsafe { VariantClear(&mut self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvme_log_checks_descriptor_and_decodes_health_counters() {
        let descriptor = size_of::<STORAGE_PROTOCOL_DATA_DESCRIPTOR>() as u32;
        let written = size_of::<ProtocolBuffer>() as u32;
        let mut response = ProtocolBuffer {
            property_or_version: descriptor,
            query_or_size: descriptor,
            protocol: STORAGE_PROTOCOL_SPECIFIC_DATA {
                ProtocolType: ProtocolTypeNvme,
                DataType: NVMeDataTypeLogPage as u32,
                ProtocolDataOffset: size_of::<STORAGE_PROTOCOL_SPECIFIC_DATA>() as u32,
                ProtocolDataLength: LOG_SIZE as u32,
                ..Default::default()
            },
            data: [0; LOG_SIZE],
        };
        assert_eq!(parse_protocol_log(&response, written), None);
        response.data[0] = 0b101;
        response.data[1..3].copy_from_slice(&311u16.to_le_bytes());
        response.data[5] = 8;
        response.data[128..144].copy_from_slice(&9000u128.to_le_bytes());
        response.data[160..176].copy_from_slice(&3u128.to_le_bytes());
        let log = parse_protocol_log(&response, written).unwrap();
        assert_eq!(
            log,
            NvmeLog {
                critical: 5,
                celsius: Some(38),
                worn_percent: 8,
                power_on_hours: 9000,
                media_errors: 3
            }
        );
        assert_eq!(parse_protocol_log(&response, written - 1), None);
        response.data[143] = 1;
        assert_eq!(
            parse_protocol_log(&response, written)
                .unwrap()
                .power_on_hours,
            u64::MAX
        );
        response.protocol.ProtocolDataOffset += 1;
        assert_eq!(parse_protocol_log(&response, written), None);
    }

    #[test]
    fn only_local_mount_points_get_a_drive_report() {
        let root = format!("{}\\", std::env::var("SystemDrive").unwrap());
        assert!(mount_volume(Path::new(&root)).is_some());
        assert!(mount_volume(&Path::new(&root).join("Windows")).is_none());
        assert!(mount_volume(Path::new(r"\\test.invalid\share\")).is_none());
    }

    #[test]
    #[ignore = "uses this Windows machine's storage provider and a disk with a known status"]
    fn windows_reports_health_for_a_local_volume() {
        let root = std::env::var_os("XXPLORER_TEST_HEALTH_ROOT")
            .unwrap_or_else(|| format!("{}\\", std::env::var("SystemDrive").unwrap()).into());
        let disks = at_mount(Path::new(&root)).unwrap();
        assert!(!disks.is_empty());
        if std::env::var_os("XXPLORER_TEST_REQUIRE_NVME").is_some() {
            assert!(
                disks.iter().any(|disk| disk.nvme.is_some()),
                "expected a native NVMe log"
            );
        }
        for disk in disks {
            println!(
                "Disk {}: {:?}, NVMe log {:?}",
                disk.number, disk.status, disk.nvme
            );
            assert_ne!(disk.status, Status::Unknown);
        }
    }
}

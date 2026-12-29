//! Identify WinFsp drive letters from the driver's volume list and the DOS device table.

use std::cmp::Ordering;
use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
use std::path::{Component, Path, Prefix};
use std::ptr::{null, null_mut};

use windows_sys::Win32::{
    Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE, QueryDosDeviceW},
    System::{IO::DeviceIoControl, Registry::HKEY_LOCAL_MACHINE},
};

use crate::directory::rename::NameCase;
use crate::shell_new::Key;

// WinFsp's FSP_FSCTL_VOLUME_LIST, a buffered read of the existing device names.
// https://github.com/winfsp/winfsp/blob/v2.1/inc/winfsp/fsctl.h
const VOLUME_LIST: u32 = (9 << 16) | ((0x800 + b'L' as u32) << 2);

fn instance_id(path: &Path) -> Option<&str> {
    let id = path.file_name()?.to_str()?.strip_prefix("sxs.")?;
    (!id.is_empty()
        && id.len() <= 32
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte)))
    .then_some(id)
}

fn instances() -> Vec<String> {
    let mut found = vec![String::new()];
    // The 2.x installer records the active side-by-side instance directory.
    let key = if cfg!(target_pointer_width = "64") {
        r"SOFTWARE\WOW6432Node\WinFsp"
    } else {
        r"SOFTWARE\WinFsp"
    };
    let path = Key::open(HKEY_LOCAL_MACHINE, OsStr::new(key))
        .ok()
        .flatten()
        .and_then(|key| key.string(Some("SxsDir")).ok().flatten());
    if let Some(path) = path {
        let path = Path::new(&path);
        if let Some(id) = instance_id(path) {
            found.push(format!("+{id}"));
        }
        // A mount can outlive an upgrade. Include any older installations alongside
        // the current one, without following a remote installation path.
        if path.is_absolute()
            && matches!(path.components().next(), Some(Component::Prefix(prefix)) if
                matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            && !super::is_remote(path)
            && let Some(parent) = path.parent()
            && let Ok(entries) = std::fs::read_dir(parent)
        {
            for entry in entries.take(64).flatten() {
                if let Some(id) = instance_id(&entry.path()) {
                    let suffix = format!("+{id}");
                    if !found.contains(&suffix) {
                        found.push(suffix);
                    }
                }
            }
        }
    }
    found
}

fn device_volumes(device: &str) -> Vec<Vec<u16>> {
    // Opening the existing control device with no access flags neither starts the
    // driver nor contacts one of the user-mode filesystems it hosts.
    let Ok(handle) = OpenOptions::new()
        .access_mode(0)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(device)
    else {
        return Vec::new();
    };
    // The driver stores the byte capacity in a UNICODE_STRING (USHORT).
    let mut buffer = vec![0_u16; usize::from(u16::MAX) / size_of::<u16>()];
    let mut written = 0;
    // SAFETY: a synchronous query on a live handle. The only buffer is writable and
    // its byte capacity is supplied exactly.
    let ok = unsafe {
        DeviceIoControl(
            handle.as_raw_handle(),
            VOLUME_LIST,
            null(),
            0,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * size_of::<u16>()) as u32,
            &mut written,
            null_mut(),
        )
    };
    let written = written as usize;
    if ok == 0 || !written.is_multiple_of(2) || written / 2 > buffer.len() {
        return Vec::new();
    }
    buffer[..written / 2]
        .split_inclusive(|&unit| unit == 0)
        .filter_map(|name| name.strip_suffix(&[0]).filter(|name| !name.is_empty()))
        .map(<[u16]>::to_vec)
        .collect()
}

fn target_matches(target: &[u16], volumes: &[Vec<u16>]) -> bool {
    // QueryDosDevice may also return older definitions. Only the first is current.
    let Some(target) = target.split(|&unit| unit == 0).next() else {
        return false;
    };
    !target.is_empty()
        && volumes.iter().any(|name| {
            NameCase::Insensitive
                .compare(target, name)
                .is_ok_and(|result| result == Ordering::Equal)
        })
}

pub(super) fn drive_mask(letters: u32) -> u32 {
    let volumes: Vec<_> = instances()
        .into_iter()
        .flat_map(|suffix| {
            ["Disk", "Net"].into_iter().flat_map(move |kind| {
                device_volumes(&format!(r"\\?\GLOBALROOT\Device\WinFsp.{kind}{suffix}"))
            })
        })
        .collect();
    if volumes.is_empty() {
        return 0;
    }
    (0..26_u8)
        .filter(|&bit| letters & (1 << bit) != 0)
        .fold(0, |found, bit| {
            let name = [u16::from(b'A' + bit), u16::from(b':'), 0];
            let mut target = [0_u16; 1024];
            // SAFETY: the name is terminated and the result holds the specified UTF-16 units.
            let count =
                unsafe { QueryDosDeviceW(name.as_ptr(), target.as_mut_ptr(), target.len() as u32) };
            if count != 0 && target_matches(&target[..count as usize], &volumes) {
                found | (1 << bit)
            } else {
                found
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_live_dos_definition_is_matched() {
        let volume = r"\Device\Volume{67100889-13f7-11ed-861d-f52a2b651c9a}\server\share";
        let volumes = vec![volume.encode_utf16().collect()];
        let current: Vec<_> = format!("{}\0", volume.to_ascii_uppercase())
            .encode_utf16()
            .collect();
        assert!(target_matches(&current, &volumes));
        let replaced: Vec<_> = format!("\\Device\\HarddiskVolume1\0{volume}\0\0")
            .encode_utf16()
            .collect();
        assert!(!target_matches(&replaced, &volumes));
        let different_share: Vec<_> = format!("{volume}2\0").encode_utf16().collect();
        assert!(!target_matches(&different_share, &volumes));
    }

    #[test]
    fn only_an_instance_name_becomes_part_of_a_device_path() {
        assert_eq!(
            instance_id(Path::new(r"C:\WinFsp\SxS\sxs.20250605T152800Z\")),
            Some("20250605T152800Z")
        );
        assert_eq!(instance_id(Path::new(r"C:\WinFsp\SxS\sxs.*")), None);
        assert_eq!(instance_id(Path::new(r"C:\WinFsp\SxS")), None);
        assert_eq!(instance_id(Path::new(r"C:\WinFsp\SxS\sxs.")), None);
    }
}

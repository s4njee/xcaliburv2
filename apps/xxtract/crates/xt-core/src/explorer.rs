//! Per-user visibility of the commands in the Windows 11 Explorer menu.

use std::{io, ptr};
use windows_sys::Win32::{
    Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
        ERROR_UNSUPPORTED_TYPE, WIN32_ERROR,
    },
    Storage::Packaging::Appx::GetCurrentPackageFullName,
    System::Registry::{
        HKEY_CURRENT_USER, REG_DWORD, RRF_RT_REG_DWORD, RegGetValueW, RegSetKeyValueW,
    },
};

// Shared with assets/windows/explorer/command.cpp.
const KEY: &str = r"Software\dev.xxtract.Xxtract\Explorer";
const VALUE: &str = "DisabledCommands";

#[derive(Clone, Copy)]
#[repr(u8)]
pub enum ExplorerCommand {
    Open,
    ExtractHere,
    ExtractToFolder,
    ChooseDestination,
    Test,
    Add,
    AddZip,
    Add7z,
    Checksums,
}

const CHECKSUM_PREFERENCE: u32 = 1 << 30;
const CHECKSUM_BIT: u32 = 1 << ExplorerCommand::Checksums as u8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExplorerCommands(u32);

impl Default for ExplorerCommands {
    fn default() -> Self {
        Self(CHECKSUM_BIT)
    }
}

impl ExplorerCommands {
    pub fn load() -> io::Result<Self> {
        Ok(Self::configured()?.unwrap_or_default())
    }

    /// Return the user's saved choice, including an explicitly enabled menu.
    pub fn configured() -> io::Result<Option<Self>> {
        Self::read_key(KEY)
    }

    pub fn hidden() -> Self {
        Self(!CHECKSUM_PREFERENCE)
    }

    pub fn save(self) -> io::Result<()> {
        self.write_key(KEY)
    }

    pub fn enabled(self, command: ExplorerCommand) -> bool {
        self.0 & (1 << command as u8) == 0
    }

    pub fn toggle(&mut self, command: ExplorerCommand) {
        self.0 ^= 1 << command as u8;
    }

    fn read_key(key: &str) -> io::Result<Option<Self>> {
        let mut mask = 0u32;
        let mut size = size_of::<u32>() as u32;
        // SAFETY: The strings are NUL-terminated and the output buffer has size bytes.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                wide(key).as_ptr(),
                wide(VALUE).as_ptr(),
                RRF_RT_REG_DWORD,
                ptr::null_mut(),
                ptr::from_mut(&mut mask).cast(),
                &mut size,
            )
        };
        match status {
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_UNSUPPORTED_TYPE => Ok(None),
            ERROR_SUCCESS => {
                // Old installs stored only the original eight command switches.
                if mask & CHECKSUM_PREFERENCE == 0 {
                    mask |= CHECKSUM_BIT;
                }
                Ok(Some(Self(mask & !CHECKSUM_PREFERENCE)))
            }
            error => Err(registry_error(error)),
        }
    }

    fn write_key(self, key: &str) -> io::Result<()> {
        let mask = self.0 | CHECKSUM_PREFERENCE;
        // SAFETY: The strings are NUL-terminated and the input is one DWORD.
        let status = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                wide(key).as_ptr(),
                wide(VALUE).as_ptr(),
                REG_DWORD,
                ptr::from_ref(&mask).cast(),
                size_of::<u32>() as u32,
            )
        };
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(registry_error(status))
        }
    }
}

pub fn has_package_identity() -> bool {
    let mut length = 0;
    // SAFETY: With a zero length this call only reports whether a package name exists.
    (unsafe { GetCurrentPackageFullName(&mut length, ptr::null_mut()) as u32 })
        == ERROR_INSUFFICIENT_BUFFER
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn registry_error(code: WIN32_ERROR) -> io::Error {
    io::Error::from_raw_os_error(code as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Registry::RegDeleteTreeW;

    #[test]
    fn explorer_preferences_round_trip_in_an_isolated_user_key() {
        let scratch = tempfile::tempdir().unwrap();
        let key = format!(
            r"Software\xxtract-registration-tests\{}",
            scratch.path().file_name().unwrap().to_string_lossy()
        );
        struct Cleanup(Vec<u16>);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                // SAFETY: Only this test's freshly generated subkey is removed.
                unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, self.0.as_ptr()) };
            }
        }
        let _cleanup = Cleanup(wide(&key));
        assert_eq!(ExplorerCommands::read_key(&key).unwrap(), None);
        let mut commands = ExplorerCommands::default();
        commands.toggle(ExplorerCommand::ExtractHere);
        commands.toggle(ExplorerCommand::Add7z);
        assert!(!commands.enabled(ExplorerCommand::Checksums));
        commands.write_key(&key).unwrap();
        let mut reloaded = ExplorerCommands::read_key(&key).unwrap().unwrap();
        assert!(!reloaded.enabled(ExplorerCommand::Checksums));
        assert!(!reloaded.enabled(ExplorerCommand::ExtractHere));
        assert!(!reloaded.enabled(ExplorerCommand::Add7z));
        assert!(reloaded.enabled(ExplorerCommand::Open));
        reloaded.toggle(ExplorerCommand::ExtractHere);
        reloaded.toggle(ExplorerCommand::Add7z);
        reloaded.write_key(&key).unwrap();
        assert_eq!(
            ExplorerCommands::read_key(&key).unwrap(),
            Some(ExplorerCommands::default())
        );
        reloaded.toggle(ExplorerCommand::Checksums);
        reloaded.write_key(&key).unwrap();
        assert!(
            ExplorerCommands::read_key(&key)
                .unwrap()
                .unwrap()
                .enabled(ExplorerCommand::Checksums)
        );
        ExplorerCommands::hidden().write_key(&key).unwrap();
        let hidden = ExplorerCommands::read_key(&key).unwrap().unwrap();
        assert_eq!(hidden, ExplorerCommands::hidden());
        assert!(!hidden.enabled(ExplorerCommand::Open));
        assert!(!hidden.enabled(ExplorerCommand::Add7z));
    }
}

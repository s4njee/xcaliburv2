//! Query-only Windows Restart Manager session. Never closes or restarts another process.

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::{io, ptr};
use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
use windows_sys::Win32::System::RestartManager::{
    CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RmEndSession, RmGetList, RmRegisterResources,
    RmStartSession,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LockHolder {
    pub process_id: u32,
    pub application: Option<OsString>,
    pub service: Option<OsString>,
}

struct Session(u32);

impl Session {
    fn start() -> io::Result<Self> {
        let mut handle = 0;
        let mut key = [0; CCH_RM_SESSION_KEY as usize + 1];
        // SAFETY: both outputs are writable, with the documented session key capacity.
        let status = unsafe { RmStartSession(&mut handle, 0, key.as_mut_ptr()) };
        check(status)?;
        Ok(Self(handle))
    }

    fn register(&self, path: &Path) -> io::Result<()> {
        let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        let filename = path.as_ptr();
        // SAFETY: one live, NUL-terminated resource path, with no process or service inputs.
        check(unsafe { RmRegisterResources(self.0, 1, &filename, 0, ptr::null(), 0, ptr::null()) })
    }

    fn list(&self) -> io::Result<Vec<LockHolder>> {
        const MAX_HOLDERS: u32 = 256;
        let mut list = Vec::<RM_PROCESS_INFO>::new();
        for _ in 0..4 {
            let mut needed = 0;
            let mut count = list.len() as u32;
            let mut reboot_reasons = 0;
            let buffer = if count == 0 {
                ptr::null_mut()
            } else {
                list.as_mut_ptr()
            };
            // SAFETY: out-parameters are writable and the array, when non-null, contains
            // exactly the reported capacity in initialized native process-info records.
            let status =
                unsafe { RmGetList(self.0, &mut needed, &mut count, buffer, &mut reboot_reasons) };
            if status == ERROR_MORE_DATA && needed > list.len() as u32 && needed <= MAX_HOLDERS {
                list.resize(needed as usize, RM_PROCESS_INFO::default());
                continue;
            }
            check(status)?;
            let records = list.get(..count as usize).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Restart Manager returned an invalid count",
                )
            })?;
            return Ok(records
                .iter()
                .filter(|record| record.Process.dwProcessId != 0)
                .map(|record| LockHolder {
                    process_id: record.Process.dwProcessId,
                    application: name(&record.strAppName),
                    service: name(&record.strServiceShortName),
                })
                .collect());
        }
        Err(io::Error::from_raw_os_error(ERROR_MORE_DATA as i32))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: the successful start created this session, which only this guard ends.
        unsafe { RmEndSession(self.0) };
    }
}

fn check(status: u32) -> io::Result<()> {
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}

fn name(raw: &[u16]) -> Option<OsString> {
    let end = raw.iter().position(|&unit| unit == 0).unwrap_or(raw.len());
    (end != 0).then(|| OsString::from_wide(&raw[..end]))
}

pub(crate) fn lock_holders(path: &Path) -> io::Result<Vec<LockHolder>> {
    let session = Session::start()?;
    session.register(path)?;
    session.list()
}

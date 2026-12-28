//! Which programs have more rights than this one, as those started as administrator do.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{from_mut, null_mut};

use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, HANDLE, POINT};
use windows_sys::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_ACCESS_MASK,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenIntegrityLevel,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetWindowThreadProcessId, WindowFromPoint,
};

/// The program whose window is under the pointer.
pub(crate) fn program_under_pointer() -> Option<u32> {
    let mut at = POINT { x: 0, y: 0 };
    let mut program = 0;
    // SAFETY: both structures are writable, and a window that is gone by now is refused.
    unsafe {
        if GetCursorPos(&mut at) == 0 {
            return None;
        }
        let window = WindowFromPoint(at);
        if window.is_null() || GetWindowThreadProcessId(window, &mut program) == 0 {
            return None;
        }
    }
    Some(program)
}

/// Whether Windows keeps our messages, and so our drops, from `program`. No when unsure.
pub(crate) fn has_more_than_us(program: u32) -> bool {
    // SAFETY: the pseudo handle is this process itself.
    let Ok(ours) = (unsafe { level(GetCurrentProcess()) }) else {
        return false;
    };
    // SAFETY: it takes a number, and the handle is new and ours alone.
    let process = unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, program);
        if process.is_null() {
            return false;
        }
        OwnedHandle::from_raw_handle(process)
    };
    // SAFETY: the handle is open.
    match unsafe { level(process.as_raw_handle()) } {
        Ok(theirs) => theirs > ours,
        // Windows shows us the process but not its rights: an administrator's, of the same person.
        Err(error) => error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32),
    }
}

/// # Safety
///
/// `process` is open.
unsafe fn token(process: HANDLE, access: TOKEN_ACCESS_MASK) -> io::Result<OwnedHandle> {
    let mut token = null_mut();
    // SAFETY: the caller's handle is open, and the new one is ours alone.
    unsafe {
        if OpenProcessToken(process, access, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(OwnedHandle::from_raw_handle(token))
    }
}

/// Its integrity level: 0x2000 for most programs, 0x3000 for an administrator's.
///
/// # Safety
///
/// `process` is open.
unsafe fn level(process: HANDLE) -> io::Result<u32> {
    // A label and its short identifier, aligned for both.
    let mut buffer = [0_u64; 16];
    let mut length = 0;
    // SAFETY: the caller's handle is open. The buffer is writable and says its size, and what
    // Windows wrote there points into it.
    unsafe {
        let token = token(process, TOKEN_QUERY)?;
        if GetTokenInformation(
            token.as_raw_handle(),
            TokenIntegrityLevel,
            from_mut(&mut buffer).cast(),
            size_of_val(&buffer) as u32,
            &mut length,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let sid = (*buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let last = u32::from(*GetSidSubAuthorityCount(sid)).saturating_sub(1);
        Ok(*GetSidSubAuthority(sid, last))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use windows_sys::Win32::Security::{
        CreateWellKnownSid, SID_AND_ATTRIBUTES, SetTokenInformation, TOKEN_ADJUST_DEFAULT,
        WinLowLabelSid,
    };
    use windows_sys::Win32::System::SystemServices::SE_GROUP_INTEGRITY;

    /// This process gives up rights, for good.
    fn lower_ourselves() {
        let mut sid = [0_u64; 16];
        let mut length = size_of_val(&sid) as u32;
        // SAFETY: the buffer is writable, says its size and outlives the label that points to it.
        unsafe {
            let sid = from_mut(&mut sid).cast();
            assert_ne!(
                CreateWellKnownSid(WinLowLabelSid, null_mut(), sid, &mut length),
                0
            );
            let label = TOKEN_MANDATORY_LABEL {
                Label: SID_AND_ATTRIBUTES {
                    Sid: sid,
                    Attributes: SE_GROUP_INTEGRITY as u32,
                },
            };
            let token = token(GetCurrentProcess(), TOKEN_ADJUST_DEFAULT).unwrap();
            let done = SetTokenInformation(
                token.as_raw_handle(),
                TokenIntegrityLevel,
                (&raw const label).cast(),
                size_of_val(&label) as u32 + length,
            );
            assert_ne!(done, 0, "{}", io::Error::last_os_error());
        }
    }

    /// The test's own process has more rights than the one it starts, which gives some up.
    #[test]
    fn a_program_with_more_rights_is_known() {
        const PARENT: &str = "XX_WINAPI_RIGHTS_PARENT";
        if let Ok(parent) = std::env::var(PARENT) {
            let parent = parent.parse().unwrap();
            assert!(!has_more_than_us(parent), "the same rights");
            lower_ourselves();
            assert!(has_more_than_us(parent), "more rights");
            assert!(!has_more_than_us(std::process::id()));
            assert!(!has_more_than_us(u32::MAX), "no such program");
            return;
        }
        let name = "rights::tests::a_program_with_more_rights_is_known";
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .env(PARENT, std::process::id().to_string())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&child.stderr);
        assert!(child.status.success(), "{said}");
        assert!(String::from_utf8_lossy(&child.stdout).contains("1 passed"));
    }

    #[test]
    fn some_program_is_under_the_pointer() {
        // The desktop is one too. A session without a pointer has none.
        if let Some(program) = program_under_pointer() {
            assert!(crate::processes::names().unwrap().contains_key(&program));
        }
    }
}

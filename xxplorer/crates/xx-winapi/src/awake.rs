//! Keep the computer from going to sleep by itself while long work runs. The screen may still
//! turn off.

use std::io;
use std::os::windows::io::{FromRawHandle, OwnedHandle};

use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::System::Power::{
    PowerCreateRequest, PowerRequestSystemRequired, PowerSetRequest,
};
use windows_sys::Win32::System::Threading::{
    POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
};

/// Until what this returns is dropped. `why` is shown by `powercfg /requests`.
pub fn stay_awake(why: &str) -> io::Result<OwnedHandle> {
    let mut why: Vec<u16> = why.encode_utf16().chain([0]).collect();
    let reason = REASON_CONTEXT {
        // POWER_REQUEST_CONTEXT_VERSION
        Version: 0,
        Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
        Reason: REASON_CONTEXT_0 {
            SimpleReasonString: why.as_mut_ptr(),
        },
    };
    // SAFETY: the reason and its string live until the call returns, which copies them. The
    // handle is new and only ours.
    let request = unsafe {
        let request = PowerCreateRequest(&reason);
        if request.is_null() || request == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        OwnedHandle::from_raw_handle(request)
    };
    use std::os::windows::io::AsRawHandle;
    // SAFETY: a live power request.
    if unsafe { PowerSetRequest(request.as_raw_handle(), PowerRequestSystemRequired) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(request)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_request_is_granted_and_ends() {
        drop(super::stay_awake("xxplorer's tests").unwrap());
    }
}

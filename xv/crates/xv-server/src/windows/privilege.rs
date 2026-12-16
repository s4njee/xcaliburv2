use std::ffi::OsStr;
use std::mem::{size_of, size_of_val};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, IsValidSid,
    SECURITY_MAX_SID_SIZE, TOKEN_ELEVATION, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenElevation,
    TokenIntegrityLevel,
};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, INFINITE, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{
    SEE_MASK_NO_CONSOLE, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId, SW_SHOWNORMAL,
};
use windows::core::{PCWSTR, w};

use super::{user_desktop, wide_name};

fn query_token(process: HANDLE) -> Result<OwnedHandle> {
    let mut token = HANDLE::default();
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }
        .context("opening the Windows process token")?;
    // OpenProcessToken transfers ownership of the returned handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(token.0) })
}

pub fn is_elevated() -> Result<bool> {
    let token = query_token(unsafe { GetCurrentProcess() })?;
    let mut elevation = TOKEN_ELEVATION::default();
    let mut size = 0;
    unsafe {
        GetTokenInformation(
            HANDLE(token.as_raw_handle()),
            TokenElevation,
            Some((&raw mut elevation).cast()),
            size_of_val(&elevation) as u32,
            &mut size,
        )
    }
    .context("reading the Windows token elevation")?;
    Ok(elevation.TokenIsElevated != 0)
}

pub fn current_input_integrity() -> Result<u32> {
    input_integrity(unsafe { GetCurrentProcess() })
}

fn input_integrity(process: HANDLE) -> Result<u32> {
    const WORDS: usize = (size_of::<TOKEN_MANDATORY_LABEL>() + SECURITY_MAX_SID_SIZE as usize)
        .div_ceil(size_of::<usize>());
    let token = query_token(process)?;
    let mut buffer = [0usize; WORDS];
    let mut size = 0;
    unsafe {
        GetTokenInformation(
            HANDLE(token.as_raw_handle()),
            TokenIntegrityLevel,
            Some(buffer.as_mut_ptr().cast()),
            size_of_val(&buffer) as u32,
            &mut size,
        )
    }
    .context("reading the Windows token integrity")?;
    ensure!(
        size as usize >= size_of::<TOKEN_MANDATORY_LABEL>(),
        "Windows returned an incomplete integrity label"
    );
    // The buffer is aligned for TOKEN_MANDATORY_LABEL. Windows stores the
    // SID in the same buffer, which remains live for the following calls.
    let sid = unsafe { (*buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid };
    ensure!(
        !sid.0.is_null() && unsafe { IsValidSid(sid).as_bool() },
        "Windows returned an invalid integrity SID"
    );
    let count = unsafe { *GetSidSubAuthorityCount(sid) };
    ensure!(count > 0, "Windows returned an empty integrity SID");
    Ok(unsafe { *GetSidSubAuthority(sid, u32::from(count - 1)) })
}

/// The foreground window on the user's desktop when its integrity is higher
/// than the process sending input. Windows does not report this cause from SendInput.
pub fn blocked_foreground_window(sender_integrity: u32) -> Result<Option<String>> {
    if !user_desktop() {
        return Ok(None);
    }
    let window = unsafe { GetForegroundWindow() };
    if window.0.is_null() {
        return Ok(None);
    }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    if pid == 0 {
        return Ok(None);
    }

    let mut text = [0u16; 512];
    let title = if unsafe { GetWindowTextW(window, &mut text) } > 0 {
        wide_name(&text)
    } else if unsafe { GetClassNameW(window, &mut text) } > 0 {
        wide_name(&text)
    } else {
        format!("window in process {pid}")
    };
    let integrity = (|| {
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }?;
        // OpenProcess returns an owned handle, unlike GetCurrentProcess.
        let process = unsafe { OwnedHandle::from_raw_handle(process.0) };
        input_integrity(HANDLE(process.as_raw_handle()))
    })();

    let mut current_pid = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut current_pid)) };
    if pid != current_pid || unsafe { GetForegroundWindow() } != window || !user_desktop() {
        return Ok(None);
    }
    let integrity =
        integrity.with_context(|| format!("cannot check input integrity for {title:?}"))?;
    Ok((integrity > sender_integrity).then_some(title))
}

/// Reruns the program through the Windows consent prompt. The caller waits
/// for the child and propagates its normal command exit code.
pub fn relaunch_elevated(args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Result<u32> {
    super::require_user_desktop()?;
    run_as_admin(
        &std::env::current_exe().context("locating the xv executable")?,
        args,
        true,
    )
}

pub(super) fn run_as_admin(
    program: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    inherit_console: bool,
) -> Result<u32> {
    let executable = wide_arg(program.as_os_str());
    let cwd = wide_arg(std::env::current_dir()?.as_os_str());
    let parameters = command_line(args);
    let mut flags = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
    if inherit_console {
        flags |= SEE_MASK_NO_CONSOLE;
    }
    let mut launch = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: flags,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(executable.as_ptr()),
        lpDirectory: PCWSTR(cwd.as_ptr()),
        lpParameters: PCWSTR(parameters.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut launch) }
        .context("Windows did not start the process with administrator access")?;
    ensure!(
        !launch.hProcess.is_invalid(),
        "Windows returned no process handle"
    );
    let process = unsafe { OwnedHandle::from_raw_handle(launch.hProcess.0) };
    let handle = HANDLE(process.as_raw_handle());
    ensure!(
        unsafe { WaitForSingleObject(handle, INFINITE) } == WAIT_OBJECT_0,
        "could not wait for the elevated process"
    );
    let mut status = 0;
    unsafe { GetExitCodeProcess(handle, &mut status) }?;
    Ok(status)
}

pub(super) fn system_powershell() -> Result<PathBuf> {
    let mut directory = [0u16; 260];
    let len = unsafe { GetSystemDirectoryW(Some(&mut directory)) } as usize;
    ensure!(
        (1..directory.len()).contains(&len),
        "Windows system directory is unavailable"
    );
    let directory = std::ffi::OsString::from_wide(&directory[..len]);
    Ok(PathBuf::from(directory).join(r"WindowsPowerShell\v1.0\powershell.exe"))
}

fn wide_arg(arg: &OsStr) -> Vec<u16> {
    arg.encode_wide().chain([0]).collect()
}

fn command_line(args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Vec<u16> {
    let mut command = Vec::new();
    const QUOTE: u16 = b'"' as u16;
    const BACKSLASH: u16 = b'\\' as u16;
    for arg in args {
        if !command.is_empty() {
            command.push(b' ' as u16);
        }
        command.push(QUOTE);
        let mut backslashes = 0;
        for unit in arg.as_ref().encode_wide() {
            if unit == BACKSLASH {
                backslashes += 1;
                continue;
            }
            let count = if unit == QUOTE {
                2 * backslashes + 1
            } else {
                backslashes
            };
            command.extend(std::iter::repeat_n(BACKSLASH, count));
            command.push(unit);
            backslashes = 0;
        }
        command.extend(std::iter::repeat_n(BACKSLASH, 2 * backslashes));
        command.push(QUOTE);
    }
    command.push(0);
    command
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::UI::Shell::CommandLineToArgvW;

    #[test]
    fn elevation_arguments_round_trip_through_windows() {
        let args = [
            std::ffi::OsString::from("server"),
            "--elevated".into(),
            "".into(),
            r"C:\Program Files\xv test\".into(),
            r#"東京 "quote" slash\\"end & | %"#.into(),
            std::ffi::OsString::from_wide(&[0xd800]),
        ];
        let command = command_line(
            std::iter::once(OsStr::new("xv.exe")).chain(args.iter().map(|arg| arg.as_os_str())),
        );
        let mut count = 0;
        let parsed = unsafe { CommandLineToArgvW(PCWSTR(command.as_ptr()), &mut count) };
        assert!(!parsed.is_null());
        let actual = unsafe { std::slice::from_raw_parts(parsed, count as usize) }
            .iter()
            .skip(1)
            .map(|arg| std::ffi::OsString::from_wide(unsafe { arg.as_wide() }))
            .collect::<Vec<_>>();
        unsafe { LocalFree(Some(HLOCAL(parsed.cast()))) };
        assert_eq!(actual, args);
    }

    #[test]
    fn reads_current_and_opened_process_integrity() -> Result<()> {
        let current = current_input_integrity()?;
        let process =
            unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, std::process::id()) }?;
        let process = unsafe { OwnedHandle::from_raw_handle(process.0) };
        assert_eq!(current, input_integrity(HANDLE(process.as_raw_handle()))?);
        assert!(current > 0);
        assert_eq!(is_elevated()?, current >= 0x3000);
        Ok(())
    }
}

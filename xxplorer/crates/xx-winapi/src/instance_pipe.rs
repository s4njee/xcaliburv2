//! WIN-S01 local IPC transport. The listener is scoped to the process's logon SID, its account
//! and its Windows session. The app-level protocol and the UI stay outside this module.
//!
//! The logon SID isn't enough: a program started with "Run as different user" has the one of
//! whoever started it. So each end looks at the account of the other: the listener at the
//! client's token, the client at the owner of the pipe, which only the account itself can be.

use std::{
    ffi::c_void,
    io,
    mem::{size_of, size_of_val},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER, ERROR_IO_PENDING, ERROR_PIPE_BUSY,
        ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE, LocalFree, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT,
        },
        GetTokenInformation, OWNER_SECURITY_INFORMATION, PSID, RevertToSelf, SECURITY_ATTRIBUTES,
        TOKEN_GROUPS, TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TOKEN_USER, TokenLogonSid,
        TokenSessionId, TokenUser,
    },
    Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_READ_ATTRIBUTES,
        FILE_READ_DATA, FILE_WRITE_DATA, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, READ_CONTROL, ReadFile,
        SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, SYNCHRONIZE, WriteFile,
    },
    System::{
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientSessionId,
            GetNamedPipeServerProcessId, GetNamedPipeServerSessionId, ImpersonateNamedPipeClient,
            PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
            WaitNamedPipeW,
        },
        Threading::{
            CreateEventW, GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken,
            ResetEvent, WaitForSingleObject,
        },
    },
    UI::WindowsAndMessaging::AllowSetForegroundWindow,
};
use windows_sys::core::BOOL;

pub const MAX_FRAME: usize = 1024 * 1024;
const ACK: u8 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Service {
    Browser,
    DiskUsage,
}

pub struct Endpoint {
    name: Vec<u16>,
    user: String,
    logon: String,
    session: u32,
}

impl Endpoint {
    pub fn current(service: Service) -> io::Result<Self> {
        Self::build(service, None)
    }

    /// An isolated name for integration tests. It uses the same local security boundary.
    pub fn isolated(service: Service, key: u64) -> io::Result<Self> {
        Self::build(service, Some(key))
    }

    fn build(service: Service, key: Option<u64>) -> io::Result<Self> {
        let mut token = ptr::null_mut();
        // SAFETY: GetCurrentProcess is a live pseudo handle, and token is a writable output.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = owned(token)?;
        let user = token_data(&token, TokenUser)?;
        let logon = token_data(&token, TokenLogonSid)?;
        let session = token_data(&token, TokenSessionId)?;
        if size_of_val(user.as_slice()) < size_of::<TOKEN_USER>()
            || size_of_val(logon.as_slice()) < size_of::<TOKEN_GROUPS>()
            || size_of_val(session.as_slice()) < size_of::<u32>()
        {
            return Err(invalid("Missing Windows token data"));
        }
        // SAFETY: the aligned buffers contain the requested C layouts. The token APIs put
        // the validated SID data in the buffers and these allocations remain live.
        let (user, logon, session) = unsafe {
            let user = &*user.as_ptr().cast::<TOKEN_USER>();
            let logon = &*logon.as_ptr().cast::<TOKEN_GROUPS>();
            let session = *session.as_ptr().cast::<u32>();
            if logon.GroupCount != 1 {
                return Err(invalid("Expected one Windows logon SID"));
            }
            // Keep the token buffers live while converting their embedded pointers.
            (
                sid_string(user.User.Sid)?,
                sid_string(logon.Groups[0].Sid)?,
                session,
            )
        };
        let app = match service {
            Service::Browser => "browser",
            Service::DiskUsage => "disk-usage",
        };
        let test = key.map_or_else(String::new, |key| format!(".test-{key:016x}"));
        let name = wide(&format!(
            r"\\.\pipe\xxplorer.s01.{app}.{session}.{user}.{logon}{test}"
        ));
        if name.len() > 256 {
            return Err(invalid("Windows activation pipe name is too long"));
        }
        Ok(Self {
            name,
            user,
            logon,
            session,
        })
    }

    /// Reserve the service name. A second listener is never accepted.
    pub fn listen(&self) -> io::Result<Listener> {
        // OWNER RIGHTS removes the account owner's implicit write-DACL access when
        // that same account is running under a different logon SID. The owner is named, or an
        // administrator's would be the Administrators group.
        let sddl = wide(&format!(
            "O:{}D:P(A;;GA;;;{})(A;;RC;;;OW)",
            self.user, self.logon
        ));
        let mut sd = ptr::null_mut();
        // SAFETY: sddl is NUL-terminated and sd is writable. The returned LocalAlloc data is
        // held through CreateNamedPipeW and then released.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let sd = LocalAllocation(sd);
        let security = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: 0,
        };
        // SAFETY: the pipe name and security attributes remain live for the synchronous call.
        let raw = unsafe {
            CreateNamedPipeW(
                self.name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                32 * 1024,
                32 * 1024,
                0,
                &security,
            )
        };
        Ok(Listener {
            pipe: owned(raw)?,
            user: self.user.clone(),
            session: self.session,
        })
    }

    /// A contested name is not proof of a running peer. The caller must connect and
    /// receive a valid protocol reply before treating the request as forwarded.
    pub fn reserve(&self) -> io::Result<Option<Listener>> {
        match self.listen() {
            Ok(listener) => Ok(Some(listener)),
            Err(error)
                if error.raw_os_error().is_some_and(|code| {
                    code == ERROR_PIPE_BUSY as i32 || code == ERROR_ACCESS_DENIED as i32
                }) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub fn request(
        &self,
        request: &[u8],
        timeout: Duration,
        foreground: bool,
    ) -> io::Result<Vec<u8>> {
        check_length(request.len())?;
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or_else(|| invalid("Invalid pipe timeout"))?;
        let handle = self.connect(deadline)?;
        let raw = handle.as_raw_handle();
        let mut session = 0;
        // SAFETY: raw is the live connected pipe, session is writable.
        if unsafe { GetNamedPipeServerSessionId(raw, &mut session) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if session != self.session {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "A different Windows session owns the pipe",
            ));
        }
        if pipe_owner(raw)? != self.user {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "A different account owns the pipe",
            ));
        }
        if foreground {
            let mut pid = 0;
            // SAFETY: query the live peer on this connection, and grant only its specific PID.
            // Windows may refuse if the caller doesn't currently own the foreground.
            unsafe {
                if GetNamedPipeServerProcessId(raw, &mut pid) != 0 && pid != 0 && pid != u32::MAX {
                    AllowSetForegroundWindow(pid);
                }
            }
        }

        let mut io = Transfer::new(raw, deadline)?;
        io.write_frame(request)?;
        let answer = io.read_frame()?;
        io.write_all(&[ACK])?;
        Ok(answer)
    }

    fn connect(&self, deadline: Instant) -> io::Result<OwnedHandle> {
        loop {
            // SAFETY: the endpoint name is NUL-terminated. Connecting doesn't grant the
            // server permission to impersonate us above identification level.
            let raw = unsafe {
                CreateFileW(
                    self.name.as_ptr(),
                    FILE_READ_DATA
                        | FILE_WRITE_DATA
                        | FILE_READ_ATTRIBUTES
                        | READ_CONTROL
                        | SYNCHRONIZE,
                    0,
                    ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    ptr::null_mut(),
                )
            };
            match owned(raw) {
                Ok(handle) => return Ok(handle),
                Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                    // SAFETY: no borrowed buffers except the live NUL-terminated name.
                    if unsafe { WaitNamedPipeW(self.name.as_ptr(), remaining_ms(deadline)?) } == 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Err(error) => return Err(error),
            }
        }
    }
}

pub struct Listener {
    pipe: OwnedHandle,
    user: String,
    session: u32,
}

impl Listener {
    /// Wait briefly for a connection, then service at most one bounded request.
    /// False means an idle poll. A failed peer is disconnected before another poll.
    pub fn serve_next(
        &mut self,
        poll: Duration,
        response_timeout: Duration,
        handle: impl FnOnce(&[u8]) -> io::Result<Vec<u8>>,
    ) -> io::Result<bool> {
        let raw = self.pipe.as_raw_handle();
        let now = Instant::now();
        let mut io = Transfer::new(
            raw,
            now.checked_add(poll)
                .ok_or_else(|| invalid("Invalid poll interval"))?,
        )?;
        // SAFETY: the transfer keeps the pipe and OVERLAPPED alive until the OS finishes.
        let connected = io.perform(|op| unsafe { ConnectNamedPipe(raw, op) });
        match connected {
            Ok(_) => (),
            Err(error) if error.kind() == io::ErrorKind::TimedOut => return Ok(false),
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_CONNECTED as i32) => (),
            Err(error) => {
                // SAFETY: no operation remains pending. Reset a client that closed early.
                unsafe { DisconnectNamedPipe(raw) };
                return Err(error);
            }
        }
        let result = (|| {
            let mut session = 0;
            // SAFETY: raw is connected and session remains writable.
            if unsafe { GetNamedPipeClientSessionId(raw, &mut session) } == 0 {
                return Err(io::Error::last_os_error());
            }
            if session != self.session {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "The client is in a different Windows session",
                ));
            }
            io.deadline = Instant::now()
                .checked_add(response_timeout)
                .ok_or_else(|| invalid("Invalid peer timeout"))?;
            let request = io.read_frame()?;
            // Windows only knows the client's token once something was read from it.
            if client_user(raw)? != self.user {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "The client is a different account",
                ));
            }
            let response = handle(&request)?;
            io.write_frame(&response)?;
            // DisconnectNamedPipe discards unread bytes. Wait for the client's read ACK
            // instead of blocking indefinitely inside FlushFileBuffers.
            let mut ack = [0];
            io.read_exact(&mut ack)?;
            if ack != [ACK] {
                return Err(invalid("Invalid activation reply acknowledgement"));
            }
            Ok(true)
        })();
        // SAFETY: all overlapped operations have completed or been cancelled and drained.
        unsafe { DisconnectNamedPipe(raw) };
        result
    }
}

struct Transfer {
    pipe: HANDLE,
    event: OwnedHandle,
    deadline: Instant,
}

impl Transfer {
    fn new(pipe: HANDLE, deadline: Instant) -> io::Result<Self> {
        // SAFETY: an unnamed, non-inheritable manual-reset event, initially clear.
        let event = owned(unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) })?;
        Ok(Self {
            pipe,
            event,
            deadline,
        })
    }

    fn perform(&mut self, f: impl FnOnce(*mut OVERLAPPED) -> BOOL) -> io::Result<u32> {
        let timeout = remaining_ms(self.deadline)?;
        let mut op = OVERLAPPED {
            hEvent: self.event.as_raw_handle(),
            ..OVERLAPPED::default()
        };
        let mut bytes = 0;
        // SAFETY: the event is live and no earlier operation remains pending on it.
        if unsafe { ResetEvent(op.hEvent) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if f(&mut op) == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(error);
            }
            // SAFETY: the manual-reset event stays open while this one operation is pending.
            let status = unsafe { WaitForSingleObject(op.hEvent, timeout) };
            if status != WAIT_OBJECT_0 {
                let error = if status == WAIT_TIMEOUT {
                    timed_out()
                } else {
                    io::Error::last_os_error()
                };
                // SAFETY: cancellation alone doesn't free op or its caller's buffer. Drain
                // completion before either can be reused or dropped, even if cancellation races.
                unsafe {
                    CancelIoEx(self.pipe, &op);
                    GetOverlappedResult(self.pipe, &op, &mut bytes, 1);
                }
                return Err(error);
            }
        }
        // SAFETY: inline success or a signalled event is complete; op and bytes are live.
        if unsafe { GetOverlappedResult(self.pipe, &op, &mut bytes, 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(bytes)
    }

    fn read_exact(&mut self, mut buffer: &mut [u8]) -> io::Result<()> {
        while !buffer.is_empty() {
            let pipe = self.pipe;
            // SAFETY: buffer is writable, bounded by MAX_FRAME, and perform drains the I/O.
            let bytes = self.perform(|op| unsafe {
                ReadFile(
                    pipe,
                    buffer.as_mut_ptr(),
                    buffer.len() as u32,
                    ptr::null_mut(),
                    op,
                )
            })? as usize;
            if bytes == 0 || bytes > buffer.len() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Incomplete activation frame",
                ));
            }
            buffer = &mut buffer[bytes..];
        }
        Ok(())
    }

    fn write_all(&mut self, mut buffer: &[u8]) -> io::Result<()> {
        while !buffer.is_empty() {
            let pipe = self.pipe;
            // SAFETY: buffer remains live through perform and is never mutated while pending.
            let bytes = self.perform(|op| unsafe {
                WriteFile(
                    pipe,
                    buffer.as_ptr(),
                    buffer.len() as u32,
                    ptr::null_mut(),
                    op,
                )
            })? as usize;
            if bytes == 0 || bytes > buffer.len() {
                return Err(io::ErrorKind::WriteZero.into());
            }
            buffer = &buffer[bytes..];
        }
        Ok(())
    }

    fn read_frame(&mut self) -> io::Result<Vec<u8>> {
        let mut header = [0; 4];
        self.read_exact(&mut header)?;
        let len = u32::from_le_bytes(header) as usize;
        check_length(len)?;
        let mut buffer = vec![0; len];
        self.read_exact(&mut buffer)?;
        Ok(buffer)
    }

    fn write_frame(&mut self, bytes: &[u8]) -> io::Result<()> {
        check_length(bytes.len())?;
        self.write_all(&(bytes.len() as u32).to_le_bytes())?;
        self.write_all(bytes)
    }
}

pub(crate) struct LocalAllocation(pub(crate) *mut c_void);
impl Drop for LocalAllocation {
    fn drop(&mut self) {
        // SAFETY: either null or the unique pointer allocated by a LocalAlloc-based API.
        unsafe { LocalFree(self.0) };
    }
}

/// The SID of the account this process runs as, as text.
pub(crate) fn current_user() -> io::Result<String> {
    let mut token = ptr::null_mut();
    // SAFETY: GetCurrentProcess is a live pseudo handle, and token is a writable output.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let user = token_data(&owned(token)?, TokenUser)?;
    if size_of_val(user.as_slice()) < size_of::<TOKEN_USER>() {
        return Err(invalid("Missing Windows token data"));
    }
    // SAFETY: the aligned buffer has the layout that was asked for, and lives through the call.
    unsafe { sid_string((*user.as_ptr().cast::<TOKEN_USER>()).User.Sid) }
}

fn token_data(token: &OwnedHandle, class: TOKEN_INFORMATION_CLASS) -> io::Result<Vec<usize>> {
    let mut needed = 0;
    // SAFETY: the token is live, the empty output buffer only requests the size.
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            class,
            ptr::null_mut(),
            0,
            &mut needed,
        )
    } == 0
    {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
            return Err(error);
        }
    }
    if needed == 0 || needed > 64 * 1024 {
        return Err(invalid("Invalid Windows token data size"));
    }
    let mut buffer = vec![0usize; (needed as usize).div_ceil(size_of::<usize>())];
    // SAFETY: the aligned initialized buffer is large enough for the requested layout.
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            class,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(buffer)
}

/// The account at the other end of a pipe that a request was read from.
fn client_user(pipe: HANDLE) -> io::Result<String> {
    struct Back;
    impl Drop for Back {
        fn drop(&mut self) {
            // SAFETY: no arguments.
            if unsafe { RevertToSelf() } == 0 {
                // This thread would go on as somebody else.
                std::process::abort();
            }
        }
    }
    let mut token = ptr::null_mut();
    {
        // SAFETY: the pipe is connected. This thread is the client until `Back` is dropped.
        if unsafe { ImpersonateNamedPipeClient(pipe) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let _back = Back;
        // SAFETY: a pseudo handle and a writable output; opened as this process, not the client.
        if unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    let user = token_data(&owned(token)?, TokenUser)?;
    if size_of_val(user.as_slice()) < size_of::<TOKEN_USER>() {
        return Err(invalid("Missing Windows token data"));
    }
    // SAFETY: the aligned buffer has the layout asked for, and outlives the SID it points to.
    unsafe { sid_string((*user.as_ptr().cast::<TOKEN_USER>()).User.Sid) }
}

fn pipe_owner(pipe: HANDLE) -> io::Result<String> {
    let mut owner = ptr::null_mut();
    let mut sd = ptr::null_mut();
    // SAFETY: the pipe was opened with READ_CONTROL and both outputs are writable.
    let error = unsafe {
        GetSecurityInfo(
            pipe,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut sd,
        )
    };
    if error != 0 {
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    let _sd = LocalAllocation(sd);
    if owner.is_null() {
        return Err(invalid("The pipe has no owner"));
    }
    // SAFETY: the owner points into the descriptor, which is still held.
    unsafe { sid_string(owner) }
}

unsafe fn sid_string(sid: PSID) -> io::Result<String> {
    let mut text = ptr::null_mut();
    // SAFETY: caller keeps the valid system-supplied SID live through conversion.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let allocation = LocalAllocation(text.cast());
    if allocation.0.is_null() {
        return Err(invalid("Missing Windows SID text"));
    }
    // SAFETY: the successful API output is NUL-terminated and held by allocation.
    let len = (0..256)
        .find(|&n| unsafe { *text.add(n) == 0 })
        .ok_or_else(|| invalid("Windows SID text is too long"))?;
    // SAFETY: the prior scan verified the number of initialized units before NUL.
    let sid = String::from_utf16(unsafe { std::slice::from_raw_parts(text, len) })
        .map_err(io::Error::other)?;
    if !sid.starts_with("S-1-")
        || !sid
            .bytes()
            .all(|c| c == b'S' || c == b'-' || c.is_ascii_digit())
    {
        return Err(invalid("Invalid Windows SID text"));
    }
    Ok(sid)
}

fn owned(raw: HANDLE) -> io::Result<OwnedHandle> {
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: each caller transfers one new CloseHandle-owned native handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

pub(crate) fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

fn remaining_ms(deadline: Instant) -> io::Result<u32> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(timed_out());
    }
    Ok(remaining.as_millis().clamp(1, u128::from(u32::MAX - 1)) as u32)
}

fn check_length(len: usize) -> io::Result<()> {
    if len == 0 || len > MAX_FRAME {
        return Err(invalid("Invalid activation frame length"));
    }
    Ok(())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "Windows activation pipe timed out")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Output};

    fn powershell(script: &str) -> Output {
        Command::new("powershell")
            .args(["-NoProfile", "-Command", script])
            // PowerShell 7's, where the test was started from there.
            .env_remove("PSModulePath")
            .output()
            .unwrap()
    }

    /// Run a script as the account made for the test: its name is in `XXPLORER_TEST_OTHER` and
    /// its password in `XXPLORER_TEST_OTHER_KEY`. The script is a file that both can read,
    /// because Windows allows 1,024 characters for such a command.
    fn as_other(script: &str) -> Output {
        let file = std::path::Path::new(r"C:\Users\Public")
            .join(format!("xxplorer-test-{}.ps1", std::process::id()));
        std::fs::write(&file, script).unwrap();
        let ran = powershell(&format!(
            "$ErrorActionPreference = 'Stop'; \
             $key = ConvertTo-SecureString $env:XXPLORER_TEST_OTHER_KEY -AsPlainText -Force; \
             $who = [PSCredential]::new($env:XXPLORER_TEST_OTHER, $key); \
             $ran = Start-Process powershell -Credential $who -WorkingDirectory C:\\ -PassThru \
             -WindowStyle Hidden \
             -ArgumentList '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', '{}'; \
             $null = $ran.Handle; $ran.WaitForExit(); exit $ran.ExitCode",
            file.display()
        ));
        std::fs::remove_file(file).unwrap();
        ran
    }

    fn pipe_name(end: &Endpoint) -> String {
        let name = String::from_utf16(&end.name[..end.name.len() - 1]).unwrap();
        name.strip_prefix(r"\\.\pipe\").unwrap().to_owned()
    }

    /// "Run as different user" gives a program the logon SID of whoever starts it, so this one
    /// passes the pipe's own list.
    #[test]
    #[ignore = "needs a second account"]
    fn another_account_gets_no_answer() {
        let end = Endpoint::isolated(Service::Browser, u64::from(std::process::id())).unwrap();
        let mut listener = end.listen().unwrap();
        // It sends "hi" and waits for an answer: 7 is an answer, 5 is none.
        let ask = format!(
            "try {{ $pipe = [IO.Pipes.NamedPipeClientStream]::new('.', '{}'); \
             $pipe.Connect(20000); $pipe.Write([byte[]](2, 0, 0, 0, 104, 105), 0, 6) }} \
             catch {{ exit 9 }}; \
             try {{ if ($pipe.ReadByte() -ge 0) {{ exit 7 }} }} catch {{ }}; exit 5",
            pipe_name(&end)
        );
        let mut serve = |run: fn(&str) -> Output| {
            let (mut asked, mut refused) = (0, 0);
            let ran = std::thread::scope(|scope| {
                let ran = scope.spawn(|| run(&ask));
                while !ran.is_finished() {
                    let answer = |_: &[u8]| {
                        asked += 1;
                        Ok(b"yes".to_vec())
                    };
                    let served = listener.serve_next(
                        Duration::from_millis(50),
                        Duration::from_secs(5),
                        answer,
                    );
                    if served.is_err_and(|error| error.kind() == io::ErrorKind::PermissionDenied) {
                        refused += 1;
                    }
                }
                ran.join().unwrap()
            });
            let said = String::from_utf8_lossy(&ran.stderr).into_owned();
            (ran.status.code(), said, asked, refused)
        };
        assert_eq!(serve(as_other), (Some(5), String::new(), 0, 1));
        // The same from this account is answered, so the question is right.
        assert_eq!(serve(powershell), (Some(7), String::new(), 1, 0));
    }

    /// The other way round: another account took the name first, and lets everybody in.
    #[test]
    #[ignore = "needs a second account"]
    fn another_accounts_pipe_is_not_asked() {
        let end = Endpoint::isolated(Service::Browser, u64::from(std::process::id()) + 1).unwrap();
        // 3 is a client that said nothing, 7 one that sent something.
        let wait = format!(
            "$all = [IO.Pipes.PipeSecurity]::new(); \
             $all.SetSecurityDescriptorSddlForm('D:(A;;FA;;;WD)'); \
             $pipe = [IO.Pipes.NamedPipeServerStream]::new('{}', 'InOut', 1, 'Byte', 'None', 0, 0, $all); \
             $pipe.WaitForConnection(); \
             try {{ if ($pipe.ReadByte() -ge 0) {{ exit 7 }} }} catch {{ }}; exit 3",
            pipe_name(&end)
        );
        std::thread::scope(|scope| {
            let ran = scope.spawn(|| as_other(&wait));
            let error = loop {
                match end.request(b"hi", Duration::from_secs(5), false) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound && !ran.is_finished() => {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    other => break other.unwrap_err(),
                }
            };
            assert_eq!(error.to_string(), "A different account owns the pipe");
            let ran = ran.join().unwrap();
            assert_eq!(ran.status.code(), Some(3), "{ran:?}");
        });
    }
}

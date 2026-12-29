//! Ask a process of an administrator for one thing (WIN-I00). Windows shows its own question for
//! each. The two talk over a pipe that only this pair uses: the one that asks takes an answer only
//! from the process that it started.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::null_mut;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_CANCELLED, ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId,
    PIPE_NOWAIT, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    SetNamedPipeHandleState,
};
use windows_sys::Win32::System::Threading::{GetProcessId, WaitForSingleObject};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

const PREFIX: &str = r"\\.\pipe\xxplorer-ask-";
/// Far more than either side has to say.
const MOST: u32 = 64 * 1024;
/// From the user's yes to the program's first word.
const START: Duration = Duration::from_secs(30);

fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

/// Start `program` as an administrator with `argument` and the name of a pipe, and give it
/// `question`. The answer is what it says. `PermissionDenied`: the user said no.
pub fn ask(program: &Path, argument: &str, question: &[u8]) -> io::Result<Vec<u8>> {
    let name = format!("{PREFIX}{:032x}", random()?);
    let wide_name = wide(name.as_ref());
    // SAFETY: the name ends in NUL. Without a descriptor of its own, administrators and this user
    // have access, and others may at most read, which gets them nothing: the first to connect is
    // the only one.
    let pipe = unsafe {
        CreateNamedPipeW(
            wide_name.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            MOST,
            MOST,
            0,
            std::ptr::null(),
        )
    };
    if pipe == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: opened above, and nobody else has it.
    let mut pipe = unsafe { File::from_raw_handle(pipe) };
    let process = start(program, &format!("{argument} {name}"))?;
    connect(&pipe, &process)?;
    let mut client = 0;
    // SAFETY: live handles and outputs. The mode is the only thing that is set.
    unsafe {
        if GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut client) == 0 {
            return Err(io::Error::last_os_error());
        }
        if client != GetProcessId(process.as_raw_handle()) {
            return Err(io::Error::other("another program answered"));
        }
        let mode = PIPE_READMODE_BYTE | PIPE_WAIT;
        if SetNamedPipeHandleState(pipe.as_raw_handle(), &mode, null_mut(), null_mut()) == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    put(&mut pipe, question)?;
    take(&mut pipe)
}

fn random() -> io::Result<u128> {
    let mut bytes = [0u8; 16];
    // SAFETY: the buffer is as long as it says.
    let status = unsafe {
        BCryptGenRandom(
            null_mut(),
            bytes.as_mut_ptr(),
            bytes.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status < 0 {
        return Err(io::Error::other("Windows gave no random number"));
    }
    Ok(u128::from_ne_bytes(bytes))
}

fn start(program: &Path, parameters: &str) -> io::Result<OwnedHandle> {
    let program = wide(program.as_os_str());
    let parameters = wide(parameters.as_ref());
    let verb = wide("runas".as_ref());
    // The Shell wants COM of its own on the thread.
    let _apartment = crate::openers::own_apartment();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS,
        lpVerb: verb.as_ptr(),
        lpFile: program.as_ptr(),
        lpParameters: parameters.as_ptr(),
        nShow: SW_HIDE,
        ..Default::default()
    };
    // SAFETY: the structure and its texts, which end in NUL, stay live for the call.
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        let error = io::Error::last_os_error();
        return Err(match error.raw_os_error() {
            Some(code) if code == ERROR_CANCELLED as i32 => io::ErrorKind::PermissionDenied.into(),
            _ => error,
        });
    }
    if info.hProcess.is_null() {
        return Err(io::Error::other("Windows started no program"));
    }
    // SAFETY: given to this caller, who closes it.
    Ok(unsafe { OwnedHandle::from_raw_handle(info.hProcess) })
}

fn connect(pipe: &File, process: &OwnedHandle) -> io::Result<()> {
    let end = Instant::now() + START;
    loop {
        // SAFETY: a live pipe that doesn't wait, so nothing overlaps.
        if unsafe { ConnectNamedPipe(pipe.as_raw_handle(), null_mut()) } != 0
            || io::Error::last_os_error().raw_os_error() == Some(ERROR_PIPE_CONNECTED as i32)
        {
            return Ok(());
        }
        // SAFETY: a live process.
        if unsafe { WaitForSingleObject(process.as_raw_handle(), 50) } == WAIT_OBJECT_0 {
            return Err(io::Error::other("the program ended without an answer"));
        }
        if Instant::now() > end {
            return Err(io::ErrorKind::TimedOut.into());
        }
    }
}

/// The program that was started: the question on the pipe `name`, and who asked.
pub struct Asked {
    pub question: Vec<u8>,
    /// The process that asked.
    pub process: u32,
    pipe: File,
}

impl Asked {
    pub fn new(name: &str) -> io::Result<Self> {
        if !name.starts_with(PREFIX) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut pipe = OpenOptions::new().read(true).write(true).open(name)?;
        let mut process = 0;
        // SAFETY: a live pipe, and an output that outlives the call.
        if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut process) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            question: take(&mut pipe)?,
            process,
            pipe,
        })
    }

    pub fn answer(mut self, answer: &[u8]) -> io::Result<()> {
        put(&mut self.pipe, answer)?;
        // Until the other end has read it.
        self.pipe.sync_all()
    }
}

fn put(pipe: &mut File, message: &[u8]) -> io::Result<()> {
    let length = u32::try_from(message.len()).ok().filter(|&n| n <= MOST);
    pipe.write_all(&length.ok_or(io::ErrorKind::InvalidInput)?.to_le_bytes())?;
    pipe.write_all(message)
}

fn take(pipe: &mut File) -> io::Result<Vec<u8>> {
    let mut length = [0; 4];
    pipe.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length);
    if length > MOST {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut message = vec![0; length as usize];
    pipe.read_exact(&mut message)?;
    Ok(message)
}

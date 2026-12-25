//! A small dump when the process ends by a fault that Rust knows nothing of, such as one in a
//! system library or a shell extension (WIN-K04). It has every thread's stack and the names of
//! the loaded libraries, not the rest of the memory. It stays on this computer.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};

use windows_sys::Win32::Foundation::{
    CloseHandle, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FlushFileBuffers,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    EXCEPTION_POINTERS, MINIDUMP_EXCEPTION_INFORMATION, MiniDumpNormal, MiniDumpWriteDump,
    SetUnhandledExceptionFilter,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, INFINITE, SetEvent,
    WaitForSingleObject,
};

/// How long the fault waits for the dump, in milliseconds.
const PATIENCE: u32 = 20_000;

/// Everything is made beforehand: after a fault the heap may be broken, or locked by the thread
/// that is no longer going on.
struct Ready {
    file: Vec<u16>,
    asked: Event,
    written: Event,
    thread: AtomicU32,
    fault: AtomicPtr<EXCEPTION_POINTERS>,
}

struct Event(HANDLE);

// SAFETY: an event may be used from any thread, and these are never closed.
unsafe impl Send for Event {}
// SAFETY: as above.
unsafe impl Sync for Event {}

impl Event {
    fn new() -> io::Result<Self> {
        // SAFETY: no names or attributes; it resets itself.
        let event = unsafe { CreateEventW(null(), 0, 0, null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(event))
    }

    fn wait(&self, limit: u32) -> bool {
        // SAFETY: the event is open.
        unsafe { WaitForSingleObject(self.0, limit) == WAIT_OBJECT_0 }
    }

    fn set(&self) {
        // SAFETY: the event is open.
        unsafe { SetEvent(self.0) };
    }
}

static READY: OnceLock<Ready> = OnceLock::new();

/// From now on a fault writes `file`, whose folder has to exist, before Windows deals with it as
/// always. Once for a process.
pub fn dump_faults_to(file: &Path) -> io::Result<()> {
    let ready = Ready {
        file: file.as_os_str().encode_wide().chain([0]).collect(),
        asked: Event::new()?,
        written: Event::new()?,
        thread: AtomicU32::new(0),
        fault: AtomicPtr::new(null_mut()),
    };
    if READY.set(ready).is_err() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    // A thread of its own writes it: the one with the fault may have no stack left.
    std::thread::Builder::new()
        .name("crash-dump".into())
        .spawn(|| {
            let ready = READY.get().expect("set before this thread began");
            if ready.asked.wait(INFINITE) {
                write(ready);
                ready.written.set();
            }
        })?;
    // SAFETY: the function stays for as long as the process does.
    unsafe { SetUnhandledExceptionFilter(Some(on_fault)) };
    Ok(())
}

unsafe extern "system" fn on_fault(fault: *const EXCEPTION_POINTERS) -> i32 {
    /// Go on as if nobody had looked: Windows reports the fault and ends the process.
    const CONTINUE_SEARCH: i32 = 0;
    if let Some(ready) = READY.get() {
        // SAFETY: no arguments.
        let thread = unsafe { GetCurrentThreadId() };
        // The first fault is the one that counts.
        if (ready.thread)
            .compare_exchange(0, thread, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
        {
            ready.fault.store(fault.cast_mut(), Ordering::Release);
            ready.asked.set();
            ready.written.wait(PATIENCE);
        }
    }
    CONTINUE_SEARCH
}

fn write(ready: &Ready) {
    let fault = MINIDUMP_EXCEPTION_INFORMATION {
        ThreadId: ready.thread.load(Ordering::Acquire),
        ExceptionPointers: ready.fault.load(Ordering::Acquire),
        ClientPointers: 0,
    };
    // SAFETY: the name ends in a zero. The thread with the fault waits in `on_fault`, so what it
    // passed is still there. The file is closed once.
    unsafe {
        let file = CreateFileW(
            ready.file.as_ptr(),
            GENERIC_WRITE,
            0,
            null(),
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        );
        if file == INVALID_HANDLE_VALUE {
            return;
        }
        MiniDumpWriteDump(
            GetCurrentProcess(),
            GetCurrentProcessId(),
            file,
            MiniDumpNormal,
            &fault,
            null(),
            null(),
        );
        FlushFileBuffers(file);
        CloseHandle(file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Diagnostics::Debug::{SEM_NOGPFAULTERRORBOX, SetErrorMode};

    #[inline(never)]
    fn deeper(n: u64) -> u64 {
        let room = std::hint::black_box([n; 512]);
        if n == u64::MAX {
            return 0;
        }
        deeper(n + 1) + room[n as usize % 512]
    }

    /// Run by the test below, in processes of their own.
    #[test]
    #[ignore = "ends the process"]
    fn fault() {
        // SAFETY: no message box in a test.
        unsafe { SetErrorMode(SEM_NOGPFAULTERRORBOX) };
        let file = std::env::var_os("XX_TEST_DUMP").unwrap();
        dump_faults_to(Path::new(&file)).unwrap();
        if std::env::var_os("XX_TEST_DEEP").is_some() {
            std::hint::black_box(deeper(0));
        }
        // SAFETY: not at all; that is what is tested.
        unsafe { std::ptr::without_provenance_mut::<u32>(8).write_volatile(1) };
    }

    #[test]
    fn a_fault_leaves_a_dump() {
        let dir = tempfile::tempdir().unwrap();
        for (deep, code) in [(false, 0xC000_0005_u32), (true, 0xC000_00FD)] {
            let file = dir.path().join(format!("{deep}.dmp"));
            let mut run = std::process::Command::new(std::env::current_exe().unwrap());
            run.args(["--exact", "crash::tests::fault", "--ignored"])
                .env("XX_TEST_DUMP", &file);
            if deep {
                run.env("XX_TEST_DEEP", "1");
            }
            let status = run.output().unwrap().status;
            // Windows still sees the fault.
            assert_eq!(status.code().map(|code| code as u32), Some(code));
            let dump = std::fs::read(&file).unwrap();
            assert!(dump.starts_with(b"MDMP"), "{deep}");
            assert!(dump.len() < 20_000_000, "{}", dump.len());
            // The fault itself is in it: stream 6, with its code after the thread and a filler.
            let number = |at: usize| u32::from_le_bytes(dump[at..at + 4].try_into().unwrap());
            let (streams, first) = (number(8) as usize, number(12) as usize);
            let at = (0..streams)
                .map(|n| first + n * 12)
                .find(|&at| number(at) == 6)
                .map(|at| number(at + 8) as usize)
                .expect("the fault");
            assert_eq!(number(at + 8), code);
        }
    }
}

//! Hear of changes in a folder. When more happen than Windows keeps, it says only that, by
//! finishing a read with nothing in it. That is passed on too: the folder has to be read again.

use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io,
    os::windows::{
        ffi::OsStringExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr,
    sync::{Arc, mpsc},
    thread::JoinHandle,
};
use windows_sys::Win32::{
    Foundation::{ERROR_IO_PENDING, ERROR_NOTIFY_ENUM_DIR, WAIT_OBJECT_0},
    Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY,
        FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_CREATION, FILE_NOTIFY_CHANGE_DIR_NAME,
        FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SECURITY,
        FILE_NOTIFY_CHANGE_SIZE, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        ReadDirectoryChangesW,
    },
    System::{
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
        Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects},
    },
};

/// The most a network folder allows.
const BYTES: usize = 64 * 1024;
const CHANGES: u32 = FILE_NOTIFY_CHANGE_FILE_NAME
    | FILE_NOTIFY_CHANGE_DIR_NAME
    | FILE_NOTIFY_CHANGE_ATTRIBUTES
    | FILE_NOTIFY_CHANGE_SIZE
    | FILE_NOTIFY_CHANGE_LAST_WRITE
    | FILE_NOTIFY_CHANGE_CREATION
    | FILE_NOTIFY_CHANGE_SECURITY;

#[derive(Debug, Eq, PartialEq)]
pub enum Heard {
    /// Something happened to these, by their path below the folder.
    Changed(Vec<OsString>),
    /// Too much happened to say what.
    Lost,
    /// Nothing more comes: the folder was deleted, or its disk or server went away.
    Ended,
}

/// Dropping it ends the watch and closes the folder.
pub struct FolderWatch {
    stop: Arc<OwnedHandle>,
    thread: Option<JoinHandle<()>>,
}

impl FolderWatch {
    /// Changes from when this returns on are heard. `heard` is called from a thread of the watch.
    pub fn new(
        folder: &Path,
        below: bool,
        heard: impl FnMut(Heard) + Send + 'static,
    ) -> io::Result<Self> {
        let folder = OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED)
            .open(folder)?;
        let stop = Arc::new(event()?);
        let ended = stop.clone();
        let (ready, started) = mpsc::sync_channel(1);
        // Windows cancels a read when the thread that asked for it ends, so one thread does all.
        let thread = std::thread::Builder::new()
            .name("xx-folder-watch".into())
            .spawn(move || follow(&folder, below, &ended, &ready, heard))?;
        let watch = Self {
            stop,
            thread: Some(thread),
        };
        started
            .recv()
            .unwrap_or_else(|_| Err(io::Error::other("The folder watch didn't start")))?;
        Ok(watch)
    }
}

impl Drop for FolderWatch {
    fn drop(&mut self) {
        // SAFETY: the event is open for as long as this exists.
        unsafe { SetEvent(self.stop.as_raw_handle()) };
        if let Some(thread) = self.thread.take()
            && thread.thread().id() != std::thread::current().id()
        {
            let _ = thread.join();
        }
    }
}

fn event() -> io::Result<OwnedHandle> {
    // SAFETY: no name and no attributes. It is set by hand and starts unset.
    let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
    if event.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a new handle that nothing else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(event) })
}

fn follow(
    folder: &File,
    below: bool,
    stop: &OwnedHandle,
    ready: &mpsc::SyncSender<io::Result<()>>,
    mut heard: impl FnMut(Heard),
) {
    let done = match event() {
        Ok(done) => done,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let handle = folder.as_raw_handle();
    // Windows wants it aligned as these are.
    let mut buffer = vec![0u32; BYTES / 4];
    let mut started = false;
    loop {
        let mut request = OVERLAPPED {
            hEvent: done.as_raw_handle(),
            ..Default::default()
        };
        // SAFETY: the buffer and the request stay where they are until the read has ended, which
        // every way out of this loop waits for.
        let asked = unsafe {
            ReadDirectoryChangesW(
                handle,
                buffer.as_mut_ptr().cast(),
                BYTES as u32,
                below.into(),
                CHANGES,
                ptr::null_mut(),
                &mut request,
                None,
            )
        };
        let error = io::Error::last_os_error();
        let pending = asked != 0 || error.raw_os_error() == Some(ERROR_IO_PENDING as i32);
        if !started {
            started = true;
            let _ = ready.send(if pending { Ok(()) } else { Err(error) });
            if !pending {
                return;
            }
        } else if !pending {
            if error.raw_os_error() == Some(ERROR_NOTIFY_ENUM_DIR as i32) {
                heard(Heard::Lost);
                continue;
            }
            heard(Heard::Ended);
            return;
        }
        let events = [stop.as_raw_handle(), done.as_raw_handle()];
        // SAFETY: both events are open during the wait.
        let woken = unsafe { WaitForMultipleObjects(2, events.as_ptr(), 0, INFINITE) };
        let stopped = woken != WAIT_OBJECT_0 + 1;
        if stopped {
            // SAFETY: the request is still this one. It ends below, cancelled or finished.
            unsafe { CancelIoEx(handle, &request) };
        }
        let mut bytes = 0;
        // SAFETY: this waits until Windows is done with the request and the buffer.
        let ok = unsafe { GetOverlappedResult(handle, &request, &mut bytes, 1) };
        let error = io::Error::last_os_error();
        if stopped {
            return;
        }
        if ok == 0 && error.raw_os_error() != Some(ERROR_NOTIFY_ENUM_DIR as i32) {
            heard(Heard::Ended);
            return;
        }
        heard(match bytes {
            _ if ok == 0 => Heard::Lost,
            0 => Heard::Lost,
            // SAFETY: the buffer is initialized, larger than this, and any byte is valid.
            bytes => {
                names(unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast(), bytes as usize) })
                    .map_or(Heard::Lost, Heard::Changed)
            }
        });
    }
}

/// The names in `FILE_NOTIFY_INFORMATION` records: the offset of the next, what happened, the
/// length of the name, and the name.
fn names(bytes: &[u8]) -> Option<Vec<OsString>> {
    let mut names = Vec::new();
    let mut at = 0;
    loop {
        let record = bytes.get(at..)?;
        let number = |from: usize| {
            let four = record.get(from..from + 4)?;
            Some(u32::from_le_bytes(four.try_into().ok()?) as usize)
        };
        let (next, len) = (number(0)?, number(8)?);
        let (units, rest) = record.get(12..12 + len)?.as_chunks::<2>();
        if !rest.is_empty() {
            return None;
        }
        let name: Vec<u16> = units.iter().map(|&unit| u16::from_le_bytes(unit)).collect();
        names.push(OsString::from_wide(&name));
        if next == 0 {
            return Some(names);
        }
        at += next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, time::Duration};

    const LONG: Duration = Duration::from_secs(10);

    #[test]
    fn records_cut_short_are_not_read() {
        let mut bytes = Vec::new();
        for (next, name) in [(16u32, "ab"), (0, "\u{e9}")] {
            let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
            for number in [next, 1, name.len() as u32] {
                bytes.extend(number.to_le_bytes());
            }
            bytes.extend(name);
        }
        assert_eq!(names(&bytes).unwrap(), ["ab", "\u{e9}"]);
        for cut in 0..bytes.len() {
            assert_eq!(names(&bytes[..cut]), None);
        }
    }

    /// While one report is being dealt with, more happens than Windows keeps.
    #[test]
    fn too_many_changes_are_said_to_be_lost() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let (tx, rx) = mpsc::channel();
        let (go, wait) = mpsc::channel::<()>();
        let watch = FolderWatch::new(folder.path(), false, move |heard| {
            let _ = tx.send(heard);
            let _ = wait.recv();
        })?;
        fs::write(folder.path().join("first"), b"")?;
        assert!(matches!(rx.recv_timeout(LONG), Ok(Heard::Changed(_))));
        for i in 0..2000 {
            fs::write(folder.path().join(format!("a rather long name {i}")), b"")?;
        }
        drop(go);
        let mut lost = false;
        while !lost {
            lost = rx.recv_timeout(LONG).expect("nothing was said") == Heard::Lost;
        }
        // And it goes on.
        while rx.recv_timeout(Duration::from_millis(500)).is_ok() {}
        fs::write(folder.path().join("last"), b"")?;
        let heard = rx.recv_timeout(LONG).unwrap();
        assert!(matches!(heard, Heard::Changed(names) if names.contains(&"last".into())));
        drop(watch);
        assert!(rx.recv_timeout(LONG).is_err());
        folder.close()
    }

    #[test]
    fn it_ends_with_its_folder() -> io::Result<()> {
        let parent = tempfile::tempdir()?;
        let folder = parent.path().join("folder");
        fs::create_dir(&folder)?;
        let (tx, rx) = mpsc::channel();
        let _watch = FolderWatch::new(&folder, false, move |heard| {
            let _ = tx.send(heard);
        })?;
        fs::remove_dir(&folder)?;
        while rx.recv_timeout(LONG).expect("nothing was said") != Heard::Ended {}
        assert!(FolderWatch::new(&folder, false, |_| {}).is_err());
        Ok(())
    }
}

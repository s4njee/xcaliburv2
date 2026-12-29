//! Hear of changes in a folder. When more happen than Windows keeps, it says only that, by
//! finishing a read with nothing in it. That is passed on too: the folder has to be read again.

use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io, mem,
    os::windows::{
        ffi::OsStringExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr,
    sync::{Arc, mpsc},
    thread::JoinHandle,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{ERROR_IO_PENDING, ERROR_NOTIFY_ENUM_DIR, HANDLE, WAIT_OBJECT_0},
    Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY,
        FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_CREATION, FILE_NOTIFY_CHANGE_DIR_NAME,
        FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SECURITY,
        FILE_NOTIFY_CHANGE_SIZE, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        ReadDirectoryChangesW,
    },
    System::{
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
        Threading::{CreateEventW, INFINITE, ResetEvent, SetEvent, WaitForMultipleObjects},
    },
};

use crate::drive_leaving::{Drive, Leaving};

/// How long a drive that wasn't ejected after all is left alone. Who ejects it often tries again
/// at once, and the folder must not be open then.
const QUIET: Duration = Duration::from_secs(2);
/// How long to wait for word of what became of a drive.
const NO_WORD: Duration = Duration::from_secs(30);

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

/// Dropping it ends the watch and closes the folder. While a program ejects the folder's drive, it
/// is closed too. If the drive stays, the watch goes on after a moment, with [`Heard::Lost`].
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
        let path = folder.to_owned();
        let folder = open(folder)?;
        let stop = Arc::new(event()?);
        let ended = stop.clone();
        let (ready, started) = mpsc::sync_channel(1);
        // Windows cancels a read when the thread that asked for it ends, so one thread does all.
        let thread = std::thread::Builder::new()
            .name("xx-folder-watch".into())
            .spawn(move || follow(folder, &path, below, &ended, &ready, heard))?;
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

fn open(folder: &Path) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED)
        .open(folder)
}

/// Which of these events is set first, if any is in time.
fn first_of(events: &[HANDLE], limit: Option<Duration>) -> Option<usize> {
    let limit = limit.map_or(INFINITE, |limit| limit.as_millis() as u32);
    // SAFETY: the callers keep the events open during the wait.
    let woken = unsafe { WaitForMultipleObjects(events.len() as u32, events.as_ptr(), 0, limit) };
    let which = woken.wrapping_sub(WAIT_OBJECT_0) as usize;
    (which < events.len()).then_some(which)
}

/// Why reading a folder ended.
enum End {
    Stopped,
    /// The folder or its drive is gone.
    Gone,
    /// Somebody ejects the drive.
    Asked,
}

fn follow(
    folder: File,
    path: &Path,
    below: bool,
    stop: &OwnedHandle,
    ready: &mpsc::SyncSender<io::Result<()>>,
    mut heard: impl FnMut(Heard),
) {
    let mut ready = Some(ready);
    let mut folder = folder;
    loop {
        // A folder on another computer has no drive that says so.
        let leaving = event().and_then(|wake| Leaving::new(&folder, wake)).ok();
        let end = read(
            &folder,
            below,
            stop,
            leaving.as_ref(),
            &mut ready,
            &mut heard,
        );
        drop(folder);
        let Some(leaving) = leaving else {
            if matches!(end, End::Gone) {
                heard(Heard::Ended);
            }
            return;
        };
        leaving.closed();
        match end {
            End::Stopped => return,
            End::Asked => {}
            End::Gone => {
                heard(Heard::Ended);
                return;
            }
        }
        if !stayed(&leaving, stop) {
            return;
        }
        drop(leaving);
        match open(path) {
            Ok(again) => folder = again,
            Err(_) => {
                heard(Heard::Ended);
                return;
            }
        }
    }
}

/// Wait until the drive's fate is known. False: the watch is to end.
fn stayed(leaving: &Leaving, stop: &OwnedHandle) -> bool {
    loop {
        let limit = match leaving.drive() {
            Drive::Gone => return true,
            Drive::Stays => QUIET,
            Drive::Asked => {
                leaving.closed();
                continue;
            }
            Drive::Closed => NO_WORD,
        };
        match first_of(
            &[stop.as_raw_handle(), leaving.wake().as_raw_handle()],
            Some(limit),
        ) {
            Some(0) => return false,
            // SAFETY: the event is open for as long as `leaving` exists.
            Some(_) => unsafe {
                ResetEvent(leaving.wake().as_raw_handle());
            },
            None => return true,
        }
    }
}

/// Tell of changes until there is a reason to close the folder.
fn read(
    folder: &File,
    below: bool,
    stop: &OwnedHandle,
    leaving: Option<&Leaving>,
    ready: &mut Option<&mpsc::SyncSender<io::Result<()>>>,
    heard: &mut impl FnMut(Heard),
) -> End {
    let done = match event() {
        Ok(done) => done,
        Err(error) => {
            if let Some(ready) = ready.take() {
                let _ = ready.send(Err(error));
                return End::Stopped;
            }
            return End::Gone;
        }
    };
    let handle = folder.as_raw_handle();
    let mut again = ready.is_none();
    // Windows wants it aligned as these are.
    let mut buffer = vec![0u32; BYTES / 4];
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
        if let Some(ready) = ready.take() {
            let _ = ready.send(if pending { Ok(()) } else { Err(error) });
            if !pending {
                return End::Stopped;
            }
        } else if pending && mem::take(&mut again) {
            // What happened while it was closed. From here on nothing is missed.
            heard(Heard::Lost);
        } else if !pending {
            if error.raw_os_error() == Some(ERROR_NOTIFY_ENUM_DIR as i32) {
                heard(Heard::Lost);
                continue;
            }
            return End::Gone;
        }
        let mut events = vec![stop.as_raw_handle(), done.as_raw_handle()];
        events.extend(leaving.map(|leaving| leaving.wake().as_raw_handle()));
        let end = loop {
            match first_of(&events, None) {
                Some(1) => break None,
                Some(2) => {
                    // SAFETY: it is open during the wait.
                    unsafe { ResetEvent(events[2]) };
                    match leaving.map(Leaving::drive) {
                        Some(Drive::Asked | Drive::Closed) => break Some(End::Asked),
                        Some(Drive::Gone) => break Some(End::Gone),
                        _ => {}
                    }
                }
                _ => break Some(End::Stopped),
            }
        };
        if end.is_some() {
            // SAFETY: the request is still this one. It ends below, cancelled or finished.
            unsafe { CancelIoEx(handle, &request) };
        }
        let mut bytes = 0;
        // SAFETY: this waits until Windows is done with the request and the buffer.
        let ok = unsafe { GetOverlappedResult(handle, &request, &mut bytes, 1) };
        let error = io::Error::last_os_error();
        if let Some(end) = end {
            return end;
        }
        if ok == 0 && error.raw_os_error() != Some(ERROR_NOTIFY_ENUM_DIR as i32) {
            return End::Gone;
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
    fn dropping_a_watch_releases_its_directory_handle() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let exclusive = || {
            OpenOptions::new()
                .access_mode(FILE_LIST_DIRECTORY)
                .share_mode(0)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(folder.path())
        };
        let watch = FolderWatch::new(folder.path(), false, |_| {})?;
        assert_eq!(
            exclusive()
                .expect_err("watch holds a read handle")
                .raw_os_error(),
            Some(windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION as i32),
        );
        drop(watch);
        drop(exclusive()?);
        Ok(())
    }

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
        // ReFS tells of the new name and of its contents one after the other.
        while let Ok(heard) = rx.recv_timeout(LONG) {
            assert!(matches!(heard, Heard::Changed(names) if names.contains(&"last".into())));
        }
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

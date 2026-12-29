//! Where an index reads its archive from: positioned reads, so that any
//! number of readers can share one open file without a shared offset.

use crate::Error;
use crate::error::Result;
#[cfg(unix)]
use crate::platform::FileReadAt as _;
use crate::platform::{MetadataExt as _, file_metadata};
use std::fmt;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::Arc;

/// Bytes an index can read at any offset, from any thread.
#[doc(hidden)]
pub trait Source: Send + Sync + fmt::Debug {
    /// Read into `buf` at `offset`; zero at the end.
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize>;

    /// How many bytes there are.
    fn len(&self) -> u64;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn duplicate_file(&self) -> io::Result<Option<File>> {
        Ok(None)
    }

    /// Fail when what is underneath changed since the index read it.
    fn check(&self) -> Result<()> {
        Ok(())
    }
}

/// Read as much of `buf` as there is at `offset`.
pub(crate) fn read_at_most(source: &dyn Source, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    let mut done = 0;
    while done < buf.len() {
        match source.read_at(&mut buf[done..], offset + done as u64) {
            Ok(0) => break,
            Ok(n) => done += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(done)
}

/// The file an index describes, to notice when it changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Identity {
    pub len: u64,
    pub modified: (i64, i64),
    pub device: u64,
    pub inode: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct EditRevision {
    identity: [u64; 5],
    changed: (i64, i64),
}

impl EditRevision {
    pub(crate) fn of(file: &File, metadata: &crate::platform::Metadata) -> io::Result<Self> {
        #[cfg(unix)]
        let changed = {
            let _ = file;
            (metadata.ctime(), metadata.ctime_nsec())
        };
        #[cfg(windows)]
        let changed = {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandleEx,
            };
            let mut info = FILE_BASIC_INFO::default();
            // SAFETY: the file owns the live handle and the output matches FileBasicInfo.
            if unsafe {
                GetFileInformationByHandleEx(
                    file.as_raw_handle(),
                    FileBasicInfo,
                    (&raw mut info).cast(),
                    size_of_val(&info) as u32,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            (info.ChangeTime, 0)
        };
        Ok(Self {
            identity: Identity::from_metadata(metadata).numbers(),
            changed,
        })
    }
}

impl Identity {
    pub fn of(file: &File) -> io::Result<Self> {
        Ok(Self::from_metadata(&file_metadata(file)?))
    }

    pub(crate) fn from_metadata(metadata: &crate::platform::Metadata) -> Self {
        Self {
            len: metadata.len(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            device: metadata.dev(),
            inode: metadata.ino(),
        }
    }

    /// All of it, to be stored.
    pub fn numbers(&self) -> [u64; 5] {
        [
            self.len,
            self.modified.0 as u64,
            self.modified.1 as u64,
            self.device,
            self.inode,
        ]
    }
}

/// An open archive file, as it was when indexed.
#[derive(Debug)]
pub(crate) struct FileSource {
    file: File,
    identity: Identity,
    #[cfg(windows)]
    _original: File,
}

impl FileSource {
    /// The archive in `file`, from its start wherever its offset is.
    pub fn open(file: File) -> io::Result<Arc<dyn Source>> {
        let identity = Identity::of(&file)?;
        Ok(Arc::new(Self::with_identity(file, identity)?))
    }

    pub(super) fn with_identity(file: File, identity: Identity) -> io::Result<Self> {
        // Keep Windows positioned reads on a cursor that nobody reads from sequentially.
        #[cfg(windows)]
        let original = file;
        #[cfg(windows)]
        let file = crate::platform::reopen_for_read(&original)?;
        Ok(Self {
            file,
            identity,
            // The original may own delete-on-close for this file.
            #[cfg(windows)]
            _original: original,
        })
    }
}

impl Source for FileSource {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        #[cfg(windows)]
        return std::os::windows::fs::FileExt::seek_read(&self.file, buf, offset);
        #[cfg(unix)]
        self.file.read_at(buf, offset)
    }

    fn len(&self) -> u64 {
        self.identity.len
    }

    fn duplicate_file(&self) -> io::Result<Option<File>> {
        #[cfg(unix)]
        return self.file.try_clone().map(Some);
        #[cfg(windows)]
        return Ok(crate::platform::reopen_for_read(&self.file).ok());
    }

    fn check(&self) -> Result<()> {
        if Identity::of(&self.file)? != self.identity {
            return Err(Error::source_changed(
                "the archive changed after it was opened; open it again",
            ));
        }
        Ok(())
    }
}

/// A part of another source, such as a member stored inside an archive.
#[derive(Debug)]
pub(crate) struct Window {
    pub inner: Arc<dyn Source>,
    pub start: u64,
    pub len: u64,
}

impl Source for Window {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        if offset >= self.len {
            return Ok(0);
        }
        let room = ((self.len - offset) as usize).min(buf.len());
        self.inner.read_at(&mut buf[..room], self.start + offset)
    }

    fn len(&self) -> u64 {
        self.len
    }

    fn check(&self) -> Result<()> {
        self.inner.check()
    }
}

/// What a self-extracting 7z file has behind its program, or `source` itself.
pub(crate) fn behind_program(source: &Arc<dyn Source>) -> io::Result<Arc<dyn Source>> {
    Ok(match seven_zip_start(&**source)? {
        Some(start) => Arc::new(Behind(Window {
            inner: source.clone(),
            start,
            len: source.len() - start,
        })),
        None => source.clone(),
    })
}

/// How far into a program a 7z archive may start. The largest one of 7-Zip has less than 1 MiB.
const LARGEST_PROGRAM: u64 = 4 << 20;

/// Where the 7z archive in a self-extracting file starts. None for any other file.
pub(crate) fn seven_zip_start(source: &dyn Source) -> io::Result<Option<u64>> {
    let mut start = [0; 4];
    let read = read_at_most(source, &mut start, 0)?;
    if !crate::archive::is_program(&start[..read]) {
        return Ok(None);
    }
    // A self-extracting ZIP can have a 7z archive as a member.
    if crate::archive::prefixed_zip_tail(source.len(), |at, buf| read_at_most(source, buf, at))? {
        return Ok(None);
    }
    let mut program = vec![0; source.len().min(LARGEST_PROGRAM) as usize];
    let read = read_at_most(source, &mut program, 0)?;
    // The program has the six bytes of the signature too, but no header with a right checksum.
    Ok(program[..read]
        .windows(32)
        .position(|header| {
            header.starts_with(b"7z\xbc\xaf\x27\x1c\0")
                && crc32fast::hash(&header[12..]).to_le_bytes() == header[8..12]
        })
        .map(|at| at as u64))
}

/// The end of a file, of which the start is something else.
#[derive(Debug)]
struct Behind(Window);

impl Source for Behind {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        self.0.read_at(buf, offset)
    }

    fn len(&self) -> u64 {
        self.0.len()
    }

    /// With the start, which is found again.
    fn duplicate_file(&self) -> io::Result<Option<File>> {
        self.0.inner.duplicate_file()
    }

    fn check(&self) -> Result<()> {
        self.0.check()
    }
}

/// A reader and seeker over `start..end` of a source. Positions count
/// from `start`.
#[derive(Debug, Clone)]
pub(crate) struct Cursor {
    source: Arc<dyn Source>,
    start: u64,
    end: u64,
    position: u64,
}

impl Cursor {
    pub fn new(source: Arc<dyn Source>, start: u64, len: u64) -> Self {
        let end = start.saturating_add(len).min(source.len());
        Self {
            source,
            start,
            end,
            position: 0,
        }
    }

    pub fn whole(source: Arc<dyn Source>) -> Self {
        let len = source.len();
        Self::new(source, 0, len)
    }

    pub fn len(&self) -> u64 {
        self.end - self.start
    }

    pub fn position(&self) -> u64 {
        self.position
    }
}

impl Read for Cursor {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let at = self.start + self.position;
        if at >= self.end || buf.is_empty() {
            return Ok(0);
        }
        let room = ((self.end - at) as usize).min(buf.len());
        let n = self.source.read_at(&mut buf[..room], at)?;
        self.position += n as u64;
        Ok(n)
    }
}

impl Seek for Cursor {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let target = match to {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::Current(delta) => self.position.checked_add_signed(delta),
            SeekFrom::End(delta) => self.len().checked_add_signed(delta),
        };
        let target = target
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"))?;
        self.position = target;
        Ok(target)
    }
}

#[cfg(test)]
pub(crate) mod recording {
    //! A source that records every read, for tests of what a read touches.
    use super::*;
    use std::sync::Mutex;

    #[derive(Debug, Default)]
    pub struct Recording {
        pub bytes: Vec<u8>,
        pub reads: Mutex<Vec<(u64, usize)>>,
    }

    impl Recording {
        pub fn new(bytes: Vec<u8>) -> Arc<Self> {
            Arc::new(Self {
                bytes,
                reads: Mutex::new(Vec::new()),
            })
        }

        pub fn take(&self) -> Vec<(u64, usize)> {
            std::mem::take(&mut *self.reads.lock().unwrap())
        }
    }

    impl Source for Recording {
        fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
            let start = (offset as usize).min(self.bytes.len());
            let n = buf.len().min(self.bytes.len() - start);
            buf[..n].copy_from_slice(&self.bytes[start..start + n]);
            if n > 0 {
                self.reads.lock().unwrap().push((offset, n));
            }
            Ok(n)
        }

        fn len(&self) -> u64 {
            self.bytes.len() as u64
        }
    }
}

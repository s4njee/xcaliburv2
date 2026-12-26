//! Files read and made through a held folder, and folders that can be listed, for archives.

use super::rename::{RenameStamp, rename_stamp};
use super::*;
use windows_sys::Win32::Storage::FileSystem::FILE_LIST_DIRECTORY;

impl Directory {
    /// As [`open_dir`](Self::open_dir), for [`attribute_children`](Self::attribute_children) too.
    /// It keeps nobody from renaming or removing the folder meanwhile.
    pub fn open_listed(&self, name: &OsStr) -> io::Result<Self> {
        Self::from_file(self.relative(
            name,
            DIRECTORY_ACCESS | FILE_LIST_DIRECTORY,
            SHARE,
            FILE_DIRECTORY_FILE,
            FILE_OPEN,
            0,
        )?)
    }

    /// Open a file here for reading. Links aren't followed, and nobody can write to it meanwhile.
    pub fn read_file(&self, name: &OsStr) -> io::Result<File> {
        let file = MetadataHandle(self.relative(
            name,
            GENERIC_READ | ENTRY_ACCESS,
            FILE_SHARE_READ | FILE_SHARE_DELETE,
            FILE_NON_DIRECTORY_FILE,
            FILE_OPEN,
            0,
        )?);
        refuse_reparse(file.attributes()?)?;
        Ok(file.0)
    }

    /// Make a new, empty file here, and open it. No file that exists is opened.
    pub fn create_file(&self, name: &OsStr) -> io::Result<File> {
        self.relative(
            name,
            GENERIC_READ | GENERIC_WRITE | ENTRY_ACCESS,
            FILE_SHARE_READ,
            FILE_NON_DIRECTORY_FILE,
            FILE_CREATE,
            0,
        )
    }
}

/// What [`Directory::inspect_rename`] says of an open file.
pub fn stamp_of(file: &File) -> io::Result<RenameStamp> {
    rename_stamp(&MetadataHandle(file.try_clone()?), None)
}

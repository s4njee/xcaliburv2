//! Changing a file in place (WIN-T04): a private copy that takes the file's place in one step.

use std::os::windows::io::AsRawHandle;

use windows_sys::Wdk::Storage::FileSystem::{
    FILE_RENAME_POSIX_SEMANTICS, FILE_RENAME_REPLACE_IF_EXISTS, FileRenameInformationEx,
};
use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, GetKernelObjectSecurity, GetSecurityDescriptorControl,
    OWNER_SECURITY_INFORMATION, SE_DACL_AUTO_INHERIT_REQ, SE_DACL_AUTO_INHERITED,
    SetKernelObjectSecurity, SetSecurityDescriptorControl,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_DISPOSITION_INFO, FileDispositionInfo, READ_CONTROL, WRITE_DAC, WRITE_OWNER,
};
use windows_sys::Win32::System::SystemServices::FILE_PERSISTENT_ACLS;

use super::*;

/// The exact original retained in a private edit stage during a two-rename replacement.
pub const EDIT_PREVIOUS_NAME: &str = "previous";

impl Directory {
    /// Open a staged file here to read and change it. Nobody else can meanwhile.
    pub fn edit_staged(&self, name: &OsStr) -> io::Result<File> {
        let file = MetadataHandle(self.relative(
            name,
            GENERIC_READ | GENERIC_WRITE | ENTRY_ACCESS,
            FILE_SHARE_READ,
            FILE_NON_DIRECTORY_FILE,
            FILE_OPEN,
            0,
        )?);
        refuse_reparse(file.attributes()?)?;
        if file.is_unnumbered()? {
            return Err(unsupported(
                "Files on a WebDAV drive can't be changed in place",
            ));
        }
        Ok(file.0)
    }

    /// Give a finished file here its date. Windows can date a file as it is closed after writing,
    /// so this comes after that.
    pub fn date_staged(&self, name: &OsStr, modified: std::time::SystemTime) -> io::Result<()> {
        let file = self.relative(
            name,
            ENTRY_ACCESS | FILE_WRITE_ATTRIBUTES,
            FILE_SHARE_READ,
            FILE_NON_DIRECTORY_FILE,
            FILE_OPEN,
            0,
        )?;
        file.set_times(std::fs::FileTimes::new().set_modified(modified))
    }

    /// Whether the file `name` here has no other name.
    pub fn has_one_name(&self, name: &OsStr) -> io::Result<bool> {
        self.open_entry(name)?.is_unaliased_file()
    }

    /// Give `name` here the owner and the access rules that `original` in `from` has, to the
    /// letter: also which rules came from its folder.
    pub fn take_rules_from(&self, name: &OsStr, from: &Self, original: &OsStr) -> io::Result<()> {
        if self.0.volume_info()?.1 & FILE_PERSISTENT_ACLS == 0 {
            return Ok(());
        }
        let open = |dir: &Self, name, rights| {
            dir.relative(
                name,
                ENTRY_ACCESS | READ_CONTROL | rights,
                SHARE,
                FILE_NON_DIRECTORY_FILE,
                FILE_OPEN,
                0,
            )
        };
        let (old, new) = (open(from, original, 0)?, open(self, name, 0)?);
        for (part, right) in [
            (OWNER_SECURITY_INFORMATION, WRITE_OWNER),
            (DACL_SECURITY_INFORMATION, WRITE_DAC),
        ] {
            let mut wanted = descriptor(&old, part)?;
            if wanted == descriptor(&new, part)? {
                continue;
            }
            let target = open(self, name, right)?;
            let record = wanted.as_mut_ptr().cast();
            let (mut control, mut revision) = (0, 0);
            // SAFETY: a descriptor that Windows wrote, in a buffer of ours, and a live handle that
            // may write this part.
            let done = unsafe {
                GetSecurityDescriptorControl(record, &mut control, &mut revision) != 0
                    // Without this, Windows forgets which rules came from the folder.
                    && (control & SE_DACL_AUTO_INHERITED == 0
                        || SetSecurityDescriptorControl(
                            record,
                            SE_DACL_AUTO_INHERIT_REQ,
                            SE_DACL_AUTO_INHERIT_REQ,
                        ) != 0)
                    && SetKernelObjectSecurity(target.as_raw_handle(), part, record) != 0
            };
            if !done {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }

    /// Put the finished file `staged` from `stage` in the place of the file `name` here, if both
    /// are still as they were.
    ///
    /// The old file is held open, so that nobody writes to it between the check and the step.
    /// FAT, exFAT and some shares need two renames. Keep the original in the private stage
    /// until the new file has claimed its name without overwriting.
    pub fn replace_from(
        &self,
        stage: &Self,
        staged: &OsStr,
        ready: Stamp,
        name: &OsStr,
        expected: Stamp,
    ) -> io::Result<()> {
        let mut rename = RenameRequest::new(self.0.0.as_raw_handle(), name)?;
        self.require_same_publication_volume(stage)?;
        let unchanged = |handle: &MetadataHandle, stamp: Stamp| {
            stamp
                .require_unchanged(handle.stamp()?)
                .map_err(io::Error::other)
        };
        let held = MetadataHandle(self.relative(
            name,
            GENERIC_READ | ENTRY_ACCESS,
            FILE_SHARE_READ | FILE_SHARE_DELETE,
            FILE_NON_DIRECTORY_FILE,
            FILE_OPEN,
            0,
        )?);
        unchanged(&held, expected)?;
        let source = MetadataHandle(stage.relative(
            staged,
            ENTRY_ACCESS | DELETE,
            FILE_SHARE_READ,
            FILE_NON_DIRECTORY_FILE,
            FILE_OPEN,
            0,
        )?);
        unchanged(&source, ready)?;
        self.check_directory()?;
        unchanged(&self.open_entry(name)?, expected)?;
        rename.replace_if_exists = FILE_RENAME_REPLACE_IF_EXISTS | FILE_RENAME_POSIX_SEMANTICS;
        match send_rename(&source, &rename, FileRenameInformationEx) {
            Err(error) if is_unknown_request(&error) => {
                let original = MetadataHandle(self.relative(
                    name,
                    GENERIC_READ | ENTRY_ACCESS | DELETE,
                    FILE_SHARE_READ,
                    FILE_NON_DIRECTORY_FILE,
                    FILE_OPEN,
                    0,
                )?);
                unchanged(&original, expected)?;
                drop(held);
                rename.replace_if_exists = 0;
                self.publish_after_parking(stage, &original, &rename, || {
                    self.rename_checked_handle(&source, &rename)
                })
            }
            result => result,
        }
    }

    fn publish_after_parking(
        &self,
        stage: &Self,
        original: &MetadataHandle,
        restore: &RenameRequest,
        install: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        let parked_name = OsStr::new(EDIT_PREVIOUS_NAME);
        let parked_path = stage.locator()?.join(parked_name);
        let park = RenameRequest::new(stage.0.0.as_raw_handle(), parked_name)?;
        stage.rename_checked_handle(original, &park)?;
        if let Err(error) = stage.flush_namespace().and_then(|_| install()) {
            if let Err(restore_error) = self.rename_checked_handle(original, restore) {
                return Err(io::Error::other(format!(
                    "The original is safe at {}. Publishing failed: {error}. Restoring its name failed: {restore_error}",
                    parked_path.display()
                )));
            }
            return Err(error);
        }
        self.flush_namespace()?;
        let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: this is the original's live DELETE handle, now in the private stage, and the
        // new file has already been published. The structure has the FileDispositionInfo layout.
        if unsafe {
            SetFileInformationByHandle(
                original.0.as_raw_handle(),
                FileDispositionInfo,
                (&raw const disposition).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        } == 0
        {
            return Err(io::Error::other(format!(
                "The edit was installed. The original remains at {}",
                parked_path.display()
            )));
        }
        Ok(())
    }
}

fn is_unknown_request(error: &io::Error) -> bool {
    error.raw_os_error().is_some_and(|code| {
        matches!(
            code as u32,
            ERROR_INVALID_PARAMETER
                | ERROR_NOT_SUPPORTED
                | ERROR_INVALID_FUNCTION
                | ERROR_CALL_NOT_IMPLEMENTED
        )
    })
}

/// One part of a file's security descriptor, in words for its alignment.
fn descriptor(file: &File, part: u32) -> io::Result<Vec<u64>> {
    let mut record = vec![0u64; 64];
    loop {
        let mut needed = 0;
        // SAFETY: a live handle, and a buffer as long as it says.
        let done = unsafe {
            GetKernelObjectSecurity(
                file.as_raw_handle(),
                part,
                record.as_mut_ptr().cast(),
                size_of_val(record.as_slice()) as u32,
                &mut needed,
            )
        };
        if done != 0 {
            record.truncate((needed as usize).div_ceil(8).max(1));
            return Ok(record);
        }
        let error = io::Error::last_os_error();
        let words = (needed as usize).div_ceil(8);
        if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) || words <= record.len() {
            return Err(error);
        }
        record.resize(words, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_published_edit_releases_the_parked_copy() -> io::Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = std::fs::canonicalize(fixture.path())?;
        let parent = Directory::open_verbatim(&root)?;
        let stage = parent.create_stage(".xxpart-replace-success")?;
        let name = OsStr::new("song");
        let path = root.join(name);
        std::fs::write(&path, b"original")?;
        let original = MetadataHandle(parent.relative(
            name,
            GENERIC_READ | DELETE | ENTRY_ACCESS,
            FILE_SHARE_READ,
            FILE_NON_DIRECTORY_FILE,
            FILE_OPEN,
            0,
        )?);
        let restore = RenameRequest::new(parent.0.0.as_raw_handle(), name)?;
        let new = OsStr::new("item");
        let mut edited = stage.create_staged_file(new)?;
        edited.write_all(b"edited")?;
        edited.finish()?;
        let ready = stage.open_entry(new)?.stamp()?;

        parent.publish_after_parking(&stage, &original, &restore, || {
            parent.publish_from(&stage, new, ready, name)
        })?;
        drop(original);
        assert_eq!(std::fs::read(path)?, b"edited");
        assert_eq!(std::fs::read_dir(stage.locator()?)?.count(), 0);
        Ok(())
    }

    #[test]
    fn publishing_after_parking_never_overwrites_a_new_destination() -> io::Result<()> {
        for collision in [false, true] {
            let fixture = tempfile::tempdir()?;
            let root = std::fs::canonicalize(fixture.path())?;
            let parent = Directory::open_verbatim(&root)?;
            let stage = parent.create_stage(".xxpart-replace-test")?;
            let name = OsStr::new("song");
            let path = root.join(name);
            std::fs::write(&path, b"original")?;
            let original = MetadataHandle(parent.relative(
                name,
                GENERIC_READ | DELETE | ENTRY_ACCESS,
                FILE_SHARE_READ,
                FILE_NON_DIRECTORY_FILE,
                FILE_OPEN,
                0,
            )?);
            let restore = RenameRequest::new(parent.0.0.as_raw_handle(), name)?;
            let result = parent.publish_after_parking(&stage, &original, &restore, || {
                if collision {
                    std::fs::write(&path, b"somebody else's file")?;
                }
                Err(io::Error::other("publication stopped"))
            });
            drop(original);
            let error = result.unwrap_err();
            let parked = stage.locator()?.join(EDIT_PREVIOUS_NAME);
            if collision {
                assert!(error.to_string().contains("The original is safe"));
                assert_eq!(std::fs::read(parked)?, b"original");
                assert_eq!(std::fs::read(&path)?, b"somebody else's file");
            } else {
                assert_eq!(error.to_string(), "publication stopped");
                assert!(!parked.exists());
                assert_eq!(std::fs::read(&path)?, b"original");
            }
        }
        Ok(())
    }
}

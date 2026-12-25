//! Read-only metadata for the local browser. Paths are passed to the OS unchanged.

use std::fs::{self, Metadata};
use std::io;
use std::path::Path;

pub(crate) struct LocalMetadata {
    pub metadata: Metadata,
    pub is_symlink: bool,
    #[cfg(windows)]
    pub is_reparse_point: bool,
}

pub(crate) fn read(path: &Path) -> io::Result<LocalMetadata> {
    let metadata = fs::symlink_metadata(path)?;
    let is_symlink = metadata.file_type().is_symlink();
    // Preserve Linux's link-to-directory behavior, including the dangling-link fallback.
    #[cfg(unix)]
    let metadata = if is_symlink {
        fs::metadata(path).unwrap_or(metadata)
    } else {
        metadata
    };
    #[cfg(windows)]
    let is_reparse_point = {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    };
    Ok(LocalMetadata {
        metadata,
        is_symlink,
        #[cfg(windows)]
        is_reparse_point,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_directory_and_reports_missing_path() -> io::Result<()> {
        let dir = std::env::current_exe()?.parent().unwrap().to_path_buf();
        let entry = read(&dir)?;
        assert!(entry.metadata.is_dir());
        assert!(!entry.is_symlink);
        #[cfg(windows)]
        assert!(!entry.is_reparse_point);
        let not_a_directory = std::env::current_exe()?.join("not-a-child");
        assert!(read(&not_a_directory).is_err());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn reads_a_name_with_an_unpaired_surrogate() -> io::Result<()> {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;
        use std::time::{SystemTime, UNIX_EPOCH};

        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let fixture = std::env::temp_dir().join(format!(
            "xxplorer-w1-{}-{}",
            std::process::id(),
            nonce.as_nanos()
        ));
        fs::create_dir(&fixture)?;
        let name = OsString::from_wide(&[b'x' as u16, 0xd800]);
        let path = fixture.join(&name);
        let result = (|| {
            fs::create_dir(&path)?;
            let metadata = read(&path);
            fs::remove_dir(&path)?;
            metadata
        })();
        fs::remove_dir(&fixture)?;
        assert!(path.to_str().is_none());
        assert!(result?.metadata.is_dir());
        Ok(())
    }
}

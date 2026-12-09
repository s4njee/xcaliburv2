//! Strict no-replace publication for completed, synced files.

use std::io;
use std::os::fd::AsFd;
use std::path::Path;

/// Publish a completed staged file. Deliberately do not fall back to an empty claim on
/// filesystems that lack no-replace rename: an interrupted conversion must never expose one.
pub fn publish_noreplace(
    stage: impl AsFd,
    source: impl AsRef<Path>,
    directory: impl AsFd,
    name: impl AsRef<Path>,
) -> io::Result<()> {
    rustix::fs::renameat_with(
        stage,
        source.as_ref(),
        directory,
        name.as_ref(),
        rustix::fs::RenameFlags::NOREPLACE,
    )
    .map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};

    #[test]
    fn conflict_leaves_both_files_intact() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join("stage"), b"complete").unwrap();
        fs::write(root.join("final"), b"previous").unwrap();
        let dir = File::open(root).unwrap();
        assert_eq!(
            publish_noreplace(&dir, "stage", &dir, "final")
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(root.join("stage")).unwrap(), b"complete");
        assert_eq!(fs::read(root.join("final")).unwrap(), b"previous");
        publish_noreplace(&dir, "stage", &dir, "free").unwrap();
        assert_eq!(fs::read(root.join("free")).unwrap(), b"complete");
        assert!(!root.join("stage").exists());
    }
}

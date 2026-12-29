//! Windows regular-file staging for the future transfer worker.

use std::{ffi::OsStr, io};

use xx_core::windows_path::validate_new_name;
use xx_winapi::directory::Flush;
use xx_winapi::file_identity::Stamp;

use super::{Dir, invalid_name};

pub use xx_winapi::directory::copy::{
    CopyError, CopyPublication, MetadataDifference, SHARED_FROM, StagedCopy, UPLOAD,
};

impl Dir {
    /// Stage completed data and metadata under one fresh name. No publication has occurred.
    /// `self` supplies the creation-parent ACL, so the caller chooses the intended inheritance.
    pub fn copy_regular_from(
        &self,
        from: &Dir,
        from_name: &OsStr,
        expected: Stamp,
        stage_name: &OsStr,
        progress: impl FnMut(u64) -> io::Result<()>,
    ) -> Result<StagedCopy, CopyError> {
        self.copy_regular_with(from, from_name, expected, stage_name, Flush::Now, progress)
    }

    pub(super) fn copy_regular_with(
        &self,
        from: &Dir,
        from_name: &OsStr,
        expected: Stamp,
        stage_name: &OsStr,
        flush: Flush,
        progress: impl FnMut(u64) -> io::Result<()>,
    ) -> Result<StagedCopy, CopyError> {
        validate_new_name(stage_name).map_err(invalid_name)?;
        (self.0).copy_regular_with(&from.0, from_name, expected, stage_name, flush, progress)
    }

    /// Publish with no replacement. Check the separate metadata result before reporting
    /// fidelity. The method never reports a completed native rename as a failed rename.
    pub fn publish_regular_copy(
        &self,
        stage: &Dir,
        stage_name: &OsStr,
        copy: &StagedCopy,
        final_name: &OsStr,
    ) -> io::Result<CopyPublication> {
        validate_new_name(final_name).map_err(invalid_name)?;
        self.0
            .publish_regular_copy(&stage.0, stage_name, copy, final_name)
    }
}

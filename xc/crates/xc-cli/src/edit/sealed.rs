//! Change an archive inside age. The same people, or the same passphrase, open the new one.

use crate::age_args;
use crate::backup::{self, Hashing};
use crate::diagnostics::Result;
use crate::passwd;
use crate::rekey::Beside;
use std::fs::Metadata;
use std::io::Write;
use std::path::Path;
use xc_core::archive::Format;
use xc_core::codec::ZstdSeekIndex;
use xc_core::envelope::{self, IdentityScope, Kept};

pub(crate) struct Sealed {
    kept: Kept,
    beside: Beside,
    _keys: Option<IdentityScope>,
}

impl Sealed {
    /// None if the archive at `path` is not inside age. The keys are this thread's until this is
    /// dropped.
    pub(crate) fn new(
        path: &Path,
        open: &age_args::Open,
        password: &passwd::Input,
    ) -> Result<Option<Self>> {
        if age_args::header(path)?.is_none() {
            return Ok(None);
        }
        let beside = Beside::new(path)?;
        let keys = open.install(password, path, true)?;
        Ok(Some(Self {
            kept: envelope::keep(path)?,
            beside,
            _keys: keys,
        }))
    }

    /// Write the archive that `encode` makes in place of the one at `path`, which was `before`.
    pub(crate) fn replace(
        self,
        path: &Path,
        before: &Metadata,
        format: Format,
        encode: impl FnOnce(&mut dyn Write) -> xc_core::Result<Option<ZstdSeekIndex>>,
        unchanged: impl FnOnce() -> xc_core::Result<()>,
    ) -> Result<()> {
        let stage = xc_core::stage_output(path, Some(before))?;
        let mut writer = Hashing::new(stage.reopen()?);
        let opens = self.kept.write(format, &mut writer, encode)?;
        writer.flush()?;
        let digest = writer.hex();
        envelope::with_identities(vec![opens], || backup::inspect_build(stage.path(), &digest))?;
        stage.as_file().set_permissions(before.permissions())?;
        self.beside.publish(stage, unchanged)
    }
}

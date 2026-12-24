//! Change an archive inside age. The same people, or the same passphrase, open the new one.

use super::Options;
use crate::age_args;
use crate::backup::{self, Hashing};
use crate::diagnostics::Result;
use crate::rekey::Beside;
use std::fs::Metadata;
use std::io::Write;
use std::path::Path;
use xc_core::archive::Format;
use xc_core::codec::ZstdSeekIndex;
use xc_core::envelope::{self, IdentityScope, Kept};
use xc_core::manifest;

pub(super) struct Sealed {
    kept: Kept,
    beside: Beside,
    _keys: Option<IdentityScope>,
}

impl Sealed {
    /// None if the archive at `path` is not inside age. The keys are this thread's until this is
    /// dropped.
    pub(super) fn new(path: &Path, options: &Options) -> Result<Option<Self>> {
        if age_args::header(path)?.is_none() {
            return Ok(None);
        }
        let beside = Beside::new(path)?;
        let keys = options.open.install(&options.password, path, true)?;
        Ok(Some(Self {
            kept: envelope::keep(path)?,
            beside,
            _keys: keys,
        }))
    }

    /// Write the archive that `encode` makes in place of the one at `path`, which was `before`.
    pub(super) fn replace(
        self,
        path: &Path,
        before: &Metadata,
        format: Format,
        encode: impl FnOnce(&mut dyn Write) -> xc_core::Result<Option<ZstdSeekIndex>>,
        unchanged: impl FnOnce() -> xc_core::Result<()>,
    ) -> Result<()> {
        let inside = self.kept.manifest;
        let sealing = age_args::Sealed {
            to: self.kept.seal,
            armor: self.kept.armored,
            pad: self.kept.padded,
        };
        let stage = xc_core::stage_output(path, Some(before))?;
        let mut writer = Hashing::new(stage.reopen()?);
        let mut encode = Some(encode);
        let opens =
            backup::sealed_write(Some(&sealing), format, &mut writer, &mut |output, key| {
                let encode = encode.take().expect("written once");
                let Some(inside) = &inside else {
                    return encode(output);
                };
                let options = manifest::MemberOptions {
                    algorithms: &inside.algorithms,
                    outboard: false,
                    key,
                };
                manifest::write_with_manifest(output, options, encode, |archive| {
                    backup::manifest_header(format, None, None, archive, false)
                })
            })?;
        writer.flush()?;
        let digest = writer.hex();
        let opens = opens.expect("it is inside age");
        envelope::with_identities(vec![opens], || backup::inspect_build(stage.path(), &digest))?;
        stage.as_file().set_permissions(before.permissions())?;
        self.beside.publish(stage, unchanged)
    }
}

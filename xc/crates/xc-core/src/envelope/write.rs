//! Write an archive inside age: its armour, its padding, and the manifest in it.

use super::{Identity, Kept, Seal, Sealer, armor, can_pad, pad};
use crate::archive::Format;
use crate::codec::ZstdSeekIndex;
use crate::manifest::{self, DigestKey};
use crate::{Error, Result};
use std::io::{self, Write};

/// Writes an archive, and returns the index of a seekable tar.zst, whose table at the end is still
/// to be written. The key is for the digests in a manifest inside.
pub type Encode<'a> =
    dyn FnMut(&mut dyn Write, Option<&DigestKey>) -> Result<Option<ZstdSeekIndex>> + 'a;

/// Encrypt the `format` archive that `encode` writes into `output`: as text with `armored`, and
/// with a size that tells little with `padded`, if the format allows it. The result opens the new
/// file and no other.
pub fn write_archive(
    seal: &Seal,
    (armored, padded): (bool, bool),
    format: Format,
    output: &mut dyn Write,
    encode: &mut Encode<'_>,
) -> Result<Identity> {
    if !matches!(format, Format::Tar(_) | Format::Zip) {
        return Err(Error::unsupported_format(
            "xc writes a tar or a ZIP inside age, but no 7z or RAR, because that would leave a \
             copy on the disk that is not encrypted",
        ));
    }
    let mut write = |sealer: &mut dyn Write, key: &DigestKey| -> Result<()> {
        let mut output = Counting(sealer, 0);
        let index = encode(&mut output, Some(key))?;
        if padded && can_pad(format) {
            pad(format, index, output.1, output.0)?;
        } else if let Some(index) = index {
            index.end(&mut output)?;
        }
        Ok(())
    };
    fn wrap<W: Write>(
        (mut sealer, key): (Sealer<W>, super::KnownKey),
        write: &mut dyn FnMut(&mut dyn Write, &DigestKey) -> Result<()>,
    ) -> Result<(W, Identity)> {
        write(&mut sealer, &key.digest_key())?;
        Ok((sealer.finish()?, key.identity()))
    }
    if armored {
        let (text, opens) = wrap(seal.wrap_known(armor(output)?)?, &mut write)?;
        text.finish()?;
        Ok(opens)
    } else {
        Ok(wrap(seal.wrap_known(output)?, &mut write)?.1)
    }
}

struct Counting<'a>(&'a mut dyn Write, u64);

impl Write for Counting<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let count = self.0.write(buf)?;
        self.1 += count as u64;
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl Kept {
    /// Write the archive that replaces the one that was looked at, as that one was written: for the
    /// same people, as text or not, padded or not, and with a manifest inside or none. The result
    /// opens the new file and no other.
    pub fn write(
        &self,
        format: Format,
        output: &mut dyn Write,
        encode: impl FnOnce(&mut dyn Write) -> Result<Option<ZstdSeekIndex>>,
    ) -> Result<Identity> {
        let mut encode = Some(encode);
        let how = (self.armored, self.padded);
        write_archive(&self.seal, how, format, output, &mut |output, key| {
            let encode = encode.take().expect("written once");
            let Some(inside) = &self.manifest else {
                return encode(output);
            };
            let options = manifest::MemberOptions {
                algorithms: &inside.algorithms,
                outboard: false,
                key,
            };
            manifest::write_with_manifest(output, options, encode, |archive| {
                manifest::Header::describing(format, None, None, archive, false)
            })
        })
    }
}

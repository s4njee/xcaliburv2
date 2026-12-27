//! Finding the header fields whose codes zbus doesn't know, which the D-Bus specification asks to be
//! ignored (RUSTSEC-2026-0724). Carried over from zbus 6.9, whose parser is a different one.

use std::ops::Range;

use zvariant::{Endian, Signature, serialized::Format};

use super::{MIN_MESSAGE_SIZE, PRIMARY_HEADER_SIZE};

/// How many containers a value can be in, which also bounds the recursion.
const MAX_DEPTH: u8 = 64;

/// Where the known fields of a message lie, if it has unknown ones too.
///
/// `None` if all its fields are known, or if they can't be told apart: then the whole array is
/// deserialized, which finds what is wrong with it.
pub(super) fn known_beside_unknown(
    message: &[u8],
    endian: Endian,
    fields_len: u32,
) -> Option<Vec<Range<usize>>> {
    let end = MIN_MESSAGE_SIZE.checked_add(fields_len as usize)?;
    let mut input = Input {
        bytes: message.get(..end)?,
        pos: PRIMARY_HEADER_SIZE + 4,
        endian,
    };
    let mut known = Vec::new();
    let mut unknown = false;
    while input.pos < end {
        input.align(8)?;
        let start = input.pos;
        let code = input.byte()?;
        // The variant is in the array of the fields, and in the structure of its field.
        input.skip_variant(2)?;
        match code {
            0 => return None,
            1..=9 => known.push(start..input.pos),
            _ => unknown = true,
        }
    }

    unknown.then_some(known)
}

struct Input<'m> {
    bytes: &'m [u8],
    /// From the start of the message, which is what values are aligned to.
    pos: usize,
    endian: Endian,
}

impl<'m> Input<'m> {
    fn take(&mut self, len: usize) -> Option<&'m [u8]> {
        let end = self.pos.checked_add(len)?;
        let taken = self.bytes.get(self.pos..end)?;
        self.pos = end;
        Some(taken)
    }

    fn byte(&mut self) -> Option<u8> {
        self.take(1).map(|taken| taken[0])
    }

    fn len(&mut self) -> Option<usize> {
        self.take(4)
            .map(|taken| self.endian.read_u32(taken) as usize)
    }

    fn align(&mut self, alignment: usize) -> Option<()> {
        let padding = self.pos.wrapping_neg() % alignment;
        self.take(padding)?
            .iter()
            .all(|byte| *byte == 0)
            .then_some(())
    }

    /// Skip a variant in `depth` containers: the signature of its value, then the value.
    fn skip_variant(&mut self, depth: u8) -> Option<()> {
        let len = self.byte()?;
        let signature = self.take(len.into())?;
        // A value has a type, and the maybe type is not one of D-Bus.
        if self.byte()? != 0 || signature.is_empty() || signature.contains(&b'm') {
            return None;
        }
        self.skip_value(&Signature::from_bytes(signature).ok()?, depth + 1)
    }

    /// Skip a value in `depth` containers, reading only what tells where it ends.
    fn skip_value(&mut self, signature: &Signature, depth: u8) -> Option<()> {
        if depth > MAX_DEPTH {
            return None;
        }
        let alignment = signature.alignment(Format::DBus);
        self.align(alignment)?;
        match signature {
            // The length doesn't count the 0 that ends a string or a signature.
            Signature::Str | Signature::ObjectPath => {
                let len = self.len()?;
                self.take(len)?;
                self.byte()?;
            }
            Signature::Signature => {
                let len = self.byte()?;
                self.take(len.into())?;
                self.byte()?;
            }
            Signature::Variant => self.skip_variant(depth)?,
            // The length doesn't count the padding before the first element.
            Signature::Array(element) => {
                let len = self.len()?;
                self.align(element.alignment(Format::DBus))?;
                self.take(len)?;
            }
            Signature::Dict { .. } => {
                let len = self.len()?;
                self.align(8)?;
                self.take(len)?;
            }
            Signature::Structure(fields) => {
                for field in fields.iter() {
                    self.skip_value(field, depth + 1)?;
                }
            }
            // The other types are of a fixed size, which is their alignment.
            _ => {
                self.take(alignment)?;
            }
        }
        Some(())
    }
}

//! The decoders the fuzz targets reach inside `transfer`: a sender's stream without the
//! session around it, and the indexes both ends read back from storage.

use std::io;
use std::sync::Arc;

use xs_wire::Frame;

use crate::protocol::{bad, frame_type, Options};
use crate::{idmap, xattr};

use super::receiver::dir::{parse_dir, DirectoryBudget};
use super::receiver::{data, index};

/// What a receiver's reader keeps between frames.
pub(crate) struct Decoding<'a> {
    opts: &'a Options,
    features: u64,
    streams: xattr::Incoming,
    ids: idmap::Receiver,
    seen: Vec<bool>,
    budget: Arc<DirectoryBudget>,
}

impl<'a> Decoding<'a> {
    pub(crate) fn new(opts: &'a Options, features: u64) -> Self {
        Self {
            opts,
            features,
            streams: xattr::Incoming::new(),
            ids: idmap::Receiver::default(),
            seen: Vec::new(),
            budget: Arc::default(),
        }
    }

    pub(crate) fn frame(&mut self, frame: Frame) -> io::Result<()> {
        match frame.kind {
            frame_type::DIR => {
                let dir = parse_dir(
                    self.opts,
                    self.features,
                    &frame,
                    &mut self.streams,
                    &self.ids,
                    &mut self.seen,
                    &self.budget,
                    None,
                )?;
                for entry in &dir.entries {
                    // A name that is more than one component would be written outside its directory.
                    assert!(!entry.name.is_empty() && entry.name != b"." && entry.name != b"..");
                    assert!(!entry.name.contains(&b'/') && !entry.name.contains(&0));
                }
                Ok(())
            }
            frame_type::DATA => data::decode_data(frame.payload, self.features).map(|_| ()),
            frame_type::XATTR_START..=frame_type::XATTR_END => self.streams.receive(frame.kind, &frame.payload, self.features),
            frame_type::IDMAP => {
                let entries = xs_wire::idmap::decode(&frame.payload);
                assert_eq!(xs_wire::idmap::decode(&xs_wire::idmap::encode(&entries).payload), entries);
                Ok(())
            }
            other => bad(format!("protocol error: unexpected frame {other}")),
        }
    }
}

/// The `--dest-index` record, with its checksum made right first.
pub(crate) fn dest_index(data: &[u8]) {
    let mut body = data.to_vec();
    body.extend_from_slice(&crate::ffi::xxh3_64(data).to_le_bytes());
    index::fuzz_decode(&body);
}

/// A bucket's index, which another program may have written.
pub(crate) fn bucket_index(data: &[u8]) {
    super::objstore::fuzz_decode_index(data);
}

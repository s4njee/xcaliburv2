//! What the targets share.
#![allow(dead_code)]

use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::{fs, io};
use xc_core::browse::{ArchiveIndex, ArchiveSource, ListOptions, OpenOptions};

/// Decoded bytes read from one input: small inputs can hold very large runs.
pub const MOST: u64 = 4 << 20;

/// How much of a cached index names its archive: magic, version, byte order, the path `input` with
/// its length, and five numbers.
pub const IDENTITY: usize = 16 + 8 + 5 + 40;

/// An archive in memory.
#[derive(Debug)]
pub struct Memory(pub Vec<u8>);

impl ArchiveSource for Memory {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(self.0.len());
        let len = buf.len().min(self.0.len() - start);
        buf[..len].copy_from_slice(&self.0[start..start + len]);
        Ok(len)
    }

    fn len(&self) -> u64 {
        self.0.len() as u64
    }
}

/// This process's directory below the one `fuzz.sh` made.
pub fn work() -> PathBuf {
    let base = std::env::var_os("XC_FUZZ_WORK").expect("run this through fuzz.sh");
    let dir = PathBuf::from(base).join(std::process::id().to_string());
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Ask an index everything a browser would.
pub fn browse(index: &ArchiveIndex) {
    let mut left = MOST;
    let mut buffer = [0; 8192];
    for info in index.entries().take(200) {
        assert_eq!(index.entry(info.id).unwrap().name, info.name);
        let Ok(reader) = index.read(info.id) else {
            continue;
        };
        let mut reader = reader.take(left);
        while let Ok(count @ 1..) = reader.read(&mut buffer) {
            left -= count as u64;
        }
        if left == 0 {
            break;
        }
    }
    assert_eq!(index.entry_names().count(), index.len());
    index.info();
    let tree = index.tree();
    tree.list(tree.root(), &ListOptions::default());
}

pub fn open(bytes: &[u8], validator: Option<&str>, options: &OpenOptions) -> Option<ArchiveIndex> {
    ArchiveIndex::open_source(
        "input".as_ref(),
        Arc::new(Memory(bytes.to_vec())),
        validator,
        options,
    )
    .ok()
}

//! What a small change to a file took away, so that Undo can build the old file from the new one.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};

/// Kept apart from the rest: old MP3 files end with a second, 128-byte tag, which would
/// otherwise make everything between the two count as different.
const TAIL: u64 = 128;
pub(crate) const BLOCK: usize = 128 << 10;

/// Old and new are `head | middle | shared | tail`. `head` and `shared` are the same in both;
/// the old middle and tail are kept in a file beside the journal.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Patch {
    head: u64,
    middle: u64,
    shared: u64,
    tail: u64,
    pub(crate) old: [u8; 32],
    pub(crate) new: [u8; 32],
}

impl Patch {
    /// `None` if the two are the same.
    pub(crate) fn between(old: &mut File, new: &mut File) -> anyhow::Result<Option<Self>> {
        let (old_len, new_len) = (old.metadata()?.len(), new.metadata()?.len());
        ensure!(new_len > 0, "The changed file is empty");
        let (old_hash, new_hash) = (hash(old)?, hash(new)?);
        if old_hash == new_hash {
            return Ok(None);
        }
        let tail = TAIL.min(old_len).min(new_len);
        let (old_rest, new_rest) = (old_len - tail, new_len - tail);
        let most = old_rest.min(new_rest);
        let head = same_from_start(old, new, most)?;
        let shared = same_from_end(old, old_rest, new, new_rest, most - head)?;
        Ok(Some(Self {
            head,
            middle: old_rest - head - shared,
            shared,
            tail,
            old: old_hash,
            new: new_hash,
        }))
    }

    /// Write the old middle and tail to `kept`, and check that they bring the old file back.
    pub(crate) fn keep(&self, old: &mut File, new: &mut File, kept: &Path) -> anyhow::Result<()> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut out = options.open(kept)?;
        old.seek(SeekFrom::Start(self.head))?;
        copy_exactly(old, &mut out, self.middle)?;
        old.seek(SeekFrom::Current(i64::try_from(self.shared)?))?;
        copy_exactly(old, &mut out, self.tail)?;
        out.sync_all()?;
        // A folder has no such step on Windows, which writes the name with the file.
        #[cfg(unix)]
        File::open(kept.parent().context("Missing Undo folder")?)?.sync_all()?;
        out.rewind()?;
        let mut check = blake3::Hasher::new();
        self.rebuild(new, &mut out, &mut check)?;
        ensure!(
            *check.finalize().as_bytes() == self.old,
            "The file changed while it was read"
        );
        Ok(())
    }

    pub(crate) fn rebuild(
        &self,
        new: &mut File,
        kept: &mut File,
        out: &mut impl Write,
    ) -> anyhow::Result<()> {
        let end = new.metadata()?.len();
        let shared = end
            .checked_sub(self.tail + self.shared)
            .context("The file is shorter than it was")?;
        new.rewind()?;
        copy_exactly(new, out, self.head)?;
        copy_exactly(kept, out, self.middle)?;
        new.seek(SeekFrom::Start(shared))?;
        copy_exactly(new, out, self.shared)?;
        copy_exactly(kept, out, self.tail)
    }
}

pub(crate) fn hash(file: &mut File) -> anyhow::Result<[u8; 32]> {
    file.rewind()?;
    let mut hasher = blake3::Hasher::new();
    std::io::copy(
        &mut std::io::BufReader::with_capacity(BLOCK, file),
        &mut hasher,
    )?;
    Ok(*hasher.finalize().as_bytes())
}

fn copy_exactly(from: &mut File, to: &mut impl Write, len: u64) -> anyhow::Result<()> {
    ensure!(
        std::io::copy(&mut from.take(len), to)? == len,
        "The file ended early"
    );
    Ok(())
}

fn same_from_start(a: &mut File, b: &mut File, most: u64) -> anyhow::Result<u64> {
    a.rewind()?;
    b.rewind()?;
    let (mut left, mut right) = (vec![0; BLOCK], vec![0; BLOCK]);
    let mut same = 0;
    while same < most {
        let want = usize::try_from(most - same).unwrap_or(BLOCK).min(BLOCK);
        a.read_exact(&mut left[..want])?;
        b.read_exact(&mut right[..want])?;
        let equal = (left[..want].iter().zip(&right[..want]))
            .take_while(|(x, y)| x == y)
            .count();
        same += equal as u64;
        if equal < want {
            break;
        }
    }
    Ok(same)
}

fn same_from_end(
    a: &mut File,
    a_end: u64,
    b: &mut File,
    b_end: u64,
    most: u64,
) -> anyhow::Result<u64> {
    let (mut left, mut right) = (vec![0; BLOCK], vec![0; BLOCK]);
    let mut same = 0;
    while same < most {
        let want = usize::try_from(most - same).unwrap_or(BLOCK).min(BLOCK);
        a.seek(SeekFrom::Start(a_end - same - want as u64))?;
        b.seek(SeekFrom::Start(b_end - same - want as u64))?;
        a.read_exact(&mut left[..want])?;
        b.read_exact(&mut right[..want])?;
        let equal = (left[..want].iter().rev())
            .zip(right[..want].iter().rev())
            .take_while(|(x, y)| x == y)
            .count();
        same += equal as u64;
        if equal < want {
            break;
        }
    }
    Ok(same)
}

//! The worker side of a backup: read files, find their holes, hash their
//! content and collect their attributes.

use crate::attributes;
use crate::files_cache::{Stable, read_stable_special};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, mpsc};
use xb_format::Metadata;
use xb_format::snapshot::Chunking;

/// How many entries the workers may run ahead of the writer, and how many
/// bytes of content may wait for it.
const WINDOW: usize = 4096;
const BUDGET: u64 = 128 << 20;
const BUFFER: usize = 256 << 10;
/// A file with more pieces than this is stored without its holes.
const MAX_EXTENTS: usize = 100_000;

pub(super) enum Hashed {
    Whole {
        id: String,
        data: Vec<u8>,
        b3: String,
        extents: Option<Vec<Range<u64>>>,
    },
    Chunked {
        b3: String,
        len: u64,
        chunks: Vec<Chunk>,
        extents: Option<Vec<Range<u64>>>,
    },
}

pub(super) struct Chunk {
    pub id: String,
    pub offset: u64,
    pub len: usize,
}

pub(super) struct Task {
    pub path: PathBuf,
    /// `None` reads the attributes only.
    pub content: Option<Content>,
}

#[derive(Clone, Copy)]
pub(super) struct Content {
    pub size: u64,
    pub holes: bool,
    /// Read a block device like a file.
    pub special: bool,
}

pub(super) struct Done {
    pub content: Option<Stable<Hashed>>,
    /// Holds the attributes only. The scan has the rest.
    pub attributes: Metadata,
    pub notes: Vec<String>,
}

pub(super) struct Reader<'a> {
    pub chunking: &'a Chunking,
    pub hasher: blake3::Hasher,
    pub keyed: bool,
}

fn hex(hash: blake3::Hash) -> String {
    hash.to_hex().to_string()
}

impl Reader<'_> {
    pub fn read(&self, task: &Task) -> io::Result<Done> {
        let content = task
            .content
            .map(|content| self.content(&task.path, content))
            .transpose()?;
        let mut attributes = Metadata::default();
        let notes = if task.content.is_some_and(|content| content.special) {
            Vec::new()
        } else {
            attributes::read(&task.path, &mut attributes)?
        };
        Ok(Done {
            content,
            attributes,
            notes,
        })
    }

    /// Read and hash one file. A file at or above the chunking threshold is
    /// cut with FastCDC-2020 and each chunk gets its own ID.
    pub fn content(&self, path: &Path, content: Content) -> io::Result<Stable<Hashed>> {
        read_stable_special(path, content.special, |file| {
            // A device has no size in its inode.
            let len = file.seek(SeekFrom::End(0))?;
            let mut extents = if content.holes && !content.special {
                data_extents(file, len)?
            } else {
                None
            };
            file.rewind()?;
            // What is appended from here on belongs to the next backup.
            let mut input = Counted {
                input: file.take(len),
                position: 0,
                extents: &mut extents,
            };
            if len >= self.chunking.threshold {
                self.chunked(&mut input)
            } else {
                self.whole(&mut input, len)
            }
            .map(|hashed| hashed.with_extents(extents, len))
        })
    }

    fn whole(&self, input: &mut impl Read, len: u64) -> io::Result<Hashed> {
        let mut data = Vec::with_capacity(len as usize);
        input.read_to_end(&mut data)?;
        let b3 = hex(blake3::hash(&data));
        let id = if self.keyed {
            hex(self.hasher.clone().update(&data).finalize())
        } else {
            b3.clone()
        };
        Ok(Hashed::Whole {
            id,
            data,
            b3,
            extents: None,
        })
    }

    fn chunked(&self, input: &mut impl Read) -> io::Result<Hashed> {
        let mut b3 = blake3::Hasher::new();
        let mut chunks = Vec::new();
        let mut len = 0;
        for chunk in fastcdc::v2020::StreamCDC::new(
            input,
            self.chunking.min as usize,
            self.chunking.avg as usize,
            self.chunking.max as usize,
        ) {
            let chunk = chunk.map_err(|error| match error {
                fastcdc::v2020::Error::IoError(error) => error,
                error => io::Error::other(error),
            })?;
            b3.update(&chunk.data);
            len += chunk.data.len() as u64;
            chunks.push(Chunk {
                id: hex(self.hasher.clone().update(&chunk.data).finalize()),
                offset: chunk.offset,
                len: chunk.data.len(),
            });
        }
        Ok(Hashed::Chunked {
            b3: hex(b3.finalize()),
            len,
            chunks,
            extents: None,
        })
    }
}

impl Hashed {
    fn with_extents(mut self, found: Option<Vec<Range<u64>>>, expected: u64) -> Self {
        let (Self::Whole { extents, .. } | Self::Chunked { extents, .. }) = &mut self;
        *extents = found;
        // The map describes a file that has shrunk since.
        if self.len() != expected {
            let (Self::Whole { extents, .. } | Self::Chunked { extents, .. }) = &mut self;
            *extents = None;
        }
        self
    }

    pub fn len(&self) -> u64 {
        match self {
            Self::Whole { data, .. } => data.len() as u64,
            Self::Chunked { len, .. } => *len,
        }
    }
}

/// Watches what is read. If a hole has data by now, the map is dropped.
struct Counted<'a, R> {
    input: R,
    position: u64,
    extents: &'a mut Option<Vec<Range<u64>>>,
}

impl<R: Read> Read for Counted<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let limit = buffer.len().min(BUFFER.max(1 << 20));
        let n = self.input.read(&mut buffer[..limit])?;
        if let Some(extents) = &*self.extents
            && !holes_are_zero(extents, self.position, &buffer[..n])
        {
            *self.extents = None;
        }
        self.position += n as u64;
        Ok(n)
    }
}

fn holes_are_zero(extents: &[Range<u64>], offset: u64, bytes: &[u8]) -> bool {
    let end = offset + bytes.len() as u64;
    let zero = |from: u64, to: u64| {
        bytes[(from - offset) as usize..(to - offset) as usize]
            .iter()
            .all(|&byte| byte == 0)
    };
    let mut position = offset;
    let first = extents.partition_point(|extent| extent.end <= offset);
    for extent in &extents[first..] {
        if extent.start >= end {
            break;
        }
        if extent.start > position && !zero(position, extent.start) {
            return false;
        }
        position = extent.end.min(end);
    }
    position >= end || zero(position, end)
}

/// Where a file with holes has data. `None` if it has none, or if the file
/// system cannot say.
fn data_extents(file: &File, len: u64) -> io::Result<Option<Vec<Range<u64>>>> {
    use rustix::fs::{SeekFrom, seek};
    use rustix::io::Errno;
    let mut extents: Vec<Range<u64>> = Vec::new();
    let mut position = 0;
    while position < len {
        let start = match seek(file, SeekFrom::Data(position)) {
            Ok(start) => start,
            Err(Errno::NXIO) => break,
            Err(_) => return Ok(None),
        };
        if start >= len {
            break;
        }
        let end = match seek(file, SeekFrom::Hole(start)) {
            Ok(end) if end > start => end.min(len),
            _ => return Ok(None),
        };
        extents.push(start..end);
        if extents.len() > MAX_EXTENTS {
            return Ok(None);
        }
        position = end;
    }
    let full = matches!(extents.as_slice(), [only] if *only == (0..len));
    Ok((len > 0 && !full).then_some(extents))
}

/// Lets workers run a bounded way ahead of the writer, and stops them when
/// it is done or has failed.
pub(super) struct Gate {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    next: usize,
    consumed: usize,
    waiting: u64,
    stop: bool,
}

impl Gate {
    pub fn new() -> Self {
        Self {
            state: Mutex::default(),
            changed: Condvar::new(),
        }
    }

    pub fn claim(&self, tasks: &[Task], threshold: u64) -> Option<usize> {
        let mut state = self.state.lock().unwrap();
        loop {
            let task = tasks.get(state.next).filter(|_| !state.stop)?;
            let cost = cost(task, threshold);
            if state.next < state.consumed + WINDOW
                && (state.waiting == 0 || state.waiting + cost <= BUDGET)
            {
                state.next += 1;
                state.waiting += cost;
                return Some(state.next - 1);
            }
            state = self.changed.wait(state).unwrap();
        }
    }

    fn consumed(&self, cost: u64) {
        let mut state = self.state.lock().unwrap();
        state.consumed += 1;
        state.waiting -= cost;
        // Waiting for some room keeps the workers from waking for each file.
        let room = state.waiting <= BUDGET / 2 && state.next - state.consumed <= WINDOW / 2;
        drop(state);
        if room {
            self.changed.notify_all();
        }
    }

    pub fn stop(&self) {
        self.state.lock().unwrap().stop = true;
        self.changed.notify_all();
    }
}

/// The content that waits in memory after a task is done.
fn cost(task: &Task, threshold: u64) -> u64 {
    task.content
        .map_or(0, |content| content.size)
        .min(threshold)
}

/// Results in the order of their tasks.
pub(super) struct Results<'a> {
    pub done: mpsc::Receiver<(usize, io::Result<Done>)>,
    pub early: BTreeMap<usize, io::Result<Done>>,
    pub gate: &'a Gate,
    pub tasks: &'a [Task],
    pub threshold: u64,
}

impl Results<'_> {
    pub fn take(&mut self, task: usize) -> io::Result<Done> {
        let result = loop {
            if let Some(result) = self.early.remove(&task) {
                break result;
            }
            let (i, result) = self
                .done
                .recv()
                .map_err(|_| io::Error::other("the reading threads stopped early"))?;
            self.early.insert(i, result);
        };
        self.gate.consumed(cost(&self.tasks[task], self.threshold));
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hole_with_data_in_it_is_noticed() {
        let extents = [4..8, 12..16];
        let mut bytes = [0u8; 20];
        bytes[4..8].fill(1);
        bytes[12..16].fill(1);
        for split in 0..20 {
            assert!(holes_are_zero(&extents, 0, &bytes[..split]));
            assert!(holes_are_zero(&extents, split as u64, &bytes[split..]));
        }
        for hole in [0, 3, 8, 11, 16, 19] {
            let mut bytes = bytes;
            bytes[hole] = 1;
            assert!(!holes_are_zero(&extents, 0, &bytes), "{hole}");
        }
        assert!(!holes_are_zero(&[], 0, &[0, 1]));
    }
}

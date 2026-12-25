//! Sorts more rows than fit in memory, with the help of a temporary file.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, Write};
use std::ops::Range;
use std::os::unix::fs::FileExt;

/// How much waits in memory before it goes to the file.
const LIMIT: usize = 16 << 20;
const BUFFER: usize = 32 << 10;

struct Row {
    key: Range<usize>,
    end: usize,
}

/// Takes rows in any order. Rows with equal keys keep theirs.
#[derive(Default)]
pub struct Sorter {
    limit: Option<usize>,
    buffer: Vec<u8>,
    rows: Vec<Row>,
    file: Option<File>,
    /// Sorted stretches of the file.
    runs: Vec<Range<u64>>,
}

impl Sorter {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    fn with_limit(limit: usize) -> Self {
        Self {
            limit: Some(limit),
            ..Self::default()
        }
    }

    pub fn push(&mut self, key: &[u8], value: &[u8]) -> io::Result<()> {
        let start = self.buffer.len();
        self.buffer.extend_from_slice(key);
        self.buffer.extend_from_slice(value);
        self.rows.push(Row {
            key: start..start + key.len(),
            end: self.buffer.len(),
        });
        let used = self.buffer.len() + self.rows.len() * size_of::<Row>();
        if used >= self.limit.unwrap_or(LIMIT) {
            self.spill()?;
        }
        Ok(())
    }

    fn spill(&mut self) -> io::Result<()> {
        if self.rows.is_empty() {
            return Ok(());
        }
        let buffer = &self.buffer;
        self.rows
            .sort_by(|a, b| buffer[a.key.clone()].cmp(&buffer[b.key.clone()]));
        let file = match &mut self.file {
            Some(file) => file,
            none => none.insert(tempfile::tempfile()?),
        };
        let start = file.stream_position()?;
        let mut out = BufWriter::with_capacity(256 << 10, &mut *file);
        for row in &self.rows {
            for len in [row.key.len(), row.end - row.key.end] {
                let len = u32::try_from(len).map_err(io::Error::other)?;
                out.write_all(&len.to_le_bytes())?;
            }
            out.write_all(&buffer[row.key.start..row.end])?;
        }
        out.flush()?;
        drop(out);
        self.runs.push(start..file.stream_position()?);
        self.buffer.clear();
        self.rows.clear();
        Ok(())
    }

    /// The rows so far, sorted. More can follow later.
    pub fn rows(&mut self) -> io::Result<Rows<'_>> {
        self.spill()?;
        Rows::new(self.file.as_ref(), &self.runs)
    }

    pub fn finish(mut self) -> io::Result<Sorted> {
        self.spill()?;
        Ok(Sorted {
            file: self.file,
            runs: self.runs,
        })
    }
}

/// Sorted rows that can be read any number of times.
pub struct Sorted {
    file: Option<File>,
    runs: Vec<Range<u64>>,
}

impl Sorted {
    pub fn iter(&self) -> io::Result<Rows<'_>> {
        Rows::new(self.file.as_ref(), &self.runs)
    }
}

struct Section<'a> {
    file: &'a File,
    range: Range<u64>,
}

impl Read for Section<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let left = self.range.end - self.range.start;
        let len = out.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        let n = self.file.read_at(&mut out[..len], self.range.start)?;
        self.range.start += n as u64;
        Ok(n)
    }
}

pub type KeyValue = (Vec<u8>, Vec<u8>);

/// Key, run and value.
type Head = (Vec<u8>, usize, Vec<u8>);

pub struct Rows<'a> {
    runs: Vec<BufReader<Section<'a>>>,
    /// The next row of each run. An earlier run has the earlier rows.
    next: BinaryHeap<Reverse<Head>>,
}

impl<'a> Rows<'a> {
    fn new(file: Option<&'a File>, runs: &[Range<u64>]) -> io::Result<Self> {
        let mut rows = Rows {
            runs: Vec::new(),
            next: BinaryHeap::new(),
        };
        if let Some(file) = file {
            for (i, range) in runs.iter().enumerate() {
                rows.runs.push(BufReader::with_capacity(
                    BUFFER,
                    Section {
                        file,
                        range: range.clone(),
                    },
                ));
                rows.advance(i)?;
            }
        }
        Ok(rows)
    }

    fn advance(&mut self, run: usize) -> io::Result<()> {
        let input = &mut self.runs[run];
        if input.buffer().is_empty() && input.get_ref().range.is_empty() {
            return Ok(());
        }
        let mut lens = [0; 8];
        input.read_exact(&mut lens)?;
        let [a, b, c, d, e, f, g, h] = lens;
        let mut key = vec![0; u32::from_le_bytes([a, b, c, d]) as usize];
        let mut value = vec![0; u32::from_le_bytes([e, f, g, h]) as usize];
        input.read_exact(&mut key)?;
        input.read_exact(&mut value)?;
        self.next.push(Reverse((key, run, value)));
        Ok(())
    }
}

impl Iterator for Rows<'_> {
    type Item = io::Result<KeyValue>;

    fn next(&mut self) -> Option<Self::Item> {
        let Reverse((key, run, value)) = self.next.pop()?;
        Some(self.advance(run).map(|()| (key, value)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn sorts_like_a_stable_sort(
            keys in prop::collection::vec(prop::collection::vec(0u8..4, 0..4), 0..200),
            limit in 1usize..4000,
        ) {
            let mut sorter = Sorter::with_limit(limit);
            let mut expected = Vec::new();
            let half = keys.len() / 2;
            for (i, key) in keys.into_iter().enumerate() {
                if i == half {
                    let rows: Vec<_> = sorter.rows().unwrap().map(Result::unwrap).collect();
                    let mut so_far = expected.clone();
                    so_far.sort_by(|a: &KeyValue, b| a.0.cmp(&b.0));
                    prop_assert_eq!(rows, so_far);
                }
                let value = i.to_string().into_bytes();
                sorter.push(&key, &value).unwrap();
                expected.push((key, value));
            }
            expected.sort_by(|a, b| a.0.cmp(&b.0));
            let sorted = sorter.finish().unwrap();
            for _ in 0..2 {
                let rows: Vec<_> = sorted.iter().unwrap().map(Result::unwrap).collect();
                prop_assert_eq!(&rows, &expected);
            }
        }
    }
}

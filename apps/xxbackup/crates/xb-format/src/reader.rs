use crate::pax::{Archive, Pax};
use crate::{BLOCK, END, Index, Kind, MAX_INDEX, Metadata, Record, TRAILER, invalid, padded};
use std::collections::HashSet;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexSource {
    Detached,
    Trailer,
    /// The index is missing or damaged. Recovered headers are not evidence
    /// of a healthy part. Reading each member still verifies its content.
    Scan,
}

/// Reader over decoded v1 tar bytes. Offsets in the index
/// are checked against actual headers when accessing the corresponding member.
pub struct PartReader<R> {
    input: R,
    records: Vec<Record>,
    source: IndexSource,
}

impl<R: Read + Seek> PartReader<R> {
    pub fn open(input: R) -> io::Result<Self> {
        Self::open_with_key(input, None)
    }

    pub(crate) fn open_with_key(mut input: R, key: Option<&[u8; 32]>) -> io::Result<Self> {
        let size = input.seek(SeekFrom::End(0))?;
        if !size.is_multiple_of(BLOCK) || size < END + 3 * BLOCK {
            return Err(invalid("truncated tar part"));
        }
        let end = size - END;
        input.seek(SeekFrom::Start(end))?;
        let mut zeros = [0; END as usize];
        input.read_exact(&mut zeros)?;
        if zeros.iter().any(|&b| b != 0) {
            return Err(invalid("invalid tar terminator"));
        }
        let (records, source) = match tail(&mut input, end, key.is_some()) {
            Ok(rows) => (rows, IndexSource::Trailer),
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                (scan(&mut input, end, key)?, IndexSource::Scan)
            }
            Err(e) => return Err(e),
        };
        Ok(Self {
            input,
            records,
            source,
        })
    }

    pub(crate) fn from_index(mut input: R, bytes: &[u8], keyed: bool) -> io::Result<Self> {
        let size = input.seek(SeekFrom::End(0))?;
        if !size.is_multiple_of(BLOCK) || bytes.len() as u64 > MAX_INDEX {
            return Err(invalid("invalid part or index size"));
        }
        let end = size
            .checked_sub(END + BLOCK + padded(bytes.len() as u64)?)
            .ok_or_else(|| invalid("index exceeds part size"))?;
        let index = parse_index(bytes, end, keyed)?;
        check_version(&index)?;
        Ok(Self {
            input,
            records: index.members,
            source: IndexSource::Detached,
        })
    }

    pub fn records(&self) -> &[Record] {
        &self.records
    }
    pub fn index_source(&self) -> IndexSource {
        self.source
    }
    pub fn into_inner(self) -> R {
        self.input
    }

    /// Stream logical regular-file bytes to a staging sink. Links and special
    /// entries return metadata only. Discard staged bytes on any error. The
    /// caller's limit bounds expansion of untrusted sparse maps.
    pub fn read_at(
        &mut self,
        header_offset: u64,
        limit: u64,
        mut output: impl Write,
    ) -> io::Result<Metadata> {
        let i = self
            .records
            .binary_search_by_key(&header_offset, |r| r.header_offset)
            .map_err(|_| invalid("offset is not a member header"))?;
        let expected = &self.records[i];
        let start = if i == 0 {
            0
        } else {
            self.records[i - 1].end()?
        };
        let meta = Pax::visit(
            &mut self.input,
            start,
            expected.end()?,
            |mut actual, meta, size, data| {
                // The pax header stores b3. The keyed ID lives in the index
                // and is also part of the checked name for chunks.
                actual.id.clone_from(&expected.id);
                if &actual != expected || size > limit {
                    return Err(invalid("index disagreement or logical size exceeds limit"));
                }
                let digest = match &meta.kind {
                    Kind::File => {
                        let mut hash = blake3::Hasher::new();
                        let mut buf = [0; 64 * 1024];
                        let mut left = size;
                        while left > 0 {
                            let n = left.min(buf.len() as u64) as usize;
                            data.read_exact(&mut buf[..n])?;
                            hash.update(&buf[..n]);
                            output.write_all(&buf[..n])?;
                            left -= n as u64;
                        }
                        hash.finalize().to_string()
                    }
                    Kind::Symlink(p) => blake3::hash(p.as_os_str().as_encoded_bytes()).to_string(),
                    Kind::Hardlink(target) => self.records[..i]
                        .iter()
                        .find(|r| &r.member == target)
                        .ok_or_else(|| invalid("hard link target missing"))?
                        .b3
                        .clone(),
                    _ => blake3::hash(b"").to_string(),
                };
                if digest != actual.b3 {
                    return Err(invalid("member digest mismatch"));
                }
                Ok(meta)
            },
        )?;
        if let Kind::Hardlink(target) = &meta.kind {
            let j = self.records[..i]
                .iter()
                .position(|r| &r.member == target)
                .unwrap();
            let start = if j == 0 {
                0
            } else {
                self.records[j - 1].end()?
            };
            let row = &self.records[j];
            Pax::visit(&mut self.input, start, row.end()?, |mut actual, m, _, _| {
                actual.id.clone_from(&row.id);
                if actual != *row || m.kind != Kind::File {
                    return Err(invalid("hard link does not target a regular member"));
                }
                Ok(())
            })?;
        }
        Ok(meta)
    }
}

// Probe aligned ustar headers backwards in bounded windows. A candidate must
// span exactly to the terminator and be preceded by its real local pax header.
// Never match a name or JSON substring inside an arbitrary payload.
fn tail(input: &mut (impl Read + Seek), end: u64, keyed: bool) -> io::Result<Vec<Record>> {
    let floor = end.saturating_sub(MAX_INDEX + BLOCK);
    let mut pos = end;
    let mut window = [0u8; 32768];
    while pos > floor {
        let from = floor.max(pos.saturating_sub(window.len() as u64));
        let buf = &mut window[..(pos - from) as usize];
        input.seek(SeekFrom::Start(from))?;
        input.read_exact(buf)?;
        for block in buf.rchunks_exact(BLOCK as usize) {
            pos -= BLOCK;
            let Some(len) = Pax::trailer_length(block) else {
                continue;
            };
            if len > MAX_INDEX || padded(len)? != end - pos - BLOCK {
                continue;
            }
            let mut bytes = vec![0; len as usize];
            input.seek(SeekFrom::Start(pos + BLOCK))?;
            input.read_exact(&mut bytes)?;
            let index = parse_index(&bytes, pos, keyed)?;
            let start = index.members.last().unwrap().end()?;
            Pax::visit(input, start, end, |trailer, meta, _, _| {
                if trailer.member != Path::new(TRAILER)
                    || trailer.header_offset != pos
                    || trailer.length != len
                    || meta.kind != Kind::File
                    || meta.sparse.is_some()
                    || trailer.b3 != blake3::hash(&bytes).to_string()
                {
                    return Err(invalid("invalid index trailer"));
                }
                Ok(())
            })?;
            check_version(&index)?;
            return Ok(index.members);
        }
    }
    Err(invalid("missing part index"))
}

fn parse_index(bytes: &[u8], end: u64, keyed: bool) -> io::Result<Index> {
    let index: Index = serde_json::from_slice(bytes).map_err(|_| invalid("damaged part index"))?;
    if index.members.is_empty() || bytes.last() != Some(&b'\n') {
        return Err(invalid("unsupported or empty part index"));
    }
    let mut start = 0;
    let mut names = HashSet::new();
    for record in &index.members {
        record.validate(start, keyed)?;
        start = record.end()?;
        if start > end || !names.insert(&record.member) {
            return Err(invalid("overlapping or duplicate member"));
        }
    }
    Ok(index)
}

fn check_version(index: &Index) -> io::Result<()> {
    if index.format != 1 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "unsupported part version",
        ));
    }
    Ok(())
}

fn scan(
    input: &mut (impl Read + Seek),
    end: u64,
    key: Option<&[u8; 32]>,
) -> io::Result<Vec<Record>> {
    let mut start = 0;
    let mut records: Vec<Record> = Vec::new();
    let mut names = HashSet::new();
    while start < end {
        start = Pax::visit(input, start, end, |mut row, meta, _, data| {
            let next = row.end()?;
            if row.member == Path::new(TRAILER) {
                if next != end || meta.kind != Kind::File {
                    return Err(invalid("misplaced trailer"));
                }
                return Ok(next);
            }
            if let Some(key) = key {
                row.id = match &meta.kind {
                    Kind::File => {
                        let mut hash = Zeroizing::new(blake3::Hasher::new_keyed(key));
                        hash.update_reader(data)?;
                        hash.finalize().to_string()
                    }
                    Kind::Symlink(path) => {
                        blake3::keyed_hash(key, path.as_os_str().as_encoded_bytes()).to_string()
                    }
                    Kind::Hardlink(target) => records
                        .iter()
                        .find(|record| &record.member == target)
                        .ok_or_else(|| invalid("hard link target missing"))?
                        .id
                        .clone(),
                    _ => blake3::keyed_hash(key, b"").to_string(),
                };
            }
            row.validate(start, key.is_some())?;
            if !names.insert(row.member.clone()) {
                return Err(invalid("duplicate tar member"));
            }
            records.push(row);
            Ok(next)
        })?;
    }
    if records.is_empty() {
        return Err(invalid("empty part"));
    }
    Ok(records)
}

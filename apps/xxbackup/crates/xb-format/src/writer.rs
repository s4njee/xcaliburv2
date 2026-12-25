use crate::layers::ContentKey;
use crate::pax::{Archive, Pax};
use crate::{
    BLOCK, END, Index, Kind, MAX_INDEX, Metadata, Record, Sparse, TRAILER, invalid, padded,
    stored_path,
};
use std::collections::HashMap;
use std::io::{self, BufWriter, Read, Seek, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use tempfile::{SpooledTempFile, spooled_tempfile};
use zeroize::Zeroizing;

/// The callback owns each completed part. The tar is rewound and may be
/// backed by an anonymous temporary file. The sidecar is the exact trailer.
pub struct SealedPart {
    pub tar: SpooledTempFile,
    pub sidecar: Vec<u8>,
    pub size: u64,
    pub(crate) content_key: Option<ContentKey>,
}

/// Rolls at member boundaries. The callback receives a full part before the
/// first record of the next part is returned. Call finish to seal the last.
pub struct PartWriter<F> {
    target: u64,
    publish: F,
    current: Option<Building>,
    content_key: Option<ContentKey>,
    large: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Digests {
    b3: String,
    id: String,
}

struct Building {
    data: BufWriter<SpooledTempFile>,
    records: Vec<Record>,
    names: HashMap<PathBuf, Option<Digests>>,
    position: u64,
    index_size: u64,
}

impl Building {
    fn new() -> Self {
        Self {
            data: BufWriter::with_capacity(256 << 10, spooled_tempfile(8 << 20)),
            records: vec![],
            names: HashMap::new(),
            position: 0,
            index_size: b"{\"format\":1,\"members\":[]}\n".len() as u64,
        }
    }

    /// Where members go that come one after the other, if all fit. Their
    /// offsets count from the start of each. Also gives the size of the index.
    fn place(&self, mut rows: Vec<Record>, target: u64) -> io::Result<Option<(Vec<Record>, u64)>> {
        let mut position = self.position;
        let mut index_size = self.index_size;
        let mut first = self.records.is_empty();
        for row in &mut rows {
            row.header_offset += position;
            row.data_offset += position;
            index_size += u64::from(!first) + serde_json::to_vec(row)?.len() as u64;
            first = false;
            position = row.end()?;
        }
        // Trailer has one x header, one 80-byte pax record and one file header.
        let size = position + 3 * BLOCK + padded(index_size)? + END;
        Ok((size <= target && index_size <= MAX_INDEX).then_some((rows, index_size)))
    }

    fn seal(mut self, content_key: Option<ContentKey>) -> io::Result<SealedPart> {
        let mut sidecar = serde_json::to_vec(&Index {
            format: 1,
            members: self.records,
        })?;
        sidecar.push(b'\n');
        if sidecar.len() as u64 != self.index_size {
            return Err(invalid("index sizing mismatch"));
        }
        let digest = blake3::hash(&sidecar).to_string();
        let headers = Pax::headers(
            Path::new(TRAILER),
            &Metadata::default(),
            self.index_size,
            &digest,
        )?;
        self.data.write_all(&headers)?;
        self.data.write_all(&sidecar)?;
        pad(&mut self.data, self.index_size)?;
        self.data.write_all(&[0; END as usize])?;
        let mut tar = self.data.into_inner().map_err(|error| error.into_error())?;
        let size = tar.stream_position()?;
        tar.rewind()?;
        Ok(SealedPart {
            tar,
            sidecar,
            size,
            content_key,
        })
    }
}

impl<F: FnMut(SealedPart) -> io::Result<()>> PartWriter<F> {
    pub fn new(target: u64, publish: F) -> io::Result<Self> {
        Self::with_key(target, publish, None)
    }

    pub(crate) fn with_key(
        target: u64,
        publish: F,
        content_key: Option<ContentKey>,
    ) -> io::Result<Self> {
        if !(16 << 20..=4 << 30).contains(&target) {
            return Err(invalid("part target outside 16 MiB to 4 GiB"));
        }
        Ok(Self {
            target,
            publish,
            large: false,
            current: Some(Building::new()),
            content_key,
        })
    }

    /// Input is the logical stream including zero-filled holes. For links
    /// and other special members supply an empty reader. A hard link must
    /// fit beside its earlier regular target or be stored another way.
    pub fn append(
        &mut self,
        path: impl AsRef<Path>,
        meta: Metadata,
        data: impl Read,
    ) -> io::Result<Record> {
        self.append_linked(path, meta, data, &[])
    }

    /// Let a member that is larger than the target have a part of its own.
    /// Only standalone snapshots may have such parts.
    pub fn with_large_members(mut self) -> Self {
        self.large = true;
        self
    }

    /// Append a file, and right after it hard links to it in the same part.
    /// An error that comes from `data` leaves the writer as it was.
    pub fn append_linked(
        &mut self,
        path: impl AsRef<Path>,
        mut meta: Metadata,
        data: impl Read,
        links: &[PathBuf],
    ) -> io::Result<Record> {
        let name = stored_path(path.as_ref())?;
        if !links.is_empty() && meta.kind != Kind::File {
            return Err(invalid("only a file can have hard links"));
        }
        if let Kind::Hardlink(target) = &mut meta.kind {
            *target = stored_path(target)?;
        }
        self.add(Some(name), meta, data, links)
    }

    /// [`Self::append`] for content in memory whose digests the caller has
    /// just computed, as for [`Self::append_known_chunk`].
    pub fn append_known(
        &mut self,
        path: impl AsRef<Path>,
        meta: Metadata,
        data: &[u8],
        id: &str,
        b3: &str,
    ) -> io::Result<Record> {
        // The map of a file with holes has to be checked against the content.
        if meta.kind != Kind::File || meta.sparse.is_some() {
            return self.append(path, meta, data);
        }
        let digest = Digests {
            b3: b3.to_owned(),
            id: id.to_owned(),
        };
        debug_assert_eq!(digest, digest_bytes(data, self.content_key.as_deref()));
        let name = stored_path(path.as_ref())?;
        let length = data.len() as u64;
        self.place(Some(name), &meta, digest, length, &mut { data }, &[])
    }

    /// Whether the part that is being written has a member of this name.
    pub fn contains(&self, member: &Path) -> bool {
        self.current
            .as_ref()
            .is_some_and(|part| part.names.contains_key(member))
    }

    /// The chosen content ID names a chunk in the decoded tar.
    pub fn append_chunk(&mut self, data: impl Read) -> io::Result<Record> {
        self.add(None, Metadata::default(), data, &[])
    }

    /// The same for a chunk in memory whose digests the caller has just
    /// computed: the content ID with [`crate::snapshot::Repository::id_hasher`]
    /// and the plain BLAKE3.
    pub fn append_known_chunk(
        &mut self,
        data: &[u8],
        id: &blake3::Hash,
        b3: &blake3::Hash,
    ) -> io::Result<Record> {
        let digest = Digests {
            b3: b3.to_string(),
            id: id.to_string(),
        };
        debug_assert_eq!(digest, digest_bytes(data, self.content_key.as_deref()));
        let length = data.len() as u64;
        self.place(
            None,
            &Metadata::default(),
            digest,
            length,
            &mut { data },
            &[],
        )
    }

    fn add(
        &mut self,
        name: Option<PathBuf>,
        meta: Metadata,
        mut data: impl Read,
        links: &[PathBuf],
    ) -> io::Result<Record> {
        let current = self
            .current
            .as_ref()
            .ok_or_else(|| invalid("part writer failed"))?;
        let mut body = spooled_tempfile(16 << 20);
        let key = self.content_key.as_deref();
        let digest = match &meta.kind {
            Kind::File => {
                let limit = if self.large { u64::MAX } else { self.target };
                stage(&mut data, &mut body, meta.sparse.as_ref(), limit, key)?
            }
            kind => {
                if meta.sparse.is_some() || data.read(&mut [0])? != 0 {
                    return Err(invalid("non-file member has data"));
                }
                match kind {
                    Kind::Symlink(path) => digest_bytes(path.as_os_str().as_encoded_bytes(), key),
                    Kind::Hardlink(target) => current
                        .names
                        .get(target)
                        .and_then(Clone::clone)
                        .ok_or_else(|| invalid("hard link needs an earlier file in this part"))?,
                    _ => digest_bytes(b"", key),
                }
            }
        };
        let length = body.stream_position()?;
        body.rewind()?;
        self.place(name, &meta, digest, length, &mut body, links)
    }

    /// Write a member whose content and digests are known.
    fn place(
        &mut self,
        name: Option<PathBuf>,
        meta: &Metadata,
        digest: Digests,
        length: u64,
        body: &mut dyn Read,
        links: &[PathBuf],
    ) -> io::Result<Record> {
        let current = self
            .current
            .as_ref()
            .ok_or_else(|| invalid("part writer failed"))?;
        let member = name.unwrap_or_else(|| Path::new(".xxb/c").join(&digest.id));
        let row = |member: PathBuf, headers: &[u8], length| Record {
            member,
            header_offset: headers.len() as u64 - BLOCK,
            data_offset: headers.len() as u64,
            length,
            b3: digest.b3.clone(),
            id: digest.id.clone(),
        };
        let headers = Pax::headers(&member, meta, length, &digest.b3)?;
        let mut rows = vec![row(member, &headers, length)];
        let mut link_headers = Vec::with_capacity(links.len());
        // What else the file has comes with its first name.
        let link_meta = Metadata {
            kind: Kind::Hardlink(rows[0].member.clone()),
            sparse: None,
            xattrs: Default::default(),
            acl_access: None,
            ..meta.clone()
        };
        for link in links {
            let link = stored_path(link)?;
            let headers = Pax::headers(&link, &link_meta, 0, &digest.b3)?;
            rows.push(row(link, &headers, 0));
            link_headers.push(headers);
        }
        if rows
            .iter()
            .any(|row| current.names.contains_key(&row.member))
        {
            return Err(invalid("duplicate member name"));
        }
        let (rows, index_size) = match current.place(rows.clone(), self.target)? {
            Some(fit) => fit,
            None => {
                if matches!(meta.kind, Kind::Hardlink(_)) {
                    return Err(invalid("hard link would cross parts"));
                }
                let next = Building::new();
                let mut fit = next.place(rows.clone(), self.target)?;
                if fit.is_none() && self.large {
                    fit = next.place(rows, u64::MAX)?;
                }
                let fit = fit.ok_or_else(|| invalid("member exceeds part target"))?;
                self.flush_part()?;
                self.current = Some(next);
                fit
            }
        };
        // Any partial write or publication failure permanently disarms the writer.
        let mut part = self.current.take().unwrap();
        part.data.write_all(&headers)?;
        if io::copy(body, &mut part.data)? != length {
            return Err(invalid("truncated staged data"));
        }
        pad(&mut part.data, length)?;
        for headers in link_headers {
            part.data.write_all(&headers)?;
        }
        part.position = rows[rows.len() - 1].end()?;
        part.index_size = index_size;
        let first = rows[0].clone();
        for row in &rows {
            part.names.insert(row.member.clone(), None);
        }
        if meta.kind == Kind::File {
            part.names.insert(first.member.clone(), Some(digest));
        }
        part.records.extend(rows);
        self.current = Some(part);
        Ok(first)
    }

    fn flush_part(&mut self) -> io::Result<()> {
        let part = self
            .current
            .take()
            .ok_or_else(|| invalid("part writer failed"))?;
        if !part.records.is_empty() {
            (self.publish)(part.seal(self.content_key.clone())?)?;
        }
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<()> {
        self.flush_part()
    }
}

fn hash_bytes(mut hasher: blake3::Hasher, bytes: &[u8]) -> String {
    if bytes.len() < 256 << 10 {
        hasher.update(bytes);
    } else {
        hasher.update_rayon(bytes);
    }
    hasher.finalize().to_string()
}

fn digest_bytes(bytes: &[u8], key: Option<&[u8; 32]>) -> Digests {
    let b3 = hash_bytes(blake3::Hasher::new(), bytes);
    let id = key.map_or_else(
        || b3.clone(),
        |key| hash_bytes(blake3::Hasher::new_keyed(key), bytes),
    );
    Digests { b3, id }
}

fn pad(w: &mut impl Write, len: u64) -> io::Result<()> {
    w.write_all(&[0; 512][..(padded(len)? - len) as usize])
}

// GNU tar advances its archive cursor by whole blocks after each extent.
// Extend short nonfinal runs into the hole and merge any runs they reach.
// Keep the original map for validating every omitted or materialized zero.
fn wire_extents(map: &Sparse) -> io::Result<Vec<Range<u64>>> {
    if map.extents.len() >= 1_000_000 {
        return Err(invalid("too many sparse extents"));
    }
    let mut runs: Vec<Range<u64>> = Vec::new();
    let mut previous = 0;
    for extent in &map.extents {
        if extent.start < previous || extent.is_empty() || extent.end > map.logical_size {
            return Err(invalid("invalid sparse extent"));
        }
        previous = extent.end;
        if let Some(last) = runs.last_mut() {
            let end = last
                .start
                .checked_add(padded(last.end - last.start)?)
                .ok_or_else(|| invalid("sparse extent overflow"))?;
            if extent.start < end {
                last.end = extent.end;
                continue;
            }
            last.end = end;
        }
        runs.push(extent.clone());
    }
    Ok(runs)
}

/// The digest precedes the payload in pax, so stage each reader once. Sparse
/// input is checked for unexpected data in every declared hole before omission.
fn stage(
    data: &mut impl Read,
    body: &mut SpooledTempFile,
    sparse: Option<&Sparse>,
    limit: u64,
    key: Option<&[u8; 32]>,
) -> io::Result<Digests> {
    let mut hash = blake3::Hasher::new();
    let mut keyed = key.map(|key| Zeroizing::new(blake3::Hasher::new_keyed(key)));
    let mut update = |bytes: &[u8]| {
        hash.update(bytes);
        if let Some(keyed) = &mut keyed {
            keyed.update(bytes);
        }
    };
    let mut buf = [0; 64 * 1024];
    if let Some(map) = sparse {
        let runs = wire_extents(map)?;
        writeln!(body, "{}", runs.len() + 1)?;
        let mut packed = 0;
        for range in &runs {
            let len = range.end - range.start;
            packed += len;
            writeln!(body, "{}\n{len}", range.start)?;
        }
        writeln!(body, "{}\n0", map.logical_size)?;
        let len = body.stream_position()?;
        if packed > limit || padded(len)? > limit - packed {
            return Err(invalid("sparse file exceeds part target"));
        }
        pad(body, len)?;
        let mut consume = |mut len: u64, hole: bool, store: bool| -> io::Result<()> {
            while len > 0 {
                let n = len.min(buf.len() as u64) as usize;
                data.read_exact(&mut buf[..n])?;
                update(&buf[..n]);
                if hole && buf[..n].iter().any(|&b| b != 0) {
                    return Err(invalid("nonzero data in sparse hole"));
                }
                if store {
                    body.write_all(&buf[..n])?;
                }
                len -= n as u64;
            }
            Ok(())
        };
        let mut pos = 0;
        let mut source = map.extents.iter().peekable();
        for run in runs {
            consume(run.start - pos, true, false)?;
            pos = run.start;
            while let Some(extent) = source.next_if(|e| e.start < run.end) {
                consume(extent.start - pos, true, true)?;
                consume(extent.end - extent.start, false, true)?;
                pos = extent.end;
            }
            consume(run.end - pos, true, true)?;
            pos = run.end;
        }
        consume(map.logical_size - pos, true, false)?;
        if data.read(&mut [0])? != 0 {
            return Err(invalid("excess sparse input"));
        }
    } else {
        let mut total = 0;
        loop {
            let n = data.read(&mut buf)?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > limit {
                return Err(invalid("file exceeds part target"));
            }
            update(&buf[..n]);
            body.write_all(&buf[..n])?;
        }
    }
    let b3 = hash.finalize().to_string();
    let id = keyed.map_or_else(|| b3.clone(), |keyed| keyed.finalize().to_string());
    Ok(Digests { b3, id })
}

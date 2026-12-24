//! What the repository already holds, looked up by content ID.
//!
//! The index is a cache: parts are the truth. `MemoryIndex` is small and
//! simple. [`disk::DiskIndex`] (BAK-3) keeps millions of chunks on disk with
//! bounded memory and rebuilds from the repository's part indexes.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use xb_format::snapshot::{EntryType, Location, PartRef, Repository, Snapshot, Store};

pub mod disk;

/// Member names under this prefix are internal chunks (`.xxb/c/ID`).
const CHUNK_DIR: &str = ".xxb/c";

/// A whole member can stand in for another only when type, device numbers
/// and logical content (the content ID) agree.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MemberKey {
    pub kind: EntryType,
    pub device: Option<(u32, u32)>,
    pub id: String,
}

/// Where a member's data sits in its decoded part.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub offset: u64,
    pub length: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub part: String,
    pub member: PathBuf,
    pub span: Span,
}

/// Lookups return only entries whose part is known, so a hit can always be
/// listed in a snapshot. Inserts become permanent at `commit`.
pub trait DedupIndex {
    fn part(&self, id: &str) -> io::Result<Option<PartRef>>;
    fn whole(&self, key: &MemberKey) -> io::Result<Option<Found>>;
    /// Part ID and data span of the chunk `.xxb/c/ID`.
    fn chunk(&self, id: &str) -> io::Result<Option<(String, Span)>>;
    /// Insert the part before the members it holds.
    fn insert_part(&mut self, part: &PartRef) -> io::Result<()>;
    fn insert_whole(
        &mut self,
        key: MemberKey,
        part: &str,
        member: PathBuf,
        span: Span,
    ) -> io::Result<()>;
    fn insert_chunk(&mut self, id: &str, part: &str, span: Span) -> io::Result<()>;
    /// This run committed `snapshot`, whose parts the index already holds.
    fn committed(&mut self, _: &Snapshot) -> io::Result<()> {
        Ok(())
    }
    /// Keep what was inserted since the last commit. Call it only after the
    /// snapshot that lists the new parts is committed.
    fn commit(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Default)]
pub struct MemoryIndex {
    parts: HashMap<String, PartRef>,
    whole: HashMap<MemberKey, Found>,
    chunks: HashMap<String, (String, Span)>,
}

impl DedupIndex for MemoryIndex {
    fn part(&self, id: &str) -> io::Result<Option<PartRef>> {
        Ok(self.parts.get(id).cloned())
    }
    fn whole(&self, key: &MemberKey) -> io::Result<Option<Found>> {
        Ok(self
            .whole
            .get(key)
            .filter(|f| self.parts.contains_key(&f.part))
            .cloned())
    }
    fn chunk(&self, id: &str) -> io::Result<Option<(String, Span)>> {
        Ok(self
            .chunks
            .get(id)
            .filter(|(part, _)| self.parts.contains_key(part))
            .cloned())
    }
    fn insert_part(&mut self, part: &PartRef) -> io::Result<()> {
        self.parts.insert(part.id.clone(), part.clone());
        Ok(())
    }
    fn insert_whole(
        &mut self,
        key: MemberKey,
        part: &str,
        member: PathBuf,
        span: Span,
    ) -> io::Result<()> {
        self.whole.entry(key).or_insert_with(|| Found {
            part: part.to_owned(),
            member,
            span,
        });
        Ok(())
    }
    fn insert_chunk(&mut self, id: &str, part: &str, span: Span) -> io::Result<()> {
        self.chunks
            .entry(id.to_owned())
            .or_insert_with(|| (part.to_owned(), span));
        Ok(())
    }
}

/// Entry type and device numbers of a whole member.
type Kinded = (EntryType, Option<(u32, u32)>);

/// Add everything a snapshot's parts offer for reuse. Whole members count
/// only where the manifest says what type they are.
pub fn load_snapshot<S: Store>(
    index: &mut dyn DedupIndex,
    repo: &Repository<S>,
    snapshot: &Snapshot,
) -> io::Result<()> {
    let kinds = member_kinds(repo, snapshot)?;
    for part in &snapshot.parts {
        index.insert_part(part)?;
        let reader = repo.part_reader(part)?;
        ingest(index, part, reader.records(), &kinds, true)?;
    }
    Ok(())
}

/// Types of the whole members a snapshot's manifest refers to, by part and member.
pub(crate) fn member_kinds<S: Store>(
    repo: &Repository<S>,
    snapshot: &Snapshot,
) -> io::Result<HashMap<(String, PathBuf), Kinded>> {
    let mut kinds = HashMap::new();
    repo.read_manifest(snapshot, |entry| {
        if let Location::Whole { part, member } = entry.loc {
            let device = entry.device.map(|d| (d.major, d.minor));
            kinds.insert((part, member.0), (entry.kind, device));
        }
        Ok(())
    })?;
    Ok(kinds)
}

/// Feed one part's records to the index. Chunks only when `chunks` is set,
/// so a part that was seen before is not walked twice for them.
pub(crate) fn ingest(
    index: &mut dyn DedupIndex,
    part: &PartRef,
    records: &[xb_format::Record],
    kinds: &HashMap<(String, PathBuf), Kinded>,
    chunks: bool,
) -> io::Result<()> {
    for record in records {
        let span = Span {
            offset: record.data_offset,
            length: record.length,
        };
        if let Ok(rest) = record.member.strip_prefix(CHUNK_DIR) {
            if chunks && rest == Path::new(&record.id) {
                index.insert_chunk(&record.id, &part.id, span)?;
            }
        } else if let Some(&(kind, device)) = kinds.get(&(part.id.clone(), record.member.clone())) {
            let key = MemberKey {
                kind,
                device,
                id: record.id.clone(),
            };
            index.insert_whole(key, &part.id, record.member.clone(), span)?;
        }
    }
    Ok(())
}

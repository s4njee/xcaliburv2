//! Pack parts again that hold too much unused data.

use super::{Live, Pruner};
use crate::job::{Error, Event, Phase, Result};
use crate::repository::Repository;
use crate::thaw;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;
use tempfile::spooled_tempfile;
use xb_format::snapshot::{EntryList, Location, PartRef, RecordStore, References, SnapshotId};
use xb_format::{Kind, Metadata, PartWriter, Record, SealedPart};

/// Headers and padding of a member, about.
const OVERHEAD: u64 = 3 * 512 + 256;
/// Parts that are written at the same time. A part cannot have two members
/// of one name, and versions of a file have the same.
const OPEN: usize = 8;

/// A part of live snapshots.
struct Used {
    info: PartRef,
    records: Range<u64>,
    /// For each member, whether anything needs it.
    members: Vec<bool>,
}

impl Used {
    /// Stored bytes that nothing needs, about: compression may differ
    /// between members.
    fn unused(&self, records: &RecordStore) -> io::Result<u64> {
        if self.members.iter().all(|used| *used) {
            return Ok(0);
        }
        let (mut all, mut unused) = (0u128, 0u128);
        for (record, used) in records.get(&self.records)?.iter().zip(&self.members) {
            let size = u128::from(record.length + OVERHEAD);
            all += size;
            unused += if *used { 0 } else { size };
        }
        // Never nothing, or `--max-unused 0%` would leave it.
        Ok(((u128::from(self.info.size) * unused / all.max(1)) as u64).max(1))
    }
}

/// Which part of a writer: the number of the writer and of its part.
pub(crate) type Place = (usize, usize);

type Publish<'a> = Box<dyn FnMut(SealedPart) -> io::Result<()> + 'a>;

struct Writer<'a> {
    parts: PartWriter<Publish<'a>>,
    number: usize,
    /// How many parts are finished.
    sealed: Rc<RefCell<usize>>,
}

/// Writes members to new parts.
pub(crate) struct Packer<'a> {
    repo: &'a Repository,
    writers: VecDeque<Writer<'a>>,
    opened: usize,
    published: Rc<RefCell<HashMap<Place, PartRef>>>,
}

impl<'a> Packer<'a> {
    pub(crate) fn new(repo: &'a Repository) -> Self {
        Self {
            repo,
            writers: VecDeque::new(),
            opened: 0,
            published: Rc::default(),
        }
    }

    fn open(&mut self) -> io::Result<()> {
        let (repo, number) = (self.repo, self.opened);
        let sealed = Rc::new(RefCell::new(0));
        let (count, published) = (Rc::clone(&sealed), Rc::clone(&self.published));
        let publish: Publish<'a> = Box::new(move |part| {
            let info = repo.publish_index(repo.store_part(part)?)?;
            let mut count = count.borrow_mut();
            published.borrow_mut().insert((number, *count), info);
            *count += 1;
            Ok(())
        });
        self.writers.push_back(Writer {
            parts: repo.part_writer(publish)?,
            number,
            sealed,
        });
        self.opened += 1;
        Ok(())
    }

    /// The writer to use for a member of this name.
    fn writer(&mut self, member: &Path) -> io::Result<&mut Writer<'a>> {
        let free = self
            .writers
            .iter()
            .position(|writer| !writer.parts.contains(member));
        let at = match free {
            Some(at) => at,
            None => {
                if self.writers.len() == OPEN
                    && let Some(oldest) = self.writers.pop_front()
                {
                    oldest.parts.finish()?;
                }
                self.open()?;
                self.writers.len() - 1
            }
        };
        Ok(&mut self.writers[at])
    }

    /// Copy a member, which checks its content. The record is that of the
    /// copy: a chunk has another name if an earlier key encrypted the part.
    pub(crate) fn copy<R: Read + Seek>(
        &mut self,
        from: &mut xb_format::PartReader<R>,
        record: &Record,
    ) -> io::Result<(Place, Record)> {
        let mut data = spooled_tempfile(16 << 20);
        let meta = from.read_at(record.header_offset, u64::MAX, &mut data)?;
        data.seek(SeekFrom::Start(0))?;
        if matches!(meta.kind, Kind::Hardlink(_)) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "a part has a hard link, and this version cannot pack it again. Use --max-unused \
                 unlimited",
            ));
        }
        let is_chunk = record.member.starts_with(".xxb/c");
        let mut member = record.member.clone();
        if is_chunk && self.repo.earlier().next().is_some() {
            let id = self.repo.id_hasher().update_reader(&mut data)?.finalize();
            data.seek(SeekFrom::Start(0))?;
            member = Path::new(".xxb/c").join(id.to_string());
        }
        let writer = self.writer(&member)?;
        let new = if is_chunk {
            writer.parts.append_chunk(data)?
        } else {
            // The writer adds this prefix again.
            let name = record.member.strip_prefix(".xxb/u");
            writer
                .parts
                .append(name.unwrap_or(&record.member), meta, data)?
        };
        if (&new.member, &new.b3, new.length) != (&member, &record.b3, record.length) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "a member is not what the index says",
            ));
        }
        let sealed = *writer.sealed.borrow();
        Ok(((writer.number, sealed), new))
    }

    /// Write a member that has no content, and return its name too.
    pub(crate) fn append_empty(
        &mut self,
        path: &Path,
        meta: Metadata,
    ) -> io::Result<(Place, Record)> {
        let writer = self.writer(path)?;
        let record = writer.parts.append(path, meta, io::empty())?;
        let sealed = *writer.sealed.borrow();
        Ok(((writer.number, sealed), record))
    }

    pub(crate) fn finish(self) -> io::Result<HashMap<Place, PartRef>> {
        for writer in self.writers {
            writer.parts.finish()?;
        }
        Ok(self.published.take())
    }
}

/// Stands for a member of a part that is packed again.
pub(crate) fn member_key(part: &str, member: &Path) -> [u8; 16] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(part.as_bytes());
    hasher.update(member.as_os_str().as_encoded_bytes());
    let mut key = [0; 16];
    hasher.finalize_xof().fill(&mut key);
    key
}

impl Pruner<'_> {
    /// Returns whether anything has changed.
    pub(super) fn repack(&mut self, live: Live, share: u32) -> Result<bool> {
        self.reporter.report(Event::Phase(Phase::Reading))?;
        let mut records = RecordStore::default();
        let mut parts = self.usage(&live, &mut records)?;
        let chosen = self.choose(&live, &parts, &records, share)?;
        if chosen.is_empty() {
            return Ok(false);
        }
        self.report.repacked_parts = chosen.len() as u64;
        self.report.repacked_bytes = chosen
            .iter()
            .map(|id| parts[id].info.size + parts[id].info.idx_size)
            .sum();
        let affected: Vec<SnapshotId> = live
            .snapshots
            .into_iter()
            .filter(|id| {
                let listed = &self.snapshots[id].parts;
                listed.iter().any(|part| chosen.contains(&part.id))
            })
            .collect();
        self.report.rewritten_snapshots = affected.len() as u64;
        if self.dry_run {
            return Ok(false);
        }

        self.reporter.report(Event::Phase(Phase::Compressing))?;
        let mut packer = Packer::new(self.repo);
        let mut moved: HashMap<[u8; 16], Place> = HashMap::new();
        let mut places: HashMap<&str, BTreeSet<Place>> = HashMap::new();
        // Chunks of parts that an earlier key encrypted get new IDs.
        let mut chunks: HashMap<&str, Vec<(String, String)>> = HashMap::new();
        let mut done = 0;
        for id in &chosen {
            let part = &parts[id];
            let mut reader = self.repo.part_reader(&part.info)?;
            let into = places.entry(id).or_default();
            for (record, used) in records.get(&part.records)?.iter().zip(&part.members) {
                if !used {
                    continue;
                }
                self.reporter.cancelled()?;
                let (place, new) = packer.copy(&mut reader, record).map_err(|error| {
                    let message = format!("the part {id} cannot be packed again: {error}");
                    io::Error::new(error.kind(), message)
                })?;
                into.insert(place);
                if !record.member.starts_with(".xxb/c") {
                    moved.insert(member_key(id, &record.member), place);
                } else if new.id != record.id {
                    let chunks = chunks.entry(id).or_default();
                    chunks.push((record.id.clone(), new.id));
                }
            }
            done += part.info.size;
            self.reporter.report(Event::Bytes {
                input: done,
                output: 0,
            })?;
        }
        let published = packer.finish()?;
        for info in published.values() {
            let rows = records.put(&self.repo.part_records(info)?)?;
            parts.insert(
                info.id.clone(),
                Used {
                    info: info.clone(),
                    records: rows,
                    members: vec![],
                },
            );
        }

        let mut renamed: HashMap<SnapshotId, SnapshotId> = HashMap::new();
        for old in affected {
            self.reporter.cancelled()?;
            let snapshot = &self.snapshots[&old];
            let mut info = snapshot.info();
            info.snapshot_id = old.successor()?;
            if let Some(new) = info.parent.as_ref().and_then(|parent| renamed.get(parent)) {
                info.parent = Some(new.clone());
            }
            let mut writer = self.repo.begin(info)?;
            let mut listed = HashSet::new();
            for part in &snapshot.parts {
                let replacements: Vec<&PartRef> = match places.get(part.id.as_str()) {
                    Some(places) => places.iter().map(|place| &published[place]).collect(),
                    None => vec![part],
                };
                for part in replacements {
                    if listed.insert(&part.id) {
                        let rows = records.get(&parts[&part.id].records)?;
                        writer.reference_known_part(part.clone(), rows)?;
                    }
                }
            }
            let chunks: HashMap<&str, &str> = snapshot
                .parts
                .iter()
                .filter_map(|part| chunks.get(part.id.as_str()))
                .flatten()
                .map(|(old, new)| (old.as_str(), new.as_str()))
                .collect();
            let mut entries = EntryList::new();
            self.repo.read_manifest(snapshot, |mut entry| {
                match &mut entry.loc {
                    Location::Whole { part, member } if places.contains_key(part.as_str()) => {
                        let place = moved.get(&member_key(part, &member.0)).ok_or_else(|| {
                            io::Error::new(io::ErrorKind::InvalidData, "a member was not copied")
                        })?;
                        part.clone_from(&published[place].id);
                    }
                    Location::Whole { .. } => {}
                    Location::Chunks { chunks: ids } => {
                        for id in ids {
                            if let Some(new) = chunks.get(id.as_str()) {
                                *id = (*new).to_owned();
                            }
                        }
                    }
                }
                entries.push(&entry)
            })?;
            self.lease.check()?;
            let new = writer.commit(entries)?;
            if new.stats != snapshot.stats {
                return Err(Error::corrupt(
                    "a snapshot changed when it was written again",
                ));
            }
            renamed.insert(old, new.snapshot_id);
        }
        Ok(true)
    }

    /// Find out what the live snapshots need of each part.
    fn usage(&mut self, live: &Live, records: &mut RecordStore) -> Result<HashMap<String, Used>> {
        let mut parts: HashMap<String, Used> = HashMap::new();
        for id in &live.snapshots {
            let snapshot = &self.snapshots[id];
            for part in &snapshot.parts {
                self.reporter.cancelled()?;
                if !parts.contains_key(&part.id) {
                    let rows = self.repo.part_records(part)?;
                    let used = Used {
                        info: part.clone(),
                        records: records.put(&rows)?,
                        members: vec![false; rows.len()],
                    };
                    parts.insert(part.id.clone(), used);
                }
            }
        }
        for id in &live.snapshots {
            self.reporter.cancelled()?;
            let snapshot = &self.snapshots[id];
            let listed = snapshot
                .parts
                .iter()
                .map(|part| (part.id.as_str(), parts[&part.id].records.clone()))
                .collect();
            let damaged = |error: io::Error| {
                io::Error::new(
                    error.kind(),
                    format!("the snapshot {} cannot be read: {error}", id.as_str()),
                )
            };
            let mut references = References::new(listed, records, snapshot.standalone)?;
            self.repo
                .read_manifest(snapshot, |entry| references.add(&entry))
                .map_err(damaged)?;
            references
                .uses(|part, uses| {
                    let known = &mut parts.get_mut(part).expect("it is listed").members;
                    for (known, used) in known.iter_mut().zip(uses) {
                        *known |= used;
                    }
                })
                .map_err(damaged)?;
        }
        Ok(parts)
    }

    /// The parts with the largest share of unused data, until little enough
    /// is left.
    fn choose(
        &self,
        live: &Live,
        parts: &HashMap<String, Used>,
        records: &RecordStore,
        share: u32,
    ) -> Result<Vec<String>> {
        // A standalone snapshot has its own parts, and an unfinished backup
        // would keep the old ones. Only who signed a snapshot can sign another
        // in its place.
        let mut fixed: HashSet<&str> = live.unfinished.keys().map(String::as_str).collect();
        for id in &live.snapshots {
            let snapshot = &self.snapshots[id];
            if snapshot.standalone || snapshot.signed {
                fixed.extend(snapshot.parts.iter().map(|part| part.id.as_str()));
            }
        }
        let (mut used, mut unused) = (0u64, 0u64);
        let mut wasteful = Vec::new();
        for (id, part) in parts.iter().filter(|(id, _)| !fixed.contains(id.as_str())) {
            let waste = part.unused(records)?;
            used += part.info.size - waste;
            unused += waste;
            if waste > 0 {
                wasteful.push((waste as f64 / part.info.size as f64, waste, id));
            }
        }
        wasteful.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.2.cmp(b.2)));
        let limit = u128::from(used) * u128::from(share) / u128::from(1_000_000 - share);
        let mut chosen = Vec::new();
        // Nothing in cold storage can be read, and asking for it costs more than
        // the space.
        let candidates: Vec<_> = wasteful.iter().map(|(_, _, id)| &parts[*id].info).collect();
        let cold: HashSet<_> = match u128::from(unused) > limit {
            true => thaw::cold(self.repo, &candidates)?
                .into_iter()
                .map(|(part, _)| part.id.as_str())
                .collect(),
            false => HashSet::new(),
        };
        for (_, waste, id) in wasteful {
            if cold.contains(id.as_str()) {
                continue;
            }
            if u128::from(unused) <= limit {
                break;
            }
            unused -= waste;
            chosen.push(id.clone());
        }
        Ok(chosen)
    }
}

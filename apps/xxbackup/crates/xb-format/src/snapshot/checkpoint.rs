//! Progress records of a snapshot that is not committed yet (format
//! specification §8). Each is complete by itself and never changes. They keep
//! the parts of an interrupted backup in use until the next one lists them.

use super::publication::invalid_data;
use super::{Entry, EntryList, FORMAT, PartRef, Repository, SnapshotId, SnapshotWriter, Store};
use crate::invalid;
use serde::de::{DeserializeSeed, Error as _, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::collections::HashSet;
use std::fmt;
use std::io::{self, BufReader, BufWriter, Seek, Write};
use tempfile::spooled_tempfile;

/// Which checkpoint: the snapshot it was made for, and its number.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CheckpointId {
    pub snapshot_id: SnapshotId,
    pub sequence: u64,
}

impl fmt::Display for CheckpointId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.snapshot_id.as_str(), self.sequence)
    }
}

/// A checkpoint without its entries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkpoint {
    pub id: CheckpointId,
    pub time: String,
    pub parts: Vec<PartRef>,
}

impl<S: Store> Repository<S> {
    fn checkpoint_suffix(&self) -> String {
        format!(".checkpoint.zst{}", self.config().age_suffix())
    }

    pub fn checkpoint_key(&self, id: &CheckpointId) -> String {
        format!("snapshots/{id}{}", self.checkpoint_suffix())
    }

    /// All checkpoints in the repository, also those of committed snapshots.
    /// Those of one snapshot are together, the latest first.
    pub fn checkpoints(&self) -> io::Result<Vec<CheckpointId>> {
        let suffix = self.checkpoint_suffix();
        let mut found: Vec<_> = self
            .store()
            .checkpoint_names()?
            .iter()
            .filter_map(|name| {
                let (snapshot, sequence) = name.strip_suffix(&suffix)?.split_once('.')?;
                let number: u64 = sequence.parse().ok()?;
                (number > 0 && number.to_string() == sequence).then_some(CheckpointId {
                    snapshot_id: snapshot.parse().ok()?,
                    sequence: number,
                })
            })
            .collect();
        found.sort_unstable_by(|a, b| {
            (&a.snapshot_id, b.sequence).cmp(&(&b.snapshot_id, a.sequence))
        });
        Ok(found)
    }

    /// Read a checkpoint. What `each` got is only known to be right when this
    /// returns `Ok`.
    pub fn read_checkpoint(
        &self,
        id: &CheckpointId,
        mut each: impl FnMut(Entry) -> io::Result<()>,
    ) -> io::Result<Checkpoint> {
        let stored = self.decrypt(self.store().open(&self.checkpoint_key(id))?)?;
        let input = BufReader::new(zstd::stream::read::Decoder::new(stored)?);
        let mut failed = None;
        let mut json = serde_json::Deserializer::from_reader(input);
        let body = json
            .deserialize_map(Body {
                each: &mut each,
                failed: &mut failed,
            })
            .and_then(|body| json.end().map(|()| body));
        if let Some(error) = failed {
            return Err(error);
        }
        let (header, parts) = body.map_err(invalid_data)?;
        if header.format != FORMAT
            || header.repo_id != self.config().repo_id
            || header.snapshot_id != id.snapshot_id
            || header.sequence != id.sequence
        {
            return Err(invalid("checkpoint does not match its name"));
        }
        super::timestamp(&header.time)?;
        let mut seen = HashSet::new();
        for part in &parts {
            part.validate()?;
            if !seen.insert(&part.id) {
                return Err(invalid("duplicate part"));
            }
        }
        Ok(Checkpoint {
            id: id.clone(),
            time: header.time,
            parts,
        })
    }
}

impl<S: Store> SnapshotWriter<'_, S> {
    /// Record the parts so far and the entries that are done. All content of
    /// the entries must be in these parts.
    pub fn checkpoint(&mut self, time: &str, entries: &mut EntryList) -> io::Result<()> {
        super::timestamp(time)?;
        self.publish_indexes()?;
        let id = CheckpointId {
            snapshot_id: self.info.snapshot_id.clone(),
            sequence: self.checkpoints + 1,
        };
        let encoder = zstd::stream::write::Encoder::new(spooled_tempfile(1 << 20), 3)?;
        let mut out = BufWriter::with_capacity(64 << 10, encoder);
        write!(
            out,
            r#"{{"format":{FORMAT},"repo_id":"{}","snapshot_id":"{}","sequence":{},"time":"{time}","parts":"#,
            self.repo.config().repo_id,
            id.snapshot_id.as_str(),
            id.sequence
        )?;
        let parts: Vec<_> = self.parts.iter().map(|part| &part.info).collect();
        serde_json::to_writer(&mut out, &parts)?;
        out.write_all(b",\"entries\":[")?;
        for (i, row) in entries.rows.rows()?.enumerate() {
            if i > 0 {
                out.write_all(b",")?;
            }
            out.write_all(&row?.1)?;
        }
        out.write_all(b"]}\n")?;
        let plain = out
            .into_inner()
            .map_err(|error| error.into_error())?
            .finish()?;
        let mut stored = self.repo.encrypt(plain)?;
        stored.rewind()?;
        self.repo
            .store()
            .put_once(&self.repo.checkpoint_key(&id), &mut stored)?;
        self.checkpoints = id.sequence;
        Ok(())
    }
}

struct Head {
    format: u8,
    repo_id: String,
    snapshot_id: SnapshotId,
    sequence: u64,
    time: String,
}

/// Reads the object and hands its entries on one by one.
struct Body<'a, F> {
    each: &'a mut F,
    failed: &'a mut Option<io::Error>,
}

#[derive(Deserialize)]
#[serde(field_identifier, rename_all = "snake_case")]
enum Field {
    Format,
    RepoId,
    SnapshotId,
    Sequence,
    Time,
    Parts,
    Entries,
}

impl<'de, F: FnMut(Entry) -> io::Result<()>> Visitor<'de> for Body<'_, F> {
    type Value = (Head, Vec<PartRef>);

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a checkpoint")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        fn once<'de, T: Deserialize<'de>, A: MapAccess<'de>>(
            slot: &mut Option<T>,
            map: &mut A,
        ) -> Result<(), A::Error> {
            if slot.replace(map.next_value()?).is_some() {
                return Err(A::Error::custom("a field is there twice"));
            }
            Ok(())
        }
        let (mut format, mut repo_id, mut snapshot_id) = (None, None, None);
        let (mut sequence, mut time, mut parts, mut entries) = (None, None, None, None);
        while let Some(field) = map.next_key()? {
            match field {
                Field::Format => once(&mut format, &mut map)?,
                Field::RepoId => once(&mut repo_id, &mut map)?,
                Field::SnapshotId => once(&mut snapshot_id, &mut map)?,
                Field::Sequence => once(&mut sequence, &mut map)?,
                Field::Time => once(&mut time, &mut map)?,
                Field::Parts => once(&mut parts, &mut map)?,
                Field::Entries => {
                    let list = Entries {
                        each: &mut *self.each,
                        failed: &mut *self.failed,
                    };
                    if entries.replace(map.next_value_seed(list)?).is_some() {
                        return Err(A::Error::custom("a field is there twice"));
                    }
                }
            }
        }
        let missing = || A::Error::custom("a field is missing");
        entries.ok_or_else(missing)?;
        Ok((
            Head {
                format: format.ok_or_else(missing)?,
                repo_id: repo_id.ok_or_else(missing)?,
                snapshot_id: snapshot_id.ok_or_else(missing)?,
                sequence: sequence.ok_or_else(missing)?,
                time: time.ok_or_else(missing)?,
            },
            parts.ok_or_else(missing)?,
        ))
    }
}

struct Entries<'a, F> {
    each: &'a mut F,
    failed: &'a mut Option<io::Error>,
}

impl<'de, F: FnMut(Entry) -> io::Result<()>> DeserializeSeed<'de> for Entries<'_, F> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, input: D) -> Result<(), D::Error> {
        input.deserialize_seq(self)
    }
}

impl<'de, F: FnMut(Entry) -> io::Result<()>> Visitor<'de> for Entries<'_, F> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a list of entries")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        let mut last: Option<super::ByteName> = None;
        while let Some(entry) = seq.next_element::<Entry>()? {
            if last.is_some_and(|last| last.0.as_os_str() >= entry.path.0.as_os_str()) {
                return Err(A::Error::custom("entries are not sorted"));
            }
            last = Some(entry.path.clone());
            if let Err(error) = (self.each)(entry) {
                *self.failed = Some(error);
                return Err(A::Error::custom("stopped"));
            }
        }
        Ok(())
    }
}

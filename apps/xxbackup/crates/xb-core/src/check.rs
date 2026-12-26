//! Verify a repository: its structure, and with `read_data` every byte of
//! the parts. Each problem is reported by name, and the check goes on.

use crate::job::{self, EntryOutcome, Error, Event, Phase, Reporter, Result};
use crate::repository::Repository;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, Read};
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use xb_format::snapshot::{PartRef, RecordStore, References, SnapshotId, Store};
use xb_format::{IndexSource, TrustedKeys};
use xb_store::Backend;

/// Which parts to read in full.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Subset {
    /// One of `of` shares that together are all parts. Which parts a share has does not
    /// change, so a different one each day reads everything in `of` days.
    Share { number: u64, of: u64 },
    /// A random choice, in millionths of all parts.
    Random(u32),
}

impl std::str::FromStr for Subset {
    type Err = String;
    fn from_str(text: &str) -> std::result::Result<Self, String> {
        let wrong = || format!("{text:?} is neither a share such as 1/7 nor a percentage");
        if let Some(percent) = text.strip_suffix('%') {
            let percent: f64 = percent.parse().map_err(|_| wrong())?;
            return if percent > 0.0 && percent <= 100.0 {
                Ok(Self::Random((percent * 10_000.0).ceil() as u32))
            } else {
                Err(wrong())
            };
        }
        let (number, of) = text.split_once('/').ok_or_else(wrong)?;
        let (number, of) = number.parse().ok().zip(of.parse().ok()).ok_or_else(wrong)?;
        if number == 0 || number > of {
            return Err(wrong());
        }
        Ok(Self::Share { number, of })
    }
}

impl Subset {
    fn choose<T>(self, parts: Vec<T>, id: impl Fn(&T) -> &str) -> io::Result<Vec<T>> {
        Ok(match self {
            // The ID is a digest, so its digits spread the parts evenly.
            Self::Share { number, of } => parts
                .into_iter()
                .filter(|part| {
                    u64::from_str_radix(&id(part)[..15], 16).is_ok_and(|id| id % of == number - 1)
                })
                .collect(),
            Self::Random(millionths) => {
                let mut keyed = parts
                    .into_iter()
                    .map(|part| Ok((xb_format::snapshot::random_id()?, part)))
                    .collect::<io::Result<Vec<_>>>()?;
                keyed.sort_by(|a, b| a.0.cmp(&b.0));
                let count =
                    (keyed.len() as u64 * u64::from(millionths)).div_ceil(1_000_000) as usize;
                keyed
                    .into_iter()
                    .take(count)
                    .map(|(_, part)| part)
                    .collect()
            }
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub snapshots: u64,
    pub parts: u64,
    /// Parts that were read in full, and their size.
    pub read: u64,
    pub read_bytes: u64,
    /// Parts that no snapshot lists. Prune removes them.
    pub unused_parts: u64,
    /// Snapshots that were never finished.
    pub incomplete: u64,
    pub problems: Vec<String>,
}

/// Parts that are read at the same time.
const READERS: usize = 6;

struct Checker<'a> {
    report: Report,
    reporter: &'a mut dyn Reporter,
}

impl Checker<'_> {
    fn problem(&mut self, message: String) -> Result<()> {
        self.report.problems.push(message.clone());
        self.reporter.report(Event::Warning(job::Warning {
            path: None,
            message,
        }))
    }
}

/// Names of parts by their ID, and what else lies in `parts/`.
fn stored(repo: &Repository) -> io::Result<HashSet<String>> {
    Ok(repo.store().list("parts/")?.into_iter().collect())
}

pub fn check(
    repo: &Repository,
    read_data: Option<Option<Subset>>,
    reporter: &mut dyn Reporter,
) -> Result<Report> {
    check_signed(repo, read_data, None, reporter)
}

/// With trusted keys every snapshot has to have a signature by one of them.
pub fn check_signed(
    repo: &Repository,
    read_data: Option<Option<Subset>>,
    trusted: Option<&TrustedKeys>,
    reporter: &mut dyn Reporter,
) -> Result<Report> {
    let mut checker = Checker {
        report: Report::default(),
        reporter,
    };
    checker.reporter.report(Event::Phase(Phase::Reading))?;
    let objects = stored(repo)?;

    let mut parts: BTreeMap<String, PartRef> = BTreeMap::new();
    let mut snapshots = Vec::new();
    let mut names = repo.store().snapshot_names()?;
    names.sort_unstable();
    for name in names {
        checker.reporter.cancelled()?;
        let Ok(id) = name.parse::<SnapshotId>() else {
            checker.problem(format!("snapshots/{name}: this is not a snapshot"))?;
            continue;
        };
        match repo.snapshot(&id) {
            Ok(Some(snapshot)) => {
                for part in &snapshot.parts {
                    match parts.get(&part.id) {
                        None => {
                            parts.insert(part.id.clone(), part.clone());
                        }
                        Some(known) if known == part => {}
                        Some(_) => checker.problem(format!(
                            "snapshot {name}: another snapshot describes the part {} differently",
                            part.id
                        ))?,
                    }
                }
                snapshots.push(snapshot);
            }
            // An interrupted backup. It takes space and harms nothing.
            Ok(None) => checker.report.incomplete += 1,
            Err(error) => checker.problem(format!("snapshot {name}: {error}"))?,
        }
    }
    checker.report.snapshots = snapshots.len() as u64;
    checker.report.parts = parts.len() as u64;

    // The index of a part is small, and it says what the part has to have.
    let mut store = RecordStore::default();
    let mut records: HashMap<&str, Range<u64>> = HashMap::new();
    let mut known = HashSet::new();
    let mut lost_indexes = 0u64;
    for part in parts.values() {
        checker.reporter.cancelled()?;
        let keys = [
            part.tar_key_for(repo.config())?,
            part.index_key_for(repo.config())?,
        ];
        let missing: Vec<_> = keys.iter().filter(|key| !objects.contains(*key)).collect();
        // A part has a copy of its index, so it is still of use without one.
        // Nothing can bring back the lost index of an encrypted part.
        let encrypted = !repo.config().age_suffix().is_empty();
        for key in &missing {
            if encrypted && **key == keys[1] {
                lost_indexes += 1;
            } else {
                checker.problem(format!("{key}: the object is missing"))?;
            }
        }
        if !missing.contains(&&keys[0]) {
            match repo.part_reader(part) {
                Ok(reader) => {
                    if reader.index_source() != IndexSource::Detached
                        && !missing.contains(&&keys[1])
                    {
                        checker.problem(format!("{}: the index is damaged", keys[1]))?;
                    }
                    if reader.index_source() == IndexSource::Scan {
                        checker.problem(format!("{}: the index in it is damaged", keys[0]))?;
                    }
                    records.insert(&part.id, store.put(reader.records())?);
                }
                Err(error) => checker.problem(format!("{}: {error}", keys[0]))?,
            }
        }
        known.extend(keys);
    }
    checker.report.unused_parts = objects
        .iter()
        .filter(|key| !known.contains(*key) && key.contains(".tar"))
        .count() as u64;

    for (count, what) in [
        (checker.report.incomplete, "snapshots are not complete"),
        (checker.report.unused_parts, "parts belong to no snapshot"),
    ] {
        if count > 0 {
            checker.reporter.report(Event::Warning(job::Warning {
                path: None,
                message: format!(
                    "{count} {what}. A backup that runs or was interrupted leaves them, and they do no harm"
                ),
            }))?;
        }
    }
    if lost_indexes > 0 {
        checker.reporter.report(Event::Warning(job::Warning {
            path: None,
            message: format!(
                "{lost_indexes} indexes of parts are missing. The copy in each part serves instead, \
                 so nothing is lost"
            ),
        }))?;
    }
    let total = snapshots.len() as u64 + parts.len() as u64;
    checker.reporter.report(Event::Totals {
        entries: Some(total),
        bytes: None,
    })?;
    let mut done = 0;
    for snapshot in &snapshots {
        checker.reporter.cancelled()?;
        let name = snapshot.snapshot_id.as_str();
        let before = checker.report.problems.len();
        let indexes: Option<Vec<_>> = snapshot
            .parts
            .iter()
            .map(|part| Some((part.id.as_str(), records.get(part.id.as_str())?.clone())))
            .collect();
        let mut references = indexes
            .map(|indexes| References::new(indexes, &store, snapshot.standalone))
            .transpose()?;
        let mut mismatch = None;
        let manifest = repo.verify_manifest(snapshot, |entry| {
            if let (Some(references), None) = (&mut references, &mismatch) {
                mismatch = references.add(&entry).err();
            }
            Ok(())
        });
        match (manifest, references, mismatch) {
            (Err(error), ..) => {
                checker.problem(format!("snapshot {name}: the manifest: {error}"))?;
            }
            (_, None, _) => {
                checker.problem(format!("snapshot {name}: it needs a part that is damaged"))?;
            }
            (_, Some(references), mismatch) => {
                if let Some(error) = mismatch.or_else(|| references.check().err()) {
                    checker.problem(format!("snapshot {name}: {error}"))?;
                }
            }
        }
        if let Some(trusted) = trusted {
            if let Err(error) = repo.signer(snapshot, trusted) {
                checker.problem(format!("snapshot {name}: {error}"))?;
            }
        } else if snapshot.signed && !repo.has_signature(snapshot)? {
            checker.problem(format!("snapshot {name}: the signature is missing"))?;
        }
        if let Err(error) = repo.restore_kit(snapshot) {
            checker.problem(format!("snapshot {name}: the restore kit: {error}"))?;
        }
        done += 1;
        let failed = checker.report.problems.len() > before;
        finished(&mut checker, done, failed)?;
    }

    if let Some(subset) = read_data {
        checker.reporter.report(Event::Phase(Phase::Verifying))?;
        let readable: Vec<_> = parts
            .values()
            .filter(|part| records.contains_key(part.id.as_str()))
            .collect();
        let chosen = match subset {
            Some(subset) => subset.choose(readable, |part| &part.id)?,
            None => readable,
        };
        let keys = chosen
            .iter()
            .map(|part| part.tar_key_for(repo.config()))
            .collect::<io::Result<Vec<_>>>()?;
        let work: Vec<_> = keys.into_iter().zip(chosen).collect();
        let verify = |part: &&PartRef| repo.verify_part(part).map(|()| part.size);
        read_parts(&work, &verify, &mut checker, &mut done)?;
    }
    Ok(checker.report)
}

fn finished(checker: &mut Checker<'_>, done: u64, failed: bool) -> Result<()> {
    checker.reporter.report(Event::EntryFinished {
        id: done,
        outcome: if failed {
            EntryOutcome::Failed
        } else {
            EntryOutcome::Done
        },
        entries_done: done,
    })
}

/// Read the parts with these names. `verify` returns the size.
fn read_parts<T: Sync>(
    parts: &[(String, T)],
    verify: &(dyn Fn(&T) -> io::Result<u64> + Sync),
    checker: &mut Checker<'_>,
    done: &mut u64,
) -> Result<()> {
    let next = AtomicUsize::new(0);
    // Each has a whole index in memory, and hashing uses more threads.
    let threads = thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(READERS);
    thread::scope(|scope| {
        let (sender, results) = mpsc::channel();
        for _ in 0..threads.min(parts.len()) {
            let (sender, next) = (sender.clone(), &next);
            scope.spawn(move || {
                while let Some((key, part)) = parts.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if sender.send((key, verify(part))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        let result = (|| {
            for (key, result) in &results {
                checker.reporter.cancelled()?;
                checker.report.read += 1;
                let failed = result.is_err();
                match result {
                    Ok(size) => checker.report.read_bytes += size,
                    Err(error) => checker.problem(format!("{key}: {error}"))?,
                }
                *done += 1;
                checker.reporter.report(Event::Bytes {
                    input: checker.report.read_bytes,
                    output: 0,
                })?;
                finished(checker, *done, failed)?;
            }
            Ok(())
        })();
        // Without a receiver the readers stop.
        drop(results);
        result
    })
}

/// Compare the stored parts with the checksums that every snapshot has next
/// to it (`parts.b3`). This needs no key, so a storage server can do it. It
/// cannot see whether someone changed both.
pub fn storage(
    store: &dyn Backend,
    subset: Option<Subset>,
    reporter: &mut dyn Reporter,
) -> Result<Report> {
    let mut checker = Checker {
        report: Report::default(),
        reporter,
    };
    checker.reporter.report(Event::Phase(Phase::Reading))?;
    let objects: HashSet<String> = store.list("")?.into_iter().collect();
    let mut parts: BTreeMap<String, String> = BTreeMap::new();
    let mut names = store.snapshot_names()?;
    names.sort_unstable();
    for name in names {
        checker.reporter.cancelled()?;
        let own = |file: &str| format!("snapshots/{name}/{file}");
        if !objects.contains(&own("snapshot.json")) && !objects.contains(&own("snapshot.json.age"))
        {
            checker.report.incomplete += 1;
            continue;
        }
        checker.report.snapshots += 1;
        let list = own("parts.b3");
        let mut text = String::new();
        let read = store.get(&list).and_then(|object| {
            // About 200 bytes for each part.
            object.take(1 << 30).read_to_string(&mut text)
        });
        if let Err(error) = read {
            checker.problem(format!("{list}: {error}"))?;
            continue;
        }
        for line in text.lines() {
            let row = line
                .split_once("  ")
                .filter(|(digest, key)| is_part(digest, key));
            let Some((digest, key)) = row else {
                checker.problem(format!("{list}: a line is damaged"))?;
                break;
            };
            match parts.get(key) {
                None => {
                    parts.insert(key.to_owned(), digest.to_owned());
                }
                Some(known) if known == digest => {}
                Some(_) => checker.problem(format!(
                    "{list}: another snapshot has a different checksum for {key}"
                ))?,
            }
        }
    }
    checker.report.parts = parts.len() as u64;
    let mut there = Vec::new();
    for (key, digest) in parts {
        if objects.contains(&key) {
            there.push((key, digest));
        } else {
            checker.problem(format!("{key}: the object is missing"))?;
        }
    }
    if let Some(subset) = subset {
        there = subset.choose(there, |(_, digest)| digest)?;
    }
    checker.reporter.report(Event::Totals {
        entries: Some(there.len() as u64),
        bytes: None,
    })?;
    checker.reporter.report(Event::Phase(Phase::Verifying))?;
    let work: Vec<_> = there
        .into_iter()
        .map(|(key, digest)| (key.clone(), (key, digest)))
        .collect();
    let verify = |(key, digest): &(String, String)| {
        let mut hasher = blake3::Hasher::new();
        let size = io::copy(&mut store.get(key)?, &mut hasher)?;
        if hasher.finalize().to_hex().as_str() == digest {
            Ok(size)
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the object does not have its checksum",
            ))
        }
    };
    read_parts(&work, &verify, &mut checker, &mut 0)?;
    Ok(checker.report)
}

/// A digest and the name of a part, which has that digest in it. The list is
/// not signed, so it must not lead anywhere else.
fn is_part(digest: &str, key: &str) -> bool {
    digest.len() == 64
        && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
        && key.starts_with("parts/")
        && key.contains(digest)
        && !key.split('/').any(|name| name == "..")
}

impl Report {
    /// An error if there are problems.
    pub fn result(&self) -> Result<()> {
        match self.problems.len() {
            0 => Ok(()),
            1 => Err(Error::corrupt("the repository has 1 problem")),
            n => Err(Error::corrupt(format!("the repository has {n} problems"))),
        }
    }
}

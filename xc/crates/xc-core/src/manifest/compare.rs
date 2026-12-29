//! What changed between two archives, or an archive and a folder (USE-2, MF6.1, VER-5).

use super::dupes::{Source, scan_members, stored_members};
use super::{
    Algorithm, Digests, Header, Kind, Member, MemberHashing, MemberOptions, Timestamp, decode_path,
    encode_path,
};
use crate::entry::{self, WalkDecision, WalkSettings};
use crate::error::{Error, Result};
use crate::platform::{self, Metadata, MetadataExt};
use crate::progress::{Phase, Progress};
use crate::stream::tap::TapWriter;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;
use std::path::{Component, Path, PathBuf};

/// Something about a member that is not the same on both sides.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "what", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Difference {
    /// A file became a folder, for example.
    Kind {
        old: Kind,
        new: Kind,
    },
    /// The contents of a file.
    Contents {
        old_size: u64,
        new_size: u64,
    },
    /// Where a symbolic link points.
    Target {
        old: String,
        new: String,
    },
    /// Permissions, and the special bits.
    Mode {
        old: u32,
        new: u32,
    },
    Uid {
        old: u64,
        new: u64,
    },
    Gid {
        old: u64,
        new: u64,
    },
    /// The modification time, in seconds since 1970.
    Modified {
        old: i64,
        new: i64,
    },
}

/// A member that both sides have, and is not the same.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Changed {
    /// Its path, in the encoding of a manifest.
    pub path: String,
    pub differences: Vec<Difference>,
}

/// A file with the same contents under another path.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Renamed {
    pub from: String,
    pub to: String,
}

/// What [`compare`] found. Each list is in the order of its paths.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct Comparison {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub renamed: Vec<Renamed>,
    pub changed: Vec<Changed>,
    /// How many members are the same.
    pub same: u64,
    /// Where each side's members came from.
    #[serde(skip)]
    pub sources: (Source, Source),
}

impl Comparison {
    pub fn is_same(&self) -> bool {
        self.added.is_empty()
            && self.removed.is_empty()
            && self.renamed.is_empty()
            && self.changed.is_empty()
    }
}

/// The members of one side, by their path without `./` and a final `/`.
struct Side {
    source: Source,
    members: BTreeMap<PathBuf, Member>,
    /// Digests that anyone can compute; those of an age archive need its key.
    algorithms: Vec<Algorithm>,
    /// Times are stored in units of two seconds, or without fractions.
    coarse: bool,
}

impl Side {
    fn new(source: Source) -> Self {
        Self {
            source,
            members: BTreeMap::new(),
            algorithms: Vec::new(),
            coarse: false,
        }
    }

    fn add(&mut self, header: &Header, member: Member) -> Result<()> {
        if self.algorithms.is_empty() {
            self.algorithms = header.algorithms.clone();
            self.algorithms.retain(|&a| a != Algorithm::Blake3Keyed);
            self.coarse = !header.format.starts_with("tar");
        }
        let path = plain(&decode_path(&member.path)?);
        // As with extraction, the last member with a path is the one that counts.
        if !path.as_os_str().is_empty() {
            self.members.insert(path, member);
        }
        Ok(())
    }

    fn stored(path: &Path) -> Result<Option<Self>> {
        let mut side = Self::new(Source::Manifest);
        let found = stored_members(path, |header, member| side.add(header, member))?;
        side.source = match found {
            Some(source) => source,
            None => return Ok(None),
        };
        Ok(Some(side))
    }

    fn scanned(path: &Path, algorithm: Algorithm, progress: &Progress) -> Result<Self> {
        let mut side = Self::new(Source::Scanned);
        scan_members(path, &[algorithm], progress, |header, member| {
            side.add(header, member)
        })?;
        side.algorithms = vec![algorithm];
        Ok(side)
    }

    /// Hard links as the files that they are, because ZIP and 7z have only those.
    fn resolve_links(&mut self) {
        let mut found = Vec::new();
        for (path, member) in &self.members {
            let mut target = member;
            // A link can name another link. A ring of them ends here.
            for _ in 0..self.members.len().min(64) {
                if target.kind != Kind::Hardlink {
                    break;
                }
                let next = (target.link.as_deref())
                    .and_then(|link| decode_path(link).ok())
                    .and_then(|link| self.members.get(&plain(&link)));
                let Some(next) = next else { break };
                target = next;
            }
            if member.kind == Kind::Hardlink && target.kind == Kind::File {
                let mut file = target.clone();
                file.path.clone_from(&member.path);
                found.push((path.clone(), file));
            }
        }
        self.members.extend(found);
    }
}

fn plain(path: &Path) -> PathBuf {
    path.components()
        .filter(|part| !matches!(part, Component::CurDir))
        .collect()
}

/// Compare `old` with `new`: archives, `.manifest` files, and `new` can also be a folder that has
/// what `old` holds. A manifest that describes an archive is believed, and then its contents are
/// not read, unless `read` is set.
///
/// The formats can differ. What only one side records is not compared, and times to the second or
/// two that the coarser format keeps.
pub fn compare(old: &Path, new: &Path, read: bool, progress: &Progress) -> Result<Comparison> {
    let folder = new.is_dir();
    if old.is_dir() {
        return Err(Error::invalid_request(
            "only the second of the two can be a folder",
        ));
    }
    let stored = |path: &Path| {
        let manifest = path.extension().is_some_and(|e| e == "manifest");
        if read && !manifest {
            return Ok(None);
        }
        Side::stored(path)
    };
    let usable = |side: &Option<Side>| {
        side.as_ref()
            .and_then(|side| side.algorithms.first().copied())
    };
    let (mut left, mut right) = (stored(old)?, if folder { None } else { stored(new)? });
    // Of an empty archive nothing says how it would be hashed, and nothing needs it.
    left = left.filter(|side| !side.algorithms.is_empty());
    right = right.filter(|side| !side.algorithms.is_empty());
    let shared = match (&left, &right) {
        (Some(left), Some(right)) => (left.algorithms.iter())
            .find(|algorithm| right.algorithms.contains(algorithm))
            .copied(),
        _ => usable(&left).or(usable(&right)).or(Some(Algorithm::Blake3)),
    };
    let algorithm = match shared {
        Some(algorithm) => algorithm,
        None => {
            // Two manifests without a common hash: read the second archive by the first's.
            let algorithm = usable(&left).expect("both have one");
            if new.extension().is_some_and(|e| e == "manifest") {
                return Err(Error::invalid_request(
                    "the two manifests have no hash in common; name the archives instead",
                ));
            }
            right = None;
            algorithm
        }
    };
    let mut left = match left {
        Some(side) => side,
        None => Side::scanned(old, algorithm, progress)?,
    };
    let mut right = match right {
        Some(side) => side,
        None if folder => on_disk(new, &left, algorithm, progress)?,
        None => Side::scanned(new, algorithm, progress)?,
    };
    left.resolve_links();
    right.resolve_links();
    Ok(differences(&left, &right, algorithm))
}

/// What is in `folder` of the things that are in `archive` at the top, with everything below them.
fn on_disk(
    folder: &Path,
    archive: &Side,
    algorithm: Algorithm,
    progress: &Progress,
) -> Result<Side> {
    let mut side = Side::new(Source::Folder);
    side.algorithms = vec![algorithm];
    let tops: BTreeSet<_> = (archive.members.keys())
        .filter_map(|path| path.components().next())
        .map(|top| PathBuf::from(top.as_os_str()))
        .collect();
    let roots = tops
        .into_iter()
        .filter(|top| folder.join(top).symlink_metadata().is_ok())
        .map(|top| (folder.join(&top), top));
    progress.begin(None, Phase::Reading);
    let mut hashing = MemberHashing::new(crate::resources::manifest_hash_threads());
    let mut linked = HashMap::<(u64, u64), Digests>::new();
    let settings = WalkSettings {
        depth_limit: usize::MAX,
        ..WalkSettings::default()
    };
    for source in entry::source_walk(
        roots,
        &[],
        settings,
        |_| Ok(WalkDecision::Include),
        |_, _, _| true,
        |_, _| Ok(true),
    ) {
        crate::check_interrupt()?;
        let source = source?;
        let meta = &source.metadata;
        let path = plain(&source.entry.path);
        let kind = kind_from_disk(meta);
        let (mut link, mut digests) = (None, Digests::new());
        let mut size = 0;
        if kind == Kind::Symlink {
            let target = std::fs::read_link(&source.disk)
                .map_err(|error| Error::io(error, "reading", &source.disk))?;
            link = Some(encode_path(target.as_os_str()));
        } else if kind == Kind::File {
            size = meta.len();
            progress.file(&path, Some(size));
            // A file of another size has other contents, so there is no need to read it.
            let other = archive.members.get(&path);
            let known =
                other.is_none_or(|other| other.kind == Kind::Hardlink || other.size == size);
            let id = (meta.dev(), meta.ino());
            if let Some(known) = linked.get(&id) {
                digests = known.clone();
            } else if known {
                let options = MemberOptions {
                    algorithms: &[algorithm],
                    outboard: false,
                    key: None,
                };
                let mut file = source.open()?;
                let mut tap = TapWriter::new(io::sink(), hashing.start(size, options)?);
                let count = crate::copy(&mut progress.reader(&mut file), &mut tap)?;
                digests = tap.finish().1?.digests;
                if count != size || !entry::unchanged_file(meta, &platform::file_metadata(&file)?) {
                    return Err(Error::source_changed(format!(
                        "{} changed while it was read",
                        source.disk.display()
                    )));
                }
                if meta.nlink() > 1 {
                    linked.insert(id, digests.clone());
                }
            }
            progress.file_done();
        }
        let member = Member {
            atime: None,
            ctime: None,
            digests,
            extensions: BTreeMap::new(),
            gid: cfg!(unix).then(|| meta.gid().into()),
            kind,
            link,
            mode: cfg!(unix).then(|| meta.mode() & 0o7777),
            mtime: Some(Timestamp {
                seconds: meta.mtime(),
                nanos: meta.mtime_nsec() as u32,
            }),
            path: encode_path(path.as_os_str()),
            size,
            uid: cfg!(unix).then(|| meta.uid().into()),
        };
        side.members.insert(path, member);
    }
    progress.finish();
    Ok(side)
}

fn kind_from_disk(meta: &Metadata) -> Kind {
    if meta.is_dir() {
        return Kind::Directory;
    }
    if meta.is_symlink() {
        return Kind::Symlink;
    }
    if meta.is_file() {
        return Kind::File;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        let kind = meta.file_type();
        if kind.is_fifo() {
            return Kind::Fifo;
        }
        if kind.is_char_device() {
            return Kind::CharacterDevice;
        }
        if kind.is_block_device() {
            return Kind::BlockDevice;
        }
    }
    Kind::Other
}

fn differences(left: &Side, right: &Side, algorithm: Algorithm) -> Comparison {
    let mut found = Comparison {
        added: Vec::new(),
        removed: Vec::new(),
        renamed: Vec::new(),
        changed: Vec::new(),
        same: 0,
        sources: (left.source, right.source),
    };
    // What only one side has. ZIP and 7z need not list folders, so one that only holds others is
    // no difference.
    let only = |here: &Side, there: &Side| -> Vec<PathBuf> {
        (here.members.iter())
            .filter(|(path, member)| {
                !there.members.contains_key(*path)
                    && !(member.kind == Kind::Directory
                        && there
                            .members
                            .range::<Path, _>((
                                std::ops::Bound::Excluded(path.as_path()),
                                std::ops::Bound::Unbounded,
                            ))
                            .next()
                            .is_some_and(|(next, _)| next.starts_with(path)))
            })
            .map(|(path, _)| path.clone())
            .collect()
    };
    let (mut removed, mut added) = (only(left, right), only(right, left));
    let contents = |side: &Side, path: &PathBuf| {
        let member = &side.members[path];
        let digest = member.digests.get(&algorithm)?;
        (member.kind == Kind::File && member.size > 0).then(|| (member.size, digest.clone()))
    };
    let mut gone: HashMap<_, Vec<PathBuf>> = HashMap::new();
    for path in removed.iter().rev() {
        if let Some(key) = contents(left, path) {
            gone.entry(key).or_default().push(path.clone());
        }
    }
    let mut from = BTreeSet::new();
    added.retain(|to| {
        let old = contents(right, to)
            .and_then(|key| gone.get_mut(&key))
            .and_then(Vec::pop);
        let Some(old) = old else { return true };
        found.renamed.push(Renamed {
            from: encode_path(old.as_os_str()),
            to: encode_path(to.as_os_str()),
        });
        from.insert(old);
        false
    });
    removed.retain(|path| !from.contains(path));
    let named = |paths: Vec<PathBuf>| {
        (paths.iter())
            .map(|path| encode_path(path.as_os_str()))
            .collect()
    };
    found.removed = named(removed);
    found.added = named(added);
    let coarse = left.coarse || right.coarse;
    for (path, old) in &left.members {
        let Some(new) = right.members.get(path) else {
            continue;
        };
        let differences = member_differences(old, new, algorithm, coarse);
        if differences.is_empty() {
            found.same += 1;
        } else {
            found.changed.push(Changed {
                path: encode_path(path.as_os_str()),
                differences,
            });
        }
    }
    found
}

fn member_differences(
    old: &Member,
    new: &Member,
    algorithm: Algorithm,
    coarse: bool,
) -> Vec<Difference> {
    let mut found = Vec::new();
    if old.kind != new.kind {
        return vec![Difference::Kind {
            old: old.kind,
            new: new.kind,
        }];
    }
    if old.kind == Kind::File
        && (old.size != new.size || old.digests.get(&algorithm) != new.digests.get(&algorithm))
    {
        found.push(Difference::Contents {
            old_size: old.size,
            new_size: new.size,
        });
    }
    if let (Some(a), Some(b)) = (&old.link, &new.link)
        && a != b
    {
        found.push(Difference::Target {
            old: a.clone(),
            new: b.clone(),
        });
    }
    // Systems do not agree on a link's own permissions and times, and nothing uses them.
    if old.kind != Kind::Symlink {
        if let (Some(old), Some(new)) = (old.mode, new.mode)
            && (old ^ new) & 0o7777 != 0
        {
            found.push(Difference::Mode {
                old: old & 0o7777,
                new: new & 0o7777,
            });
        }
        if let (Some(old), Some(new)) = (old.mtime, new.mtime)
            && !same_time(old, new, coarse)
        {
            found.push(Difference::Modified {
                old: old.seconds,
                new: new.seconds,
            });
        }
    }
    if let (Some(old), Some(new)) = (old.uid, new.uid)
        && old != new
    {
        found.push(Difference::Uid { old, new });
    }
    if let (Some(old), Some(new)) = (old.gid, new.gid)
        && old != new
    {
        found.push(Difference::Gid { old, new });
    }
    found
}

/// Tar keeps whole seconds or all of the time, and ZIP can round down to two.
fn same_time(old: Timestamp, new: Timestamp, coarse: bool) -> bool {
    if coarse {
        return old.seconds.abs_diff(new.seconds) < 2;
    }
    old.seconds == new.seconds && (old.nanos == new.nanos || old.nanos == 0 || new.nanos == 0)
}

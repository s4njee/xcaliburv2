//! Take files out of snapshots that exist already (RET-7), such as a password
//! that was saved by accident.
//!
//! Each snapshot that has some of them gets a successor without them, as prune
//! and repair make them. The data goes when the old snapshots are forgotten
//! and `prune --max-unused 0%` has packed the parts again that it was in.

use crate::job::{self, Error, Event, JobPath, Phase, Reporter, Result};
use crate::ledger;
use crate::lock::Lease;
use crate::repair::cannot_sign;
use crate::repository::Repository;
use crate::select::{Excludes, Selection};
use crate::snapshots::{self, Filter};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io;
use std::path::Path;
use xb_format::snapshot::{Entry, EntryList, EntryType, Location, Snapshot, SnapshotId};
use xb_format::{SigningKey, TrustedKeys};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RewriteOptions {
    /// What to take out. It cannot have markers, which need the real files.
    pub excludes: Excludes,
    /// Forget the snapshots that were replaced.
    pub forget: bool,
    /// Rewrite the snapshots that this key has signed, and not the others.
    pub sign: Option<JobPath>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub dry_run: bool,
    /// Snapshots that got a successor.
    pub replaced: u64,
    pub forgotten: u64,
    /// What the successors do not have. A file that several snapshots had
    /// counts for each.
    pub files: u64,
    pub bytes: u64,
    /// Snapshots that still have the files.
    pub skipped: u64,
}

/// The names of one file.
#[derive(Default)]
struct Group {
    /// Where the content is, and whether the first name stays.
    primary: Option<(Location, bool)>,
    /// Other names that stay, and the first of them.
    links: u64,
    heir: Option<Entry>,
}

/// What a snapshot loses.
#[derive(Default)]
struct Cut {
    left: u64,
    entries: u64,
    files: u64,
    bytes: u64,
    groups: HashMap<u64, Group>,
}

fn leaves_out(selection: &Selection, entry: &Entry) -> bool {
    selection.leaves_out(
        &Path::new("/").join(&entry.path.0),
        entry.kind == EntryType::Dir,
        entry.is_regular().then_some(entry.size),
    )
}

impl Cut {
    fn new(repo: &Repository, snapshot: &Snapshot, selection: &Selection) -> Result<Self> {
        let mut cut = Self::default();
        repo.read_manifest(snapshot, |entry| {
            let out = leaves_out(selection, &entry);
            if out {
                cut.entries += 1;
                if entry.is_regular() {
                    cut.files += 1;
                    cut.bytes += entry.size;
                }
            } else {
                cut.left += 1;
            }
            if let Some(group) = entry.group {
                let group = cut.groups.entry(group).or_default();
                if entry.kind != EntryType::Hardlink {
                    group.primary = Some((entry.loc, !out));
                } else if !out {
                    group.links += 1;
                    // They come sorted by path.
                    group.heir.get_or_insert(entry);
                }
            }
            Ok(())
        })?;
        Ok(cut)
    }

    /// The entry in the successor. If the first name of a file is gone, the
    /// next one takes its place.
    fn adapt(&self, mut entry: Entry) -> io::Result<Entry> {
        let Some(group) = entry.group.and_then(|group| self.groups.get(&group)) else {
            return Ok(entry);
        };
        let Some((loc, stays)) = &group.primary else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "a hard link has no first name",
            ));
        };
        // Another name can have a member of its own without content.
        entry.loc = loc.clone();
        let heir = group.heir.as_ref().filter(|_| !stays);
        if let Some(heir) = heir {
            if heir.path == entry.path {
                entry.kind = EntryType::File;
                entry.target = None;
            } else {
                entry.target = Some(heir.path.clone());
            }
        }
        // The first name counts with those that link to it.
        if group.links + u64::from(*stays) < 2 {
            entry.group = None;
        }
        Ok(entry)
    }
}

struct Rewriter<'a> {
    repo: &'a Repository,
    selection: Selection,
    lease: &'a Lease,
    renamed: HashMap<SnapshotId, SnapshotId>,
}

impl Rewriter<'_> {
    fn commit(&mut self, snapshot: &Snapshot, cut: &Cut) -> Result<SnapshotId> {
        let mut info = snapshot.info();
        info.snapshot_id = snapshot.snapshot_id.successor()?;
        // Its parts are no longer its own.
        info.standalone = false;
        let parent = info.parent.as_ref();
        if let Some(new) = parent.and_then(|parent| self.renamed.get(parent)) {
            info.parent = Some(new.clone());
        }
        let mut writer = self.repo.begin(info)?;
        for part in &snapshot.parts {
            writer.reference_part(part.clone())?;
        }
        let mut entries = EntryList::new();
        self.repo.read_manifest(snapshot, |entry| {
            if leaves_out(&self.selection, &entry) {
                return Ok(());
            }
            entries.push(&cut.adapt(entry)?)
        })?;
        self.lease.check()?;
        Ok(writer.commit(entries)?.snapshot_id)
    }
}

/// Write the snapshots again that are named, or all that fit the filter,
/// without what the options exclude.
#[allow(clippy::too_many_arguments)]
pub fn rewrite(
    repo: &mut Repository,
    signer: Option<SigningKey>,
    names: &[String],
    filter: &Filter,
    options: &RewriteOptions,
    dry_run: bool,
    reporter: &mut dyn Reporter,
    lease: &Lease,
) -> Result<Report> {
    let excludes = &options.excludes;
    if excludes.caches || !excludes.if_present.is_empty() {
        return Err(Error::invalid_request(
            "a rewrite cannot look into files for markers",
        ));
    }
    let selection = Selection::new(excludes)?;
    if selection.is_empty() {
        return Err(Error::invalid_request("nothing is excluded"));
    }
    let trusted = signer
        .as_ref()
        .map(|key| TrustedKeys::parse(&key.public_text("this key")?))
        .transpose()?;
    if let Some(signer) = signer {
        repo.sign_with(signer);
    }
    let repo = &*repo;
    let mut found = snapshots::list(repo, None)?;
    found.retain(|snapshot| filter.matches(snapshot));
    if !names.is_empty() {
        let mut named = Vec::new();
        for name in names {
            named.push(snapshots::resolve(&found, name)?.id.clone());
        }
        found.retain(|snapshot| named.contains(&snapshot.id));
    }

    let mut report = Report {
        dry_run,
        ..Report::default()
    };
    let mut rewriter = Rewriter {
        repo,
        selection,
        lease,
        renamed: HashMap::new(),
    };
    let mut old = Vec::new();
    reporter.report(Event::Phase(Phase::Reading))?;
    for summary in found {
        reporter.cancelled()?;
        let id: SnapshotId = summary.id.parse()?;
        let Some(snapshot) = repo.snapshot(&id)? else {
            continue;
        };
        let cut = Cut::new(repo, &snapshot, &rewriter.selection)?;
        if cut.entries == 0 {
            continue;
        }
        let problem = if cut.left == 0 {
            Some("nothing would be left of it, so forget it instead".to_owned())
        } else {
            cannot_sign(repo, &snapshot, trusted.as_ref())?
        };
        if let Some(problem) = problem {
            report.skipped += 1;
            reporter.incomplete();
            reporter.report(Event::Warning(job::Warning {
                path: None,
                message: format!("snapshot {} stays as it is: {problem}", summary.id),
            }))?;
            continue;
        }
        let new = if dry_run {
            None
        } else {
            let new = rewriter.commit(&snapshot, &cut)?;
            rewriter.renamed.insert(id.clone(), new.clone());
            Some(new.as_str().to_owned())
        };
        report.replaced += 1;
        report.files += cut.files;
        report.bytes += cut.bytes;
        reporter.report(Event::Replaced {
            old: summary.id,
            new,
            lost_files: cut.files,
            lost_bytes: cut.bytes,
        })?;
        old.push(id);
    }
    if trusted.is_some() && !old.is_empty() {
        reporter.report(Event::Warning(job::Warning {
            path: None,
            message: "prune does not pack the parts of signed snapshots again, so data stays in \
                      parts that hold something else too"
                .into(),
        }))?;
    }
    if options.forget && !old.is_empty() {
        if !dry_run {
            ledger::forget(repo, &old, lease.timestamp()?)?;
        }
        report.forgotten = old.len() as u64;
    }
    reporter.report(Event::Rewritten(report.clone()))?;
    Ok(report)
}

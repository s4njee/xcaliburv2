//! Putting files back, one at a time.
//!
//! A [`Restorer`] writes members below one folder: in any order, under any names, and from anywhere,
//! such as a [`MemberReader`](crate::stream::tar::MemberReader) or a file of the caller's own. Nothing
//! gets out of that folder, whatever the names and links in an archive say. A symlink that leads out of
//! it is refused, unless [`RestorePolicy::links_out`] is set.
//!
//! ```
//! use xc_core::restore::{RestorePolicy, Restorer};
//! use xc_core::stream::meta::{MemberKind, MemberMeta};
//!
//! # fn main() -> xc_core::Result<()> {
//! let folder = tempfile::tempdir()?;
//! let mut restorer = Restorer::new(folder.path(), RestorePolicy::default())?;
//! let mut meta = MemberMeta::new("home/notes.txt", MemberKind::File);
//! meta.size = 4;
//! restorer.restore(&meta, "old/notes.txt", &mut &b"text"[..])?;
//! let missing = restorer.finish()?;
//! assert!(missing.is_empty());
//! assert_eq!(std::fs::read(folder.path().join("old/notes.txt"))?, b"text");
//! # Ok(())
//! # }
//! ```

use crate::entry::{Entry, EntryContent, Existing, ExtractPolicy, Extractor, FileOutput, Kind};
use crate::error::{Error, Result};
use crate::job::conflicts::Replay;
use crate::job::{ExtractOptions, LeftOut, Limitation, Placement, Resolver, names};
use crate::questions::{Answer, Conflict, OnConflict};
#[cfg(target_os = "macos")]
use crate::stream::meta::file_time;
use crate::stream::meta::{Keep, MemberKind, MemberMeta};
use crate::tarball::{Pax, metadata};
use filetime::FileTime;
use std::fmt;
use std::io::{self, Read};
use std::ops::Range;
use std::path::{Path, PathBuf};

/// Whom restored files belong to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Owner {
    /// Whoever restores them.
    #[default]
    Current,
    /// The user and group with the names that are stored, or else with the numbers. This takes root;
    /// for others [`Restorer::finish`] counts what didn't get its owner.
    Names,
    /// The user and group with the numbers that are stored. For another system's disk.
    Numbers,
}

/// Which permissions restored files get.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Permissions {
    /// The stored ones, without those that the umask takes away.
    #[default]
    Usual,
    /// The stored ones.
    Exact,
    /// The stored ones, with the setuid, setgid and sticky bits. A file that doesn't get its owner
    /// doesn't get the first two either.
    Special,
}

/// What to restore, and what to do about files that are there. By default as
/// [`Request::Extract`](crate::job::Request::Extract) does it: nothing is replaced, and files belong to
/// whoever restores them.
///
/// # Example
///
/// ```
/// use xc_core::questions::OnConflict;
/// use xc_core::restore::{Owner, Permissions, RestorePolicy};
///
/// // As a program that was started by root restores a system from a backup it trusts.
/// let mut policy = RestorePolicy::everything();
/// policy.conflicts = OnConflict::Replace;
/// policy.links_out = true;
///
/// // As anybody restores some files.
/// let policy = RestorePolicy::default();
/// assert_eq!((policy.owner, policy.permissions), (Owner::Current, Permissions::Usual));
/// ```
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct RestorePolicy {
    /// What to do about files that are there. [`OnConflict::Ask`] needs [`Restorer::ask`].
    pub conflicts: OnConflict,
    /// Whom files belong to.
    pub owner: Owner,
    /// Which permissions they get.
    pub permissions: Permissions,
    /// Whether they get the time they were last changed.
    pub times: bool,
    /// Which extended attributes, ACLs, flags and labels they get.
    pub keep: Keep,
    /// Whether symlinks that are absolute or lead out of the folder are restored as they are stored,
    /// as a backup of a whole system needs. If not, which is the default also in
    /// [`everything`](Self::everything), they are refused with
    /// [`ErrorKind::UnsafePath`](crate::ErrorKind::UnsafePath).
    ///
    /// The restorer itself never goes through such a link: a member below one is refused. Programs
    /// that use the folder later do follow it, so set this only for archives whose maker is trusted.
    pub links_out: bool,
}

impl Default for RestorePolicy {
    fn default() -> Self {
        Self {
            conflicts: OnConflict::Fail,
            owner: Owner::Current,
            permissions: Permissions::Usual,
            times: true,
            keep: Keep::Everyday,
            links_out: false,
        }
    }
}

impl RestorePolicy {
    /// Everything that a backup has. Best done as root.
    pub fn everything() -> Self {
        Self {
            owner: Owner::Names,
            permissions: Permissions::Special,
            keep: Keep::All,
            ..Self::default()
        }
    }
}

/// What became of a member.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RestoreOutcome {
    /// It was restored.
    #[non_exhaustive]
    Restored {
        /// Where it is, below the folder. This differs from what was asked for if that name was taken.
        path: PathBuf,
        /// What was there before now has this name.
        backup: Option<PathBuf>,
    },
    /// What was there stays, because the policy or the answer to a question says so.
    #[non_exhaustive]
    Kept {
        /// Where it is, below the folder.
        path: PathBuf,
    },
}

/// Something to ask about a conflict.
type Ask<'a> = dyn FnMut(&Conflict) -> Result<Answer> + Send + 'a;

/// Writes members below a folder. See the [module](self).
///
/// Each file gets what belongs to it right away. A folder only gets its time and permissions in
/// [`finish`](Self::finish), because files that go into it would change them. On macOS, ACLs and flags
/// against changes also come then, because they can stop the rest.
///
/// A file that replaces another does so when it is complete. A new file is visible while it is written,
/// and removed if that fails. After an error in a member the next ones can go on.
///
/// # Example
///
/// ```
/// use xc_core::questions::{Answer, OnConflict, Resolution, Scope};
/// use xc_core::restore::{RestoreOutcome, RestorePolicy, Restorer};
/// use xc_core::stream::meta::{MemberKind, MemberMeta};
///
/// # fn main() -> xc_core::Result<()> {
/// let folder = tempfile::tempdir()?;
/// std::fs::write(folder.path().join("a.txt"), "mine")?;
/// let mut policy = RestorePolicy::default();
/// policy.conflicts = OnConflict::Ask;
/// let mut restorer = Restorer::new(folder.path(), policy)?.ask(|conflict| {
///     assert_eq!(conflict.path, std::path::Path::new("a.txt"));
///     Ok(Answer::Conflict { resolution: Resolution::Backup, scope: Scope::Job })
/// });
///
/// let mut meta = MemberMeta::new("a.txt", MemberKind::File);
/// meta.size = 6;
/// let outcome = restorer.restore(&meta, "a.txt", &mut &b"backup"[..])?;
/// let RestoreOutcome::Restored { backup: Some(backup), .. } = outcome else {
///     unreachable!("the old file is kept under another name");
/// };
/// println!("the old file is now {}", backup.display());
/// // A second name for it.
/// restorer.link("b.txt", "a.txt")?;
/// restorer.finish()?;
/// assert_eq!(std::fs::read(folder.path().join("b.txt"))?, b"backup");
/// # Ok(())
/// # }
/// ```
pub struct Restorer<'a> {
    extractor: Extractor,
    resolver: Option<Resolver<'static>>,
    policy: RestorePolicy,
    ask: Option<Box<Ask<'a>>>,
    /// How many members had attributes that this system doesn't have.
    without_attributes: u64,
}

impl fmt::Debug for Restorer<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Restorer")
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}

impl<'a> Restorer<'a> {
    /// Restore below `root`, which is created if it isn't there.
    pub fn new(root: &Path, policy: RestorePolicy) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        let mut extractor = Extractor::with_policy(
            root,
            ExtractPolicy {
                existing: if policy.conflicts == OnConflict::Fail {
                    Existing::KeepOld
                } else {
                    Existing::Replace
                },
                gnu: false,
                absolute_names: false,
                recursive_unlink: false,
                keep_directory_symlink: false,
                delay_directories: true,
                top_level: None,
                backup: None,
                umask: None,
                preserve_permissions: policy.permissions != Permissions::Usual,
                special_permissions: policy.permissions == Permissions::Special,
                restore_times: policy.times,
                report_timestamp: None,
                report_xattr_write: false,
                strip: 0,
            },
        )?;
        extractor.allow_links_out(policy.links_out);
        let mut restorer = Self {
            extractor,
            resolver: None,
            policy,
            ask: None,
            without_attributes: 0,
        };
        match policy.conflicts {
            OnConflict::Fail | OnConflict::Replace => {}
            OnConflict::Backup => restorer.extractor.keep_backups(true),
            conflicts => {
                let rules = names::NameRules::for_directory(root);
                restorer.resolver = Some(Resolver::new(conflicts, None, rules, 1));
            }
        }
        Ok(restorer)
    }

    /// Ask `ask` about conflicts, for [`OnConflict::Ask`].
    #[must_use]
    pub fn ask(mut self, ask: impl FnMut(&Conflict) -> Result<Answer> + Send + 'a) -> Self {
        self.ask = Some(Box::new(ask));
        self
    }

    /// Restore a member as `path` below the folder, with the contents from `data`. It has to end after
    /// `meta.size` bytes, with zeros for holes. For anything but a file it isn't read.
    ///
    /// A hard link leads to what was restored with the path in its `kind`, before or after it.
    pub fn restore(
        &mut self,
        meta: &MemberMeta,
        path: impl AsRef<Path>,
        data: &mut dyn Read,
    ) -> Result<RestoreOutcome> {
        let path = path.as_ref();
        self.member(meta, path, data)
            .map_err(|error| error.at_member(path))
    }

    /// Make `path` another name of what was restored as `existing`, before or after this. The time and
    /// the rest are those of that file.
    pub fn link(
        &mut self,
        path: impl AsRef<Path>,
        existing: impl Into<PathBuf>,
    ) -> Result<RestoreOutcome> {
        let meta = MemberMeta::new(path.as_ref(), MemberKind::Hardlink(existing.into()));
        self.restore(&meta, path, &mut io::empty())
    }

    /// Give folders their times and permissions, and make the links that waited for their file. Returns
    /// what the policy asked for and the system didn't allow. Without this call the folders are left as
    /// they are.
    pub fn finish(mut self) -> Result<Vec<Limitation>> {
        self.extractor.complete()?;
        let (owner, special_permissions) = self.extractor.without_owner();
        Ok(LeftOut {
            owner,
            special_permissions,
            attributes: self.without_attributes + self.extractor.without_attributes(),
        }
        .limitations())
    }

    fn member(
        &mut self,
        meta: &MemberMeta,
        path: &Path,
        data: &mut dyn Read,
    ) -> Result<RestoreOutcome> {
        #[cfg(unix)]
        let node = |kind, (major, minor)| Some((kind, libc::makedev(major as _, minor as _)));
        #[cfg(unix)]
        let (kind, node) = match &meta.kind {
            MemberKind::File => (Kind::File, None),
            MemberKind::Directory => (Kind::Directory, None),
            MemberKind::Symlink(target) => (Kind::Symlink(target.clone()), None),
            MemberKind::Hardlink(target) => (Kind::Hardlink(target.clone()), None),
            MemberKind::Fifo => (Kind::File, node(libc::S_IFIFO, (0, 0))),
            MemberKind::CharacterDevice { major, minor } => {
                (Kind::File, node(libc::S_IFCHR, (*major, *minor)))
            }
            MemberKind::BlockDevice { major, minor } => {
                (Kind::File, node(libc::S_IFBLK, (*major, *minor)))
            }
        };
        #[cfg(windows)]
        let kind = match &meta.kind {
            MemberKind::File => Kind::File,
            MemberKind::Directory => Kind::Directory,
            MemberKind::Symlink(target) => Kind::Symlink(target.clone()),
            MemberKind::Hardlink(target) => Kind::Hardlink(target.clone()),
            MemberKind::Fifo
            | MemberKind::CharacterDevice { .. }
            | MemberKind::BlockDevice { .. } => {
                return Err(Error::new(
                    crate::ErrorKind::UnsupportedFormat,
                    "Windows cannot restore POSIX special files",
                ));
            }
        };
        #[cfg(unix)]
        let special_node = node.is_some();
        #[cfg(windows)]
        let special_node = false;
        let is_file = meta.kind == MemberKind::File;
        let size = if is_file { meta.size } else { 0 };
        let mut entry = Entry {
            path: path.to_owned(),
            kind,
            size,
            mode: meta.mode,
            mtime: meta
                .modified
                .map(|time| FileTime::from_unix_time(time.seconds, time.nanos)),
        };
        if entry.path.as_os_str().is_empty() {
            return Err(Error::invalid_request("a member needs a path"));
        }
        let mut data = Contents {
            data,
            size,
            ranges: meta.data.as_deref().filter(|_| is_file),
        };
        data.check()?;
        let mut data = Replay::new(&mut data);

        if let Some(resolver) = &mut self.resolver {
            let mut options = ExtractOptions::default();
            let mut ask;
            if let Some(asked) = &mut self.ask {
                ask = move |conflict: &Conflict, _: &mut dyn FnMut() -> Result<_>| asked(conflict);
                options.prompt = Some(&mut ask);
            }
            match resolver.place(
                &mut self.extractor,
                0,
                &entry,
                &mut data,
                Some(&mut options),
            )? {
                Placement::Write => {}
                Placement::Rewrite { entry: placed, .. } => entry = placed,
                Placement::Skip(_) | Placement::Unchanged => {
                    return Ok(RestoreOutcome::Kept {
                        path: resolver.renamed(entry.path),
                    });
                }
            }
            if self.policy.conflicts == OnConflict::Ask {
                self.extractor.keep_backups(resolver.back_up);
            }
        }

        let stored = Pax::from_fields(meta.attributes());
        let has_link = matches!(entry.kind, Kind::Hardlink(_));
        let mut restore = if special_node || has_link || self.policy.keep == Keep::None {
            Default::default()
        } else {
            let attributes = self.policy.keep.attributes();
            let (restore, missed) = attributes.restore_stored(&entry.kind, stored)?;
            self.without_attributes += u64::from(missed);
            restore
        };
        restore.lenient = true;
        #[cfg(target_os = "macos")]
        if self.policy.times && self.policy.keep == Keep::All && node.is_none() && !has_link {
            restore.created = meta.created.map(file_time);
        }
        #[cfg(unix)]
        {
            restore.node = node;
        }
        #[cfg(target_os = "linux")]
        if self.policy.keep == Keep::All && node.is_none() && !has_link {
            restore.selinux = meta
                .selinux
                .as_deref()
                .map(crate::entry::selinux::terminated);
        }
        if self.policy.owner != Owner::Current && !has_link {
            restore.owner = Some(metadata::local_owner(
                (meta.uid, meta.user.as_deref()),
                (meta.gid, meta.group.as_deref()),
                self.policy.owner == Owner::Numbers,
            )?);
        }
        let outcome = self.extractor.restore_entry(&entry, &mut data, restore)?;
        if let Some(resolver) = &mut self.resolver
            && matches!(entry.kind, Kind::Directory)
        {
            resolver.record_directory(&entry.path, 0);
        }
        Ok(RestoreOutcome::Restored {
            path: entry.path,
            backup: outcome.backed_up.map(|(_, backup)| backup),
        })
    }
}

/// The contents of a member, of which `ranges` aren't holes.
struct Contents<'a> {
    data: &'a mut dyn Read,
    size: u64,
    ranges: Option<&'a [Range<u64>]>,
}

impl Contents<'_> {
    fn check(&self) -> Result<()> {
        let mut end = 0;
        for range in self.ranges.into_iter().flatten() {
            if range.start < end || range.end < range.start || range.end > self.size {
                return Err(Error::invalid_request(
                    "the ranges of data are not in order, or go past the end",
                ));
            }
            end = range.end;
        }
        Ok(())
    }

    /// Pass over zeros that a hole stands for.
    fn hole(&mut self, len: u64, output: &mut FileOutput<'_>) -> io::Result<()> {
        let mut buffer = [0; 64 * 1024];
        let mut left = len;
        while left > 0 {
            crate::check_interrupt()?;
            let part = &mut buffer[..left.min(64 * 1024) as usize];
            self.data.read_exact(part)?;
            if part.iter().any(|&byte| byte != 0) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "there is data where the member should have a hole",
                ));
            }
            left -= part.len() as u64;
        }
        output.hole(len)
    }
}

impl Read for Contents<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.data.read(buffer)
    }
}

impl EntryContent for Contents<'_> {
    fn write_to(&mut self, output: &mut FileOutput<'_>) -> io::Result<u64> {
        let Some(ranges) = self.ranges else {
            return crate::copy(&mut *self.data, output);
        };
        let mut at = 0;
        for range in ranges {
            self.hole(range.start - at, output)?;
            let len = range.end - range.start;
            if crate::copy(&mut (&mut *self.data).take(len), output)? != len {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            at = range.end;
        }
        self.hole(self.size - at, output)?;
        output.set_len(self.size)?;
        // More than that doesn't fit, and is an error.
        Ok(self.size + crate::copy(&mut *self.data, output)?)
    }
}

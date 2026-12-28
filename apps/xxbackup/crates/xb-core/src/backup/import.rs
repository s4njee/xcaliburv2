//! Make a snapshot of what is in a tar (FMT-8), which is read once from start
//! to end. xc reads the members.
//!
//! A tar can name a file twice, link to a name that came long before and
//! leave out directories. Hard links therefore wait as entries without
//! content, and `arrange` sorts all of it out when the tar has ended.

use super::stream::{Blocks, made_up};
use super::*;
use std::collections::BTreeSet;
use std::io::{Read, Seek, SeekFrom};
use xc_core::stream::meta::{MemberKind, MemberMeta};
use xc_core::stream::tar::MemberReader;

const BLOCK: usize = 512;

/// `spec` says what the snapshot is called. Of its sources only the names are
/// used. A tar that ends too early gives no snapshot.
pub fn import_tar<S: Store + Sync>(
    repo: &Repository<S>,
    spec: &BackupSpec,
    input: Box<dyn Read + Send>,
    index: &mut dyn DedupIndex,
    reporter: &mut dyn Reporter,
    check: &mut dyn FnMut() -> job::Result<()>,
) -> job::Result<Report> {
    let work = Work::fed(Box::new(|run, reporter| run.import(input, reporter)))?;
    carry_out(repo, spec, work, None, index, reporter, check)
}

/// How far back a reader of tar headers may go. xc buffers less than this.
const KEPT: usize = 1 << 20;

/// Lets a stream be read as a file, as long as it goes forward except for a
/// little.
struct Window<R> {
    input: R,
    /// The last bytes that were read, which end at `end`.
    kept: Vec<u8>,
    end: u64,
    at: u64,
}

impl<R: Read> Window<R> {
    fn new(input: R) -> Self {
        Self {
            input,
            kept: Vec::new(),
            end: 0,
            at: 0,
        }
    }
}

impl<R: Read> Read for Window<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let back = usize::try_from(self.end - self.at).map_err(io::Error::other)?;
        if back > 0 {
            let kept = &self.kept[self.kept.len() - back..];
            let n = kept.len().min(buffer.len());
            buffer[..n].copy_from_slice(&kept[..n]);
            self.at += n as u64;
            return Ok(n);
        }
        let n = self.input.read(buffer)?;
        self.kept.extend_from_slice(&buffer[..n]);
        if self.kept.len() > 2 * KEPT {
            self.kept.drain(..self.kept.len() - KEPT);
        }
        self.end += n as u64;
        self.at = self.end;
        Ok(n)
    }
}

impl<R: Read> Seek for Window<R> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let to = match to {
            SeekFrom::Start(to) => Some(to),
            SeekFrom::Current(by) => self.at.checked_add_signed(by),
            SeekFrom::End(_) => None,
        };
        let to = to
            .filter(|to| self.end.saturating_sub(*to) <= self.kept.len() as u64)
            .ok_or_else(|| io::Error::other("a stream cannot go back this far"))?;
        self.at = to.min(self.end);
        if to > self.end {
            let skip = to - self.end;
            let mut skipped = self.by_ref().take(skip);
            io::copy(&mut skipped, &mut io::sink())?;
        }
        if self.at < to {
            return Err(too_short());
        }
        Ok(to)
    }
}

fn too_short() -> io::Error {
    io::Error::new(
        io::ErrorKind::UnexpectedEof,
        "the tar ends too early, so there is no snapshot",
    )
}

/// The place in the snapshot: empty for the root, `None` if there is none.
fn place(path: &Path) -> Option<PathBuf> {
    let mut place = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(name) => place.push(name),
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir | Component::Prefix(_) => return None,
        }
    }
    Some(place)
}

/// With `under` in the place of the first directory.
fn moved(under: Option<&Path>, tree: PathBuf) -> PathBuf {
    let Some(under) = under else { return tree };
    let mut rest = tree.components();
    rest.next();
    match rest.as_path() {
        rest if rest.as_os_str().is_empty() => under.to_owned(),
        rest => under.join(rest),
    }
}

fn metadata(member: MemberMeta) -> Result<Metadata, String> {
    let kind = match member.kind {
        MemberKind::File => Kind::File,
        MemberKind::Directory => Kind::Directory,
        MemberKind::Symlink(target) => Kind::Symlink(target),
        MemberKind::Hardlink(target) => {
            Kind::Hardlink(place(&target).ok_or("it links to something outside of the tar")?)
        }
        MemberKind::Fifo => Kind::Fifo,
        MemberKind::CharacterDevice { major, minor } => Kind::Char { major, minor },
        MemberKind::BlockDevice { major, minor } => Kind::Block { major, minor },
    };
    let id = |id: u64| u32::try_from(id).map_err(|_| "the number of its owner is too large");
    let name = |name: Option<Vec<u8>>| {
        let name = name.filter(|name| !name.is_empty() && !name.contains(&0));
        name.map(OsString::from_vec)
    };
    let acl = |acl: Option<Vec<u8>>| {
        let text = acl.map(String::from_utf8).transpose();
        let text = text.map_err(|_| "its ACL is not text")?;
        Ok::<_, &str>(text.filter(|text| !text.is_empty()))
    };
    let mut xattrs: std::collections::BTreeMap<_, _> = member
        .xattrs
        .into_iter()
        .map(|(name, value)| (OsString::from_vec(name), value))
        .collect();
    if let Some(label) = member.selinux {
        xattrs.insert(crate::attributes::SELINUX.into(), label);
    }
    let mtime_ns = member.modified.map_or(0, |time| {
        time.seconds
            .saturating_mul(1_000_000_000)
            .saturating_add(time.nanos.into())
    });
    let sparse = member
        .data
        .filter(|_| kind == Kind::File)
        .map(|data| Sparse {
            logical_size: member.size,
            extents: data.into_iter().filter(|range| !range.is_empty()).collect(),
        });
    Ok(Metadata {
        mode: member.mode & 0o7777,
        uid: id(member.uid)?,
        gid: id(member.gid)?,
        uname: name(member.user),
        gname: name(member.group),
        mtime_ns,
        xattrs,
        acl_access: acl(member.acl)?,
        acl_default: acl(member.default_acl)?.filter(|_| kind == Kind::Directory),
        sparse,
        kind,
    })
}

impl<S: Store> Run<'_, S> {
    fn import(
        &mut self,
        input: Box<dyn Read + Send>,
        reporter: &mut dyn Reporter,
    ) -> job::Result<()> {
        self.import_from(None, input, reporter)
    }

    /// The tar has one directory with all of its members, whose place `tree`
    /// is.
    pub(super) fn import_under(
        &mut self,
        tree: &Path,
        input: Box<dyn Read + Send>,
        reporter: &mut dyn Reporter,
    ) -> job::Result<()> {
        self.import_from(Some(tree), input, reporter)
    }

    fn import_from(
        &mut self,
        under: Option<&Path>,
        input: Box<dyn Read + Send>,
        reporter: &mut dyn Reporter,
    ) -> job::Result<()> {
        self.loose = true;
        let reporter = RefCell::new(reporter);
        let mut tar = Window::new(Blocks::new(input, &reporter)?);
        let result = self.members(under, &mut tar, &reporter);
        // Not as the error of a read that it comes with.
        reporter.borrow().cancelled()?;
        result
    }

    fn members<R: Read>(
        &mut self,
        under: Option<&Path>,
        tar: &mut Window<R>,
        reporter: &RefCell<&mut dyn Reporter>,
    ) -> job::Result<()> {
        let mut offset = 0;
        let mut directories = HashSet::new();
        // Those that something is in.
        let mut needed = BTreeSet::new();
        let mut id = self.counters.entries;
        while let Some((member, mut content)) = MemberReader::next(&mut *tar, offset)? {
            reporter.borrow().cancelled()?;
            offset = content.end();
            let shown = member.path.clone();
            let tree = place(&member.path).map(|tree| moved(under, tree));
            // The root of a snapshot has no entry.
            if tree
                .as_ref()
                .is_some_and(|tree| tree.as_os_str().is_empty())
            {
                continue;
            }
            reporter.borrow_mut().report(Event::EntryStarted {
                id,
                path: shown.clone().into(),
                size: (member.kind == MemberKind::File).then_some(member.size),
            })?;
            let found = tree
                .ok_or_else(|| "its path leads out of the tar".to_owned())
                .and_then(|tree| {
                    let mut meta = metadata(member)?;
                    if let Kind::Hardlink(target) = &mut meta.kind {
                        *target = moved(under, std::mem::take(target));
                    }
                    Ok((tree, meta))
                });
            let failed = found.is_err();
            match found {
                Ok((tree, meta)) => {
                    let above = tree.ancestors().skip(1);
                    for above in above.take_while(|above| !above.as_os_str().is_empty()) {
                        if needed.contains(above) {
                            break;
                        }
                        needed.insert(above.to_owned());
                    }
                    if meta.kind == Kind::Directory {
                        directories.insert(tree.clone());
                    }
                    self.member(tree, meta, &mut content, reporter)?;
                }
                Err(error) => {
                    self.failed(shown, error, &mut **reporter.borrow_mut())?;
                }
            }
            reporter.borrow_mut().report(Event::EntryFinished {
                id,
                outcome: if failed {
                    EntryOutcome::Failed
                } else {
                    EntryOutcome::Done
                },
                entries_done: id + 1,
            })?;
            id += 1;
        }
        // A writer that broke off between two members leaves no other sign.
        tar.seek(SeekFrom::Start(offset))?;
        let mut mark = [1; BLOCK];
        tar.read_exact(&mut mark)
            .map_err(|error| match error.kind() {
                io::ErrorKind::UnexpectedEof => too_short(),
                _ => error,
            })?;
        if mark.iter().any(|&byte| byte != 0) {
            return Err(Error::corrupt("the tar has no end"));
        }
        // Who writes it may be waiting for that.
        io::copy(tar, &mut io::sink())?;
        for tree in needed {
            if !directories.contains(&tree) && !self.made.contains(&tree) {
                let node = made_up(&tree, ScanKind::Directory, 0o755);
                self.special(&node, Kind::Directory, Metadata::default())?;
                self.counters.entries += 1;
            }
        }
        Ok(())
    }

    fn failed(
        &mut self,
        path: PathBuf,
        error: String,
        reporter: &mut dyn Reporter,
    ) -> job::Result<()> {
        let warning = Warning::Unreadable { path, error };
        reporter.report(event(&warning))?;
        self.warnings.push(warning);
        Ok(())
    }

    fn member(
        &mut self,
        tree: PathBuf,
        meta: Metadata,
        content: &mut dyn Read,
        reporter: &RefCell<&mut dyn Reporter>,
    ) -> job::Result<()> {
        self.counters.entries += 1;
        let entry = match &meta.kind {
            Kind::File => {
                let (len, b3, loc) = self.content_of(content, &tree, &meta, &[], reporter)?;
                self.counters.files += 1;
                self.counters.read_files += 1;
                self.counters.read_bytes += len;
                Some(Entry::new(tree, meta, len, b3, loc, None))
            }
            Kind::Hardlink(_) => {
                self.counters.files += 1;
                let loc = Location::Whole {
                    part: String::new(),
                    member: ByteName(tree.clone()),
                };
                Some(Entry::new(tree, meta, 0, String::new(), loc, None))
            }
            _ => self.contentless(&tree, meta)?,
        };
        match entry {
            Some(entry) => Ok(self.wait(entry, None)?),
            None => Ok(()),
        }
    }

    /// Bring the entries of an import into the form of a snapshot: the last
    /// of each name, and hard links with what they link to.
    pub(super) fn arrange(&mut self, reporter: &mut dyn Reporter) -> job::Result<()> {
        if !self.loose {
            return Ok(());
        }
        let entries = std::mem::take(&mut self.entries).finish()?;
        let mut links = HashMap::new();
        let mut twice = HashSet::new();
        for (entry, again) in last(entries.iter()?) {
            let entry = entry?;
            if again {
                twice.insert(entry.path.0.clone());
            }
            if entry.kind == EntryType::Hardlink {
                let target = entry.target.map(|target| target.0).unwrap_or_default();
                links.insert(entry.path.0, target);
            }
        }
        // A link can lead to another one.
        let mut firsts = HashMap::new();
        for path in links.keys() {
            let mut first = path;
            let mut steps = 0;
            while let Some(target) = links.get(first)
                && steps <= links.len()
            {
                first = target;
                steps += 1;
            }
            if twice.contains(first) {
                return Err(Error::invalid_request(format!(
                    "{} links to {}, which the tar has more than once",
                    path.display(),
                    first.display()
                )));
            }
            firsts.insert(path, first);
        }
        let mut targets: HashMap<&Path, Option<Entry>> = firsts
            .values()
            .map(|first| (first.as_path(), None))
            .collect();
        for (entry, _) in last(entries.iter()?) {
            let mut entry = entry?;
            if entry.kind != EntryType::Hardlink
                && let Some(target) = targets.get_mut(entry.path.0.as_path())
            {
                if entry.is_regular() {
                    entry.group = Some(self.group);
                }
                *target = Some(entry);
                self.group += 1;
            }
        }
        for (entry, _) in last(entries.iter()?) {
            let mut entry = entry?;
            let path = &entry.path.0;
            if entry.kind != EntryType::Hardlink {
                if let Some(Some(target)) = targets.get(path.as_path()) {
                    entry = target.clone();
                }
                self.entries.push(&entry)?;
                continue;
            }
            let target = targets.get(firsts[path].as_path());
            let target = target.and_then(Option::as_ref);
            let Some(target) = target.filter(|target| target.kind != EntryType::Dir) else {
                self.failed(
                    path.clone(),
                    format!(
                        "it links to {}, which the tar does not have",
                        links[path].display()
                    ),
                    reporter,
                )?;
                continue;
            };
            let mut link = target.clone();
            link.path = entry.path;
            if target.is_regular() {
                link.kind = EntryType::Hardlink;
                link.target = Some(target.path.clone());
            }
            self.entries.push(&link)?;
        }
        Ok(())
    }
}

/// The last entry of each path, and whether there were more.
fn last(
    entries: impl Iterator<Item = io::Result<Entry>>,
) -> impl Iterator<Item = (io::Result<Entry>, bool)> {
    let mut entries = entries.peekable();
    std::iter::from_fn(move || {
        let mut entry = match entries.next()? {
            Ok(entry) => entry,
            Err(error) => return Some((Err(error), false)),
        };
        let mut again = false;
        while let Some(Ok(next)) =
            entries.next_if(|next| next.as_ref().is_ok_and(|next| next.path == entry.path))
        {
            entry = next;
            again = true;
        }
        Some((Ok(entry), again))
    })
}

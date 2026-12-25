//! Standalone snapshots (FMT-8). Everything is stored again, whole and at its
//! own path, so that `tar -x` of each part in turn gives the tree.
//!
//! A file and its other names go into one part, because tar can only link to
//! what is there. Directories come last and the deepest first: nothing is put
//! into a directory any more after tar has set its time and mode.

use super::*;
use std::io::Read;
use xb_format::Record;

#[derive(Default)]
pub(super) struct Fresh {
    /// The other names of each file with several.
    links: HashMap<FileId, Vec<PathBuf>>,
    /// Directories without their place, the deepest first.
    directories: Sorter,
}

impl Fresh {
    pub fn new(nodes: &Nodes) -> io::Result<Self> {
        let mut links: HashMap<FileId, Vec<PathBuf>> = HashMap::new();
        if !nodes.names.is_empty() {
            for node in unique(nodes.rows.iter()?) {
                let node = node?;
                let id = file_id(&node.scan);
                if node.scan.kind == ScanKind::File
                    && node.scan.links > 1
                    && nodes.names.contains_key(&id)
                {
                    links.entry(id).or_default().push(node.tree);
                }
            }
            for names in links.values_mut() {
                names.remove(0);
            }
        }
        Ok(Self {
            links,
            directories: Sorter::new(),
        })
    }
}

/// Sorts what is in a directory before the directory.
fn deepest_first(path: &Path) -> Vec<u8> {
    let path = path.as_os_str().as_bytes();
    path.iter().map(|byte| !byte).chain([0xff]).collect()
}

/// Notes whether an error came from here.
struct Source<R> {
    input: R,
    failed: bool,
}

impl<R: Read> Read for Source<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let result = self.input.read(buffer);
        self.failed |= result
            .as_ref()
            .is_err_and(|error| error.kind() != io::ErrorKind::Interrupted);
        result
    }
}

/// A file as it was stored, which may be newer than its hash.
pub(super) struct Stored {
    pub b3: String,
    pub length: u64,
    pub loc: Location,
}

impl<S: Store> Run<'_, S> {
    pub(super) fn links(&self, scan: &scan::Entry) -> Vec<PathBuf> {
        let links = self.fresh.as_ref().and_then(|fresh| {
            // Without this an inode number of another device could count.
            (scan.links > 1).then(|| fresh.links.get(&file_id(scan)))?
        });
        links.cloned().unwrap_or_default()
    }

    pub(super) fn append_fresh(
        &mut self,
        tree: &Path,
        kind: EntryType,
        device: Option<(u32, u32)>,
        meta: Metadata,
        data: impl Read,
        links: &[PathBuf],
    ) -> io::Result<(Location, Record)> {
        if tree.starts_with(".xxb") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a standalone snapshot cannot have .xxb at the top, which its parts use",
            ));
        }
        let writer = self.writer.as_mut().expect("a dry run stores nothing");
        let record = writer.append_linked(tree, meta, data, links)?;
        self.drain()?;
        self.counters.new_bytes += record.length;
        // Later backups that are not standalone can use it.
        let key = MemberKey {
            kind,
            device,
            id: record.id.clone(),
        };
        let span = Span {
            offset: record.data_offset,
            length: record.length,
        };
        self.current
            .whole
            .insert(key, (record.member.clone(), span));
        let loc = Location::Whole {
            part: self.current.name(),
            member: ByteName(record.member.clone()),
        };
        Ok((loc, record))
    }

    pub(super) fn postpone(&mut self, tree: &Path, meta: Metadata, b3: String) -> io::Result<()> {
        let loc = Location::Whole {
            part: String::new(),
            member: ByteName(tree.to_owned()),
        };
        let entry = Entry::new(tree.to_owned(), meta, 0, b3, loc, None);
        let fresh = self.fresh.as_mut().expect("only a standalone one waits");
        fresh
            .directories
            .push(&deepest_first(tree), &serde_json::to_vec(&entry)?)
    }

    /// Store the directories that had to wait.
    pub(super) fn directories(&mut self) -> io::Result<()> {
        let Some(fresh) = &mut self.fresh else {
            return Ok(());
        };
        let waiting = std::mem::take(&mut fresh.directories).finish()?;
        for row in waiting.iter()? {
            let mut entry: Entry = serde_json::from_slice(&row?.1)?;
            let (tree, meta) = (entry.path.0.clone(), entry.metadata()?);
            entry.loc = self
                .append_fresh(&tree, EntryType::Dir, None, meta, io::empty(), &[])?
                .0;
            self.wait(entry, None)?;
        }
        Ok(())
    }

    /// Store a file that is too large for the memory, by reading it again.
    /// `None` means that it could not be read.
    pub(super) fn large(
        &mut self,
        node: &Node,
        content: Content,
        meta: &mut Metadata,
        b3: &str,
        len: u64,
        links: &[PathBuf],
    ) -> io::Result<Option<Stored>> {
        let path = &node.scan.path;
        loop {
            let mut failed = None;
            match open_for_backup(&self.reader.places.real(path), content.special) {
                Ok(file) => {
                    let mut source = Source {
                        input: file.take(len),
                        failed: false,
                    };
                    let kind = EntryType::File;
                    match self.append_fresh(
                        &node.tree,
                        kind,
                        None,
                        meta.clone(),
                        &mut source,
                        links,
                    ) {
                        Ok((loc, record)) => {
                            // With holes the member has fewer bytes than the file.
                            let length = if meta.sparse.is_some() {
                                len
                            } else {
                                record.length
                            };
                            debug_assert!(record.b3 != b3 || length == len);
                            return Ok(Some(Stored {
                                b3: record.b3,
                                length,
                                loc,
                            }));
                        }
                        // It changed, and the holes are not where they were.
                        Err(error)
                            if !source.failed
                                && meta.sparse.is_some()
                                && matches!(
                                    error.kind(),
                                    io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
                                ) =>
                        {
                            meta.sparse = None;
                        }
                        Err(error) if source.failed => failed = Some(error),
                        Err(error) => return Err(error),
                    }
                }
                Err(error) => failed = Some(error),
            }
            if let Some(error) = failed {
                self.warnings.push(Warning::Unreadable {
                    path: path.clone(),
                    error: error.to_string(),
                });
                return Ok(None);
            }
        }
    }

    /// Add a file from a feed with its other names, of which the entry does
    /// not know yet.
    pub(super) fn wait_linked(&mut self, mut entry: Entry, links: &[PathBuf]) -> io::Result<()> {
        if links.is_empty() {
            return self.wait(entry, None);
        }
        entry.group = Some(self.group);
        self.group += 1;
        self.wait(entry.clone(), None)?;
        let target = std::mem::replace(&mut entry.path, ByteName(PathBuf::new()));
        entry.kind = EntryType::Hardlink;
        entry.target = Some(target);
        for link in links {
            entry.path = ByteName(link.clone());
            self.wait(entry.clone(), None)?;
        }
        Ok(())
    }
}

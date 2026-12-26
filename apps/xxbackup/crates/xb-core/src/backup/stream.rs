//! Back up what a stream gives as one file (BAK-8). Its length is not known,
//! so it goes into chunks as it comes and never to a temporary file as a whole.

use super::*;
use crate::process::Ending;
use std::io::Read;

/// Bytes that the reading thread takes at once, and how many such blocks wait.
const BLOCK: usize = 1 << 20;
const BLOCKS: usize = 16;

pub struct Stream {
    /// The place in the snapshot: relative, and only names.
    pub name: PathBuf,
    pub input: Box<dyn Read + Send>,
    /// Called after the last byte, with a check for cancellation. An error
    /// prevents the snapshot.
    pub end: Box<Ending>,
}

/// An input and what to call after its last byte.
pub(crate) type Feeding = (Box<dyn Read + Send>, Box<Ending>);
/// Starts an input, with a check for cancellation.
type Open = dyn FnOnce(&dyn Fn() -> job::Result<()>) -> job::Result<Feeding>;

/// Something that an application gives. Nothing of it runs before its turn.
pub(crate) struct Piece {
    /// The place in the snapshot: relative, and only names.
    tree: PathBuf,
    /// A tar with one directory in it, which goes to that place.
    tar: bool,
    open: Box<Open>,
}

impl Piece {
    pub fn file(tree: PathBuf, open: Box<Open>) -> Self {
        let tar = false;
        Self { tree, tar, open }
    }

    pub fn tar(tree: PathBuf, open: Box<Open>) -> Self {
        let tar = true;
        Self { tree, tar, open }
    }

    pub fn tree(&self) -> &Path {
        &self.tree
    }
}

pub(super) type Shared<'a> = RefCell<&'a mut dyn Reporter>;

/// Reads on another thread, so that a job can be cancelled while nothing comes.
pub(super) struct Blocks<'a, 'r> {
    blocks: mpsc::Receiver<io::Result<Vec<u8>>>,
    current: Cursor<Vec<u8>>,
    reporter: &'a Shared<'r>,
}

impl<'a, 'r> Blocks<'a, 'r> {
    pub fn new(mut input: Box<dyn Read + Send>, reporter: &'a Shared<'r>) -> io::Result<Self> {
        let (sender, blocks) = mpsc::sync_channel(BLOCKS);
        // Nobody waits for it: it can hang in a read for as long as it wants.
        thread::Builder::new().name("input".into()).spawn(move || {
            loop {
                let mut block = Vec::with_capacity(BLOCK);
                let read = (&mut input).take(BLOCK as u64).read_to_end(&mut block);
                let last = read.is_err() || block.is_empty();
                if sender.send(read.map(|_| block)).is_err() || last {
                    break;
                }
            }
        })?;
        Ok(Self {
            blocks,
            current: Cursor::default(),
            reporter,
        })
    }
}

impl Read for Blocks<'_, '_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            let n = self.current.read(buffer)?;
            if n > 0 || buffer.is_empty() {
                return Ok(n);
            }
            self.reporter
                .borrow()
                .cancelled()
                .map_err(io::Error::other)?;
            match self.blocks.recv_timeout(TICK) {
                Ok(block) => self.current = Cursor::new(block?),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(0),
            }
            if self.current.get_ref().is_empty() {
                return Ok(0);
            }
        }
    }
}

/// Counts what is read for a member of any size, and says so.
struct Counted<'a, 'r, R> {
    input: R,
    len: u64,
    before: u64,
    stored: u64,
    last: Instant,
    reporter: &'a Shared<'r>,
}

impl<R: Read> Read for Counted<'_, '_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let n = self.input.read(buffer)?;
        self.len += n as u64;
        if self.last.elapsed() >= TICK {
            self.last = Instant::now();
            let mut reporter = self.reporter.borrow_mut();
            let bytes = Event::Bytes {
                input: self.before + self.len,
                output: self.stored,
            };
            let report = reporter.cancelled().and_then(|()| reporter.report(bytes));
            report.map_err(io::Error::other)?;
        }
        Ok(n)
    }
}

/// An entry as a scan would give it.
pub(super) fn made_up(tree: &Path, kind: ScanKind, mode: u32) -> Node {
    let now = now();
    Node {
        tree: tree.to_owned(),
        scan: scan::Entry {
            path: Path::new("/").join(tree),
            kind,
            stamp: Stamp {
                device: 0,
                inode: 0,
                size: 0,
                mtime: now,
                ctime: now,
            },
            mode,
            uid: rustix::process::geteuid().as_raw(),
            gid: rustix::process::getegid().as_raw(),
            links: 1,
            allocated: 0,
        },
    }
}

impl<S: Store> Run<'_, S> {
    pub(super) fn pieces(
        &mut self,
        pieces: Vec<Piece>,
        reporter: &mut dyn Reporter,
    ) -> job::Result<()> {
        for piece in pieces {
            let (input, end) = (piece.open)(&|| reporter.cancelled())?;
            if piece.tar {
                self.above(&piece.tree)?;
                let done = self.import_under(&piece.tree, input, reporter);
                // A command that failed says why there is no more.
                if done
                    .as_ref()
                    .is_err_and(|error| *error.kind() != ErrorKind::Truncated)
                {
                    return done;
                }
                end(&|| reporter.cancelled())?;
                done?;
            } else {
                let name = piece.tree;
                self.stream(Stream { name, input, end }, reporter)?;
            }
        }
        Ok(())
    }

    /// The directories that lead to a place, unless they are there.
    fn above(&mut self, tree: &Path) -> job::Result<()> {
        let mut above: Vec<_> = tree.ancestors().skip(1).collect();
        above.pop();
        for tree in above.into_iter().rev() {
            if !self.made.insert(tree.to_owned()) {
                continue;
            }
            let node = made_up(tree, ScanKind::Directory, 0o700);
            self.special(&node, Kind::Directory, Metadata::default())?;
            self.counters.entries += 1;
        }
        Ok(())
    }

    pub(super) fn stream(
        &mut self,
        stream: Stream,
        reporter: &mut dyn Reporter,
    ) -> job::Result<()> {
        self.above(&stream.name)?;
        let id = self.counters.entries;
        // The input can be a database, so it is for its owner only.
        let node = made_up(&stream.name, ScanKind::File, 0o600);
        reporter.report(Event::EntryStarted {
            id,
            path: node.scan.path.clone().into(),
            size: None,
        })?;
        let reporter = RefCell::new(reporter);
        let input = Blocks::new(stream.input, &reporter)?;
        let meta = self.metadata(&node.scan, Kind::File, Metadata::default());
        let result = self.content_of(input, &node.tree, &meta, &[], &reporter);
        // Not as the error of a read that it comes with.
        reporter.borrow().cancelled()?;
        let (len, b3, loc) = result?;
        self.counters.read_files += 1;
        self.counters.read_bytes += len;
        (stream.end)(&|| reporter.borrow().cancelled())?;
        let entry = Entry::new(node.tree.clone(), meta, len, b3, loc, None);
        self.push(&node.scan, entry, None)?;
        self.counters.entries += 1;
        self.counters.files += 1;
        let mut reporter = reporter.borrow_mut();
        self.progress(&mut **reporter)?;
        reporter.report(Event::EntryFinished {
            id,
            outcome: EntryOutcome::Done,
            entries_done: self.counters.entries,
        })
    }

    /// Store the content as for a file: small in one piece, else in chunks,
    /// and for a standalone snapshot always in one piece. Gives its length,
    /// digest and place.
    pub(super) fn content_of(
        &mut self,
        mut input: impl Read,
        tree: &Path,
        meta: &Metadata,
        links: &[PathBuf],
        reporter: &Shared<'_>,
    ) -> job::Result<(u64, String, Location)> {
        if self.fresh.is_some() && self.writer.is_some() {
            let mut counted = Counted {
                input,
                len: 0,
                before: self.counters.logical_bytes,
                stored: self.counters.new_bytes,
                last: Instant::now(),
                reporter,
            };
            let kind = EntryType::File;
            let (loc, record) =
                self.append_fresh(tree, kind, None, meta.clone(), &mut counted, links)?;
            self.counters.logical_bytes += counted.len;
            return Ok((counted.len, record.b3, loc));
        }
        let chunking = self.reader.chunking;
        let mut start = Vec::new();
        (&mut input)
            .take(chunking.threshold)
            .read_to_end(&mut start)?;
        let len = start.len() as u64;
        if len < chunking.threshold {
            let key = MemberKey {
                kind: EntryType::File,
                device: None,
                id: hex(self.repo.id_hasher().update(&start).finalize()),
            };
            let b3 = hex(blake3::hash(&start));
            let loc = self.whole(key, &b3, tree, meta.clone(), &start, links)?;
            self.counters.logical_bytes += len;
            return Ok((len, b3, loc));
        }
        let mut whole = blake3::Hasher::new();
        let mut ids = Vec::new();
        let mut len = 0;
        let mut last = Instant::now();
        let mut pieces = fastcdc::v2020::StreamCDC::new(
            Cursor::new(start).chain(input),
            chunking.min as usize,
            chunking.avg as usize,
            chunking.max as usize,
        );
        loop {
            let mut batch = Vec::new();
            let mut size = 0;
            while size < BATCH {
                let piece = match pieces.next() {
                    None => break,
                    Some(Ok(piece)) => piece.data,
                    Some(Err(fastcdc::v2020::Error::IoError(error))) => return Err(error.into()),
                    Some(Err(error)) => return Err(io::Error::other(error).into()),
                };
                size += piece.len();
                batch.push(piece);
            }
            if batch.is_empty() {
                break;
            }
            let hasher = self.repo.id_hasher();
            let keyed = self.reader.keyed;
            let (hashes, ()) = rayon::join(
                || {
                    let hash = |data: &Vec<u8>| {
                        let id = hasher.clone().update(data).finalize();
                        (id, if keyed { blake3::hash(data) } else { id })
                    };
                    batch.par_iter().map(hash).collect::<Vec<_>>()
                },
                || {
                    for data in &batch {
                        whole.update(data);
                    }
                },
            );
            for (data, (id, b3)) in batch.iter().zip(hashes) {
                let name = hex(id);
                if !self.has_chunk(&name, data.len())? {
                    self.append_chunk(data, &id, &b3)?;
                }
                ids.push(name);
                len += data.len() as u64;
                self.counters.logical_bytes += data.len() as u64;
            }
            if last.elapsed() >= TICK {
                last = Instant::now();
                self.progress(&mut **reporter.borrow_mut())?;
            }
        }
        let loc = Location::Chunks { chunks: ids };
        Ok((len, hex(whole.finalize()), loc))
    }
}

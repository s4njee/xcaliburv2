//! The sender engine: walk the tree, answer NEEDs with DATA, and finish with DATA_END.
//! The walk sends DIR listings; `-j` workers read what each NEED asks for, packing small
//! records into per-worker DATA blocks across NEEDs. The receiver's frames come back here.

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};

use xs_wire::algorithms::ChecksumSuite;
use xs_wire::io_control::IoControl;
use xs_wire::resume::ResumePrefix;
use xs_wire::{Decoder, Encoder, OutputEvent, ProgressAck, Suffixes};

use crate::acls;
use crate::compression::CompressionLink;
use crate::delta::{DeltaSignature, DELTA_THRESHOLD};
use crate::ffi;
use crate::idmap;
use crate::output::Output;
use crate::protocol::{self, bad, decode_err, feature, frame_type, msg_kind, rec, Attrs, Options, T_DIR, T_REG};
use crate::scan::{self, SourceEntry};
use crate::xattr;

use super::msg_code;
use super::outbox::{stopped_writer, FrameOut, FrameTx};
use super::receiver::dir::{attrs_bytes, DirectoryBudget, DirectoryCharge};

/// Where one data stream's DATA frames go: a pipe a transport handed over (`DATA_STREAMS`),
/// or a sealed TCP connection of `--direct`.
pub type DataOut = Box<dyn Write + Send>;

#[derive(Default)]
pub(crate) struct DataOutputs {
    pub writers: Vec<DataOut>,
    pub limit: Option<DataLaneLimit>,
}

/// The active prefix of the transport's data lanes. Changing it only steers
/// future frames. The transport must let already queued frames drain on their lanes.
#[derive(Clone)]
pub struct DataLaneLimit(Arc<AtomicUsize>);

impl Default for DataLaneLimit {
    fn default() -> Self {
        Self(Arc::new(AtomicUsize::new(1)))
    }
}

impl DataLaneLimit {
    pub fn set(&self, count: std::num::NonZeroUsize) {
        self.0.store(count.get(), Ordering::Relaxed);
    }

    pub(super) fn available(&self, supplied: usize) -> usize {
        self.0.load(Ordering::Relaxed).min(supplied)
    }
}

/// Automatic compression skips listings smaller than this (explicit `-z` does not).
const AUTO_LISTING_MIN: usize = 16 << 10;
/// A worker carries a partial DATA block across NEEDs up to this size, then sends it:
/// four workers can pack many one-file directories without a tiny frame each.
const DATA_BATCH: usize = 256 << 10;
/// Room a block has past its target, for record heads and attributes.
const BLOCK_SLACK: usize = 64 << 10;
/// More than a CHUNK's head takes: seven integers of at most ten bytes, and its kind.
const CHUNK_HEAD_MAX: usize = 128;
/// A chunk that shares its block with other records covers a multiple of this much.
const CHUNK_STEP: usize = 128 << 10;
/// What the data streams' queues hold together. Each has a writer of its own, and a queue
/// only has to cover the time its reader takes to come back with more.
const DATA_QUEUES: usize = 24 << 20;
/// But each at least this much: two full blocks.
const DATA_QUEUE_MIN: usize = 2 * (protocol::BLOCK_TARGET + BLOCK_SLACK);
/// Leave work available for a new lane during the trial. On a slower link a
/// full 48 MiB queue can keep the first lane busy for the rest of the file.
const ADAPTIVE_QUEUE_BYTES: usize = 8 << 20;
/// The walk lists no further while the listings sent and not yet finished hold this many
/// entries. A listing is finished once its NEED has come back and every file it asked for
/// has been read, which is when both ends free it: without a bound the walk runs a whole
/// tree ahead of a slow link or disk, and both ends hold every listing at once. With
/// nothing listed, one listing goes out whatever its size.
const WALK_WINDOW: usize = 32 << 10;

struct SentDir {
    dest_entries: Vec<SourceEntry>,
    /// Its path in the transfer, for progress rows.
    rel: Vec<u8>,
    /// Read tasks of its NEED not yet done; the last one finishes the listing.
    reading: AtomicUsize,
    _listing_charge: Option<DirectoryCharge>,
}

/// xattr value streams, shared by the walk and the readers. A value's frames are queued
/// while the lock is held, so stream ids reach the wire in order, each before its first use.
struct SharedStreams(Mutex<xattr::Streams>);

impl SharedStreams {
    fn put(&self, out: &mut Encoder, attrs: &xattr::XattrSet, features: u64, tx: &FrameTx) -> io::Result<()> {
        let mut streams = self.0.lock().unwrap();
        streams.put_xattrs(out, attrs, features);
        for value in streams.drain() {
            // The block that uses this value must follow it, so it goes on the control stream too.
            XATTR_SENT.with(|sent| sent.set(true));
            tx.send_bounded(value.kind, value.payload)?;
        }
        Ok(())
    }
}

/// Part of one NEED, read by one worker: at most 64 files or 8 MiB, as `remote.cpp:1374-1389` splits it.
struct ReadTask {
    id: u32,
    dir: Arc<SentDir>,
    indices: Vec<u32>,
    eligible: Vec<bool>,
    prefixes: HashMap<u32, ResumePrefix>,
    /// `parallel_file_ranges`, decided over the whole NEED.
    ranges: bool,
}

#[derive(Default)]
struct WorkState {
    /// Directories to walk, newest first so the walk goes deep before wide, and how many
    /// are queued or being walked.
    walks: Vec<WalkTask>,
    walking: usize,
    tasks: VecDeque<ReadTask>,
    /// Entries in the listings sent and not yet finished (`WALK_WINDOW`).
    listed: usize,
    /// The peer needs the complete listing before it can prune and start sending NEEDs.
    prune_empty: bool,
    /// Tasks a worker has taken and not finished.
    active: usize,
    needs: u32,
    /// How many listings the walk sent, once it is over.
    dirs: Option<u32>,
    /// DATA_END is queued: no task can come after it.
    ended: bool,
    aborted: bool,
    /// Sending workers, and how many have flushed their partial DATA block.
    workers: usize,
    flushed: usize,
}

impl WorkState {
    /// Whether the walk may send another listing.
    fn walk_open(&self) -> bool {
        self.prune_empty || self.listed < WALK_WINDOW
    }

    /// DATA_END is due once the walk is over, every listing has had its NEED, and every read is done.
    fn data_end_due(&mut self) -> bool {
        if !self.ended && !self.aborted && self.dirs == Some(self.needs) && self.tasks.is_empty() && self.active == 0 {
            self.ended = true;
            return true;
        }
        false
    }
}

/// Where the reader hands a worker the delta signature it asked for.
type SignatureReply = mpsc::Sender<Option<DeltaSignature>>;

/// What the walk, the read workers and the NEED reader share.
struct Sending<'a> {
    tx: FrameTx,
    opts: &'a Options,
    features: u64,
    /// `-z`, or automatic compression with zstd negotiated: the frames this end sends may be
    /// compressed (each receiver decodes a flagged frame whenever zstd was negotiated).
    compress: bool,
    link: &'a CompressionLink,
    suffixes: Suffixes,
    resume: bool,
    delta: bool,
    streams: SharedStreams,
    dirs: Mutex<Vec<Option<Arc<SentDir>>>>,
    /// `--remove-source-files`: listings kept past their NEED, for the receiver's REMOVEs.
    removable: Mutex<HashMap<u32, Arc<SentDir>>>,
    prune_budget: Option<Arc<DirectoryBudget>>,
    work: Mutex<WorkState>,
    work_changed: Condvar,
    /// Workers waiting for a delta signature, by (directory, index).
    replies: Mutex<HashMap<(u32, u32), SignatureReply>>,
    failed: Mutex<bool>,
    /// A send that failed only because the writer thread had stopped: the receiver went
    /// away, usually after a fatal message of its own that says why. Said only if none came.
    held: Mutex<Option<String>>,
    control: Arc<IoControl>,
    /// `--relative` and `--files-from`: the directories and entries chosen up front.
    selection: Option<&'a scan::Selection>,
    /// Ids for the listings, taken as each goes out.
    next_dir: AtomicU32,
    /// Names already described in an F_IDMAP.
    ids: Mutex<idmap::Sender>,
    /// With `DATA_STREAMS`: one data stream per worker (`data_tx`), and their writers, which the
    /// last worker finishes before DATA_END so the receiver sees every stream end.
    data: Vec<FrameTx>,
    data_limit: Option<DataLaneLimit>,
    data_outs: Mutex<Vec<FrameOut<DataOut>>>,
}

impl Sending<'_> {
    /// Write out and close every data stream: what is queued goes first, then the end of each stream.
    fn finish_data(&self) -> io::Result<()> {
        let outs = std::mem::take(&mut *self.data_outs.lock().unwrap());
        for out in outs {
            out.finish()?;
        }
        Ok(())
    }
}

/// One directory for a walker to list and send (`K_WALK`).
struct WalkTask {
    parent_plus1: u32,
    pidx: u32,
    rel: Vec<u8>,
    path: PathBuf,
    /// Same-named directories from later sources, listed and merged with this one.
    also: Vec<PathBuf>,
    attrs: Attrs,
    flags: u8,
    /// Listed from the disk and its children walked, as without a selection: everything
    /// but a selection's own directories (`--journal`'s new trees are walked inside one).
    walking: bool,
    /// The root's entries, listed already; any other directory is listed by its walker.
    entries: Option<Vec<SourceEntry>>,
    /// The root's own filters, or a child's parent's.
    filters: Arc<crate::filter::FilterList>,
}


impl Sending<'_> {
    /// Change the work state, then wake one worker per task it added, or every worker
    /// once DATA_END is due and they can leave or the walk may go on.
    fn update_work(&self, change: impl FnOnce(&mut WorkState)) -> io::Result<()> {
        let (due, added, opened) = {
            let mut state = self.work.lock().unwrap();
            let queued = state.tasks.len();
            let was_open = state.walk_open();
            change(&mut state);
            let opened = !was_open && state.walk_open() && !state.walks.is_empty();
            (state.data_end_due(), state.tasks.len().saturating_sub(queued), opened)
        };
        if due || opened {
            self.work_changed.notify_all();
        } else {
            for _ in 0..added.min(crate::parallel::MAX_WORKERS) {
                self.work_changed.notify_one();
            }
        }
        Ok(())
    }

    /// Stop everything: workers and the walk leave, delta waits fail.
    fn abort(&self) {
        self.work.lock().unwrap().aborted = true;
        self.work_changed.notify_all();
        self.replies.lock().unwrap().clear();
    }

    fn push_walks(&self, mut tasks: Vec<WalkTask>) {
        let count = tasks.len();
        if count == 0 {
            return;
        }
        // The first child is walked first.
        tasks.reverse();
        {
            let mut state = self.work.lock().unwrap();
            state.walking += count;
            state.walks.extend(tasks);
        }
        for _ in 0..count.min(crate::parallel::MAX_WORKERS) {
            self.work_changed.notify_one();
        }
    }

    /// One walk task is over; after the last, LIST_END goes out (before DATA_END can).
    fn walked(&self) -> io::Result<()> {
        let last = {
            let mut state = self.work.lock().unwrap();
            state.walking -= 1;
            state.walking == 0
        };
        if last {
            crate::progress::stats().scan_done.store(true, Ordering::Relaxed);
            self.tx.send_bounded(frame_type::LIST_END, Vec::new())?;
            let dirs = self.next_dir.load(Ordering::Relaxed);
            self.update_work(|state| state.dirs = Some(dirs))?;
        }
        Ok(())
    }

    /// The first error ends the transfer with a fatal message to the receiver.
    fn fail(&self, error: &io::Error) {
        // A data stream (`--direct`'s TCP connections, a transport's pipes) breaks with a reset
        // or a broken pipe when the receiver stops; like the control stream's stopped writer, it
        // is held until the receiver has had its say (xcalibur plan.md, MONO-11).
        let peer_gone =
            matches!(error.kind(), io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted | io::ErrorKind::BrokenPipe);
        if stopped_writer(error) || peer_gone {
            self.held.lock().unwrap().get_or_insert_with(|| error.to_string());
        } else {
            let mut failed = self.failed.lock().unwrap();
            if !*failed {
                *failed = true;
                eprintln!("xs-rs: {error}");
                let message = xs_wire::Message { kind: msg_kind::FATAL, code: 2, text: error.to_string() };
                let _ = self.tx.send(frame_type::MSG, message.encode());
            }
        }
        self.abort();
        self.control.request_stop();
    }

    /// Whether the next frame may be compressed: always with `-z`, and automatically while
    /// the link is slower than compression.
    fn compressing(&self) -> bool {
        self.compress && (self.opts.compress || self.link.auto_worthwhile())
    }

    /// `-z` follows the peer's adaptive rule; compression we chose stays cheap.
    fn level(&self) -> i32 {
        let opts = self.opts;
        if opts.compress {
            self.link.level(opts.compress_level_explicit, opts.compress_level, opts.bwlimit)
        } else {
            self.link.automatic_level(opts.bwlimit)
        }
    }

    fn has_failed(&self) -> bool {
        *self.failed.lock().unwrap()
    }

    /// The connection ended with no word from the receiver: say what stopped this side.
    fn report_held(&self) {
        if let Some(text) = self.held.lock().unwrap().take() {
            eprintln!("xs-rs: {text}");
        }
    }
}

/// Give the client this side's lines: print them here when this is the client.
fn pass_on_notes(tx: &FrameTx, opts: &Options) -> io::Result<()> {
    for text in crate::output::take_sender_notes() {
        if opts.am_server {
            let message = xs_wire::Message { kind: protocol::msg_kind::OUT, code: 0, text };
            tx.send(frame_type::MSG, message.encode())?;
        } else {
            crate::output::sender_line(&text);
        }
    }
    Ok(())
}

/// `Sender::walk` for one directory: list it, send its DIR, and queue its children, which
/// can only go out after it.
fn walk_dir(s: &Sending, task: WalkTask) -> io::Result<()> {
    let (opts, features, selection) = (s.opts, s.features, s.selection);
    let WalkTask { parent_plus1, pidx, rel, path, also, attrs, mut flags, walking, entries, filters } = task;
    // A directory only partly listed (an implied parent of a selection, or one that could
    // not be read) must not have its other contents deleted.
    if let Some(selection) = selection.filter(|_| !walking) {
        if !selection.dirs.get(&rel).is_some_and(|dir| dir.complete) {
            flags |= protocol::DF_NODELETE;
        }
    }
    let (entries, filters) = match (entries, selection.filter(|_| !walking)) {
        (Some(entries), _) => (entries, filters),
        (None, Some(selection)) => (
            selection.dirs.get(&rel).map(|dir| dir.entries.clone()).unwrap_or_default(),
            Arc::new(crate::filter::FilterList::default()),
        ),
        (None, None) => {
            let own = Arc::new(filters.in_directory(&path, &rel, false));
            let mut entries = Vec::new();
            for dir in std::iter::once(&path).chain(&also) {
                match scan::scan_dir_filtered(dir, opts, &own, &rel) {
                    Ok(listed) => entries.extend(listed),
                    Err(error) => {
                        crate::errors::opendir_failed(dir, &error);
                        flags |= protocol::DF_NODELETE;
                    }
                }
            }
            let entries = if also.is_empty() { entries } else { scan::merge_sources(entries) };
            (entries, own)
        }
    };
    let rel = &rel[..];
    let path = path.as_path();
    let mut attrs = attrs;
    // --chmod, once per entry: a subdirectory's attrs come from its parent's listing.
    if parent_plus1 == 0 {
        attrs.mode = crate::perms::apply(&opts.chmod_rules, attrs.mode, T_DIR);
    }
    attrs.xattrs = xattr::source_xattrs(path, T_DIR, &filters, opts);
    attrs.acls = acls::source_acls(path, T_DIR, opts);
    let attrs = &attrs;
    let mut entries = entries;
    if opts.iconv.is_some() {
        // --iconv: what cannot be named on the wire is left out, and said.
        entries.retain(|entry| {
            let name = crate::charset::to_wire(opts, &entry.meta.name);
            let link = crate::charset::to_wire(opts, &entry.meta.link);
            let full = || scan::join_rel(rel, &entry.meta.name);
            if let Err(error) = &name {
                crate::charset::cannot("sender", "filename", &full(), error);
            } else if let Err(error) = &link {
                crate::charset::cannot("sender", "symlink data for", &full(), error);
            }
            name.is_ok() && link.is_ok()
        });
    }
    let mut entries: Vec<SourceEntry> = if !walking {
        entries
    } else {
        entries
            .into_iter()
            .filter(|entry| {
                let (path, is_dir) = (scan::join_rel(rel, &entry.meta.name), entry.meta.kind == T_DIR);
                // The root's entries came unfiltered; the rest were asked about as they were read.
                if parent_plus1 == 0 {
                    scan::listed(entry.filters.as_deref().unwrap_or(&filters), &path, is_dir, opts)
                } else {
                    !filters.excluded(&path, is_dir)
                }
            })
            .collect()
    };
    pass_on_notes(&s.tx, opts)?;
    for entry in &mut entries {
        entry.meta.attrs.xattrs = xattr::source_xattrs(&entry.path, entry.meta.kind, &filters, opts);
        entry.meta.attrs.acls = acls::source_acls(&entry.path, entry.meta.kind, opts);
    }
    // -x: a directory on another device is a mount point, sent (marked, and not descended
    // into) once, and left out twice. The root of a list of named sources has no device.
    if opts.one_fs > 0 && attrs.hdev != 0 {
        entries.retain_mut(|entry| {
            if entry.meta.kind != T_DIR || entry.meta.attrs.hdev == attrs.hdev {
                return true;
            }
            entry.meta.rdev = 1;
            opts.one_fs < 2
        });
    }
    if opts.checksum {
        let digest = ChecksumSuite::from_features(features).whole_file;
        for entry in entries.iter_mut().filter(|entry| entry.meta.kind == T_REG) {
            match scan::file_sum(&entry.path, digest) {
                Ok(sum) => entry.meta.sum = sum,
                Err(error) => crate::errors::report(
                    crate::errors::PARTIAL,
                    &format!(
                        "source checksum read failed on \"{}\": {}",
                        entry.path.display(),
                        crate::errors::describe(&error)
                    ),
                ),
            }
        }
    }
    if !opts.chmod_rules.is_empty() {
        for entry in entries.iter_mut() {
            entry.meta.attrs.mode = crate::perms::apply(&opts.chmod_rules, entry.meta.attrs.mode, entry.meta.kind);
        }
    }
    let child_specs: Vec<(usize, PathBuf, Vec<PathBuf>, Attrs)> = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| e.meta.kind == T_DIR && e.meta.rdev != 1)
        .map(|(index, e)| (index, e.path.clone(), e.also.clone(), e.meta.attrs.clone()))
        .collect();
    let mut body = Encoder::new();
    body.str(crate::charset::to_wire_or_same(opts, rel));
    protocol::put_dir_attrs(&mut body, attrs, features);
    if features & feature::DIR_OUTPUT != 0 {
        body.var(attrs.size.max(0) as u64);
        let mut source = path.as_os_str().as_bytes().to_vec();
        if rel.is_empty() && !source.ends_with(b"/.") {
            source.extend_from_slice(b"/.");
        }
        body.str(crate::charset::to_wire_or_same(opts, &source));
    }
    {
        // Decided and queued under one lock, so the names reach the wire before any DIR
        // that leaves them out because another walker described them.
        let mut ids = s.ids.lock().unwrap();
        if let Some(map) = ids.describe(opts, features, attrs, &entries) {
            s.tx.send_bounded(map.kind, map.payload)?;
        }
    }
    if features & feature::XATTRS != 0 {
        s.streams.put(&mut body, &attrs.xattrs, features, &s.tx)?;
    }
    if features & acls::NATIVE_ACL != 0 {
        acls::put_acls(&mut body, &attrs.acls, opts.numeric_ids);
    }
    if features & feature::DIR_CHILDREN != 0 {
        let count = if opts.recursive || selection.is_some() { child_specs.len() as u64 } else { 0 };
        body.var(count);
    }
    body.var(entries.len() as u64);
    if parent_plus1 == 0 && flags & protocol::DF_ATTRS != 0 {
        crate::progress::seen(T_DIR, 0);
    }
    for entry in &entries {
        crate::progress::seen_entry(&entry.meta);
        protocol::put_entry(&mut body, &entry.meta, entry.path.as_os_str().as_bytes(), opts, features);
        if features & feature::XATTRS != 0 {
            s.streams.put(&mut body, &entry.meta.attrs.xattrs, features, &s.tx)?;
        }
        if features & acls::NATIVE_ACL != 0 {
            acls::put_acls(&mut body, &entry.meta.attrs.acls, opts.numeric_ids);
        }
    }
    let id = s.next_dir.fetch_add(1, Ordering::Relaxed);
    let mut frame = Encoder::new();
    frame.var(id as u64).var(parent_plus1 as u64).var(pidx as u64);
    let flag_at = frame.bytes.len();
    frame.byte(flags);
    let level = s.level();
    // Automatic compression is our choice, not the peer's `-z`: a listing is usually a
    // kilobyte or two, where a zstd frame costs more CPU than it saves on the wire.
    // With `-z`, every listing is compressed as the C++ does.
    let compress = s.compressing() && (opts.compress || body.bytes.len() >= AUTO_LISTING_MIN);
    if protocol::pack_body(&mut frame, &body.bytes, compress, level) {
        frame.bytes[flag_at] |= protocol::DF_ZSTD;
        s.link.set_last_level(level);
        if !opts.compress_level_explicit {
            s.link.count(level, body.bytes.len() as u64);
        }
    }
    // Known before it is sent: its NEED may come back at once.
    let listing_charge = s.prune_budget.as_ref().map(|budget| {
        let heap = entries.iter().map(|entry| {
            entry.path.capacity() + entry.meta.name.capacity() + entry.meta.link.capacity()
                + entry.meta.output_source.capacity() + attrs_bytes(&entry.meta.attrs)
                + entry.also.capacity() * std::mem::size_of::<std::path::PathBuf>()
                + entry.also.iter().map(|path| path.capacity()).sum::<usize>()
        }).sum::<usize>();
        budget.reserve(std::mem::size_of::<SentDir>() + rel.len() + entries.capacity() * std::mem::size_of::<SourceEntry>() + heap)
    }).transpose()?;
    let sent = Arc::new(SentDir { dest_entries: entries, rel: rel.to_vec(), reading: AtomicUsize::new(0), _listing_charge: listing_charge });
    s.work.lock().unwrap().listed += sent.dest_entries.len();
    {
        let mut dirs = s.dirs.lock().unwrap();
        if dirs.len() <= id as usize {
            dirs.resize_with(id as usize + 1, || None);
        }
        dirs[id as usize] = Some(sent.clone());
    }
    s.tx.send_bounded(frame_type::DIR, frame.bytes)?;
    if opts.recursive || selection.is_some() {
        let children = child_specs
            .into_iter()
            .map(|(index, child_path, child_also, child_attrs)| {
                let rel = scan::join_rel(rel, &sent.dest_entries[index].meta.name);
                // A new tree inside a journal's selection starts walking here, with the
                // filters of the directory it is in.
                let starts = if walking { None } else { selection.and_then(|selection| selection.walk.get(&rel)) };
                let given = sent.dest_entries[index].filters.as_ref();
                WalkTask {
                    parent_plus1: id + 1,
                    pidx: index as u32,
                    rel,
                    path: child_path,
                    also: child_also,
                    attrs: child_attrs,
                    flags: protocol::DF_ATTRS,
                    walking: walking || starts.is_some(),
                    entries: None,
                    filters: starts.or(given).unwrap_or(&filters).clone(),
                }
            })
            .collect();
        s.push_walks(children);
    }
    Ok(())
}

/// A DATA payload's flags byte and XXH3-64, reserved at the front of each block so an
/// uncompressed block goes out as it is (`begin_block`, remote.cpp).
const DATA_HEADER: usize = 9;

fn record(e: Encoder, block: &mut Vec<u8>) {
    if block.is_empty() {
        block.resize(DATA_HEADER, 0);
    }
    block.extend_from_slice(&e.bytes);
}

/// Encode a record straight into the DATA block, after its reserved header.
fn encode_into(block: &mut Vec<u8>, write: impl FnOnce(&mut Encoder) -> io::Result<()>) -> io::Result<()> {
    if block.is_empty() {
        block.resize(DATA_HEADER, 0);
    }
    let mut e = Encoder { bytes: std::mem::take(block) };
    let result = write(&mut e);
    *block = e.bytes;
    result
}

thread_local! {
    /// The sending worker this thread runs, which picks its data stream.
    static WORKER: Cell<usize> = const { Cell::new(0) };
    /// Rotate adaptive DATA blocks even when only one worker is sending a file.
    static NEXT_DATA_LANE: Cell<usize> = const { Cell::new(0) };
    /// An xattr value went out on the control stream since this thread's last DATA block.
    static XATTR_SENT: Cell<bool> = const { Cell::new(false) };
}

/// Where a DATA block goes: the worker's own data stream when the transport has them, except a
/// block whose records use an xattr value stream, which follows that stream on the control stream.
/// The receiver needs no order between data streams: a file is asked for (NEED) only after its
/// listing arrived, and its blocks may be applied in any order.
fn data_tx<'s>(s: &'s Sending) -> &'s FrameTx {
    let xattr = XATTR_SENT.with(|sent| sent.replace(false));
    if s.data.is_empty() || xattr {
        &s.tx
    } else if let Some(limit) = &s.data_limit {
        let count = limit.available(s.data.len());
        let index = NEXT_DATA_LANE.with(|next| {
            let index = next.get();
            next.set(index.wrapping_add(1));
            index % count
        });
        &s.data[index]
    } else {
        &s.data[WORKER.with(Cell::get) % s.data.len()]
    }
}

fn flush_data(s: &Sending, block: &mut Vec<u8>, compress: bool) -> io::Result<()> {
    if block.len() <= DATA_HEADER {
        return Ok(());
    }
    let opts = s.opts;
    let records = &block[DATA_HEADER..];
    let digest = ffi::checksum64(ChecksumSuite::from_features(s.features).frame, records, 0);
    let level = s.level();
    if compress && s.compressing() {
        // Compressed into a reused scratch buffer, then copied out at its own size: a queued
        // frame that kept the scratch buffer would hold 1 MiB for a few hundred KiB of data.
        let started = std::time::Instant::now();
        let mut scratch = Encoder { bytes: crate::buffers::take(DATA_HEADER + 10 + records.len() + (records.len() >> 7) + 1024) };
        scratch.byte(1).raw(&digest.to_le_bytes()).var(records.len() as u64);
        let header = scratch.bytes.len();
        if protocol::compress_body_into(records, level, &mut scratch.bytes) {
            let payload = Encoder { bytes: scratch.bytes.as_slice().to_vec() };
            crate::buffers::give(scratch.bytes);
            // What this machine's workers manage at this level, for choosing the next level.
            let size = (payload.bytes.len() - header) as u64;
            s.link.record_compression(level, records.len() as u64, size, started.elapsed().as_nanos() as u64);
            s.link.set_last_level(level);
            if !opts.compress_level_explicit {
                s.link.count(level, records.len() as u64);
            }
            block.clear();
            return data_tx(s).send_bounded(frame_type::DATA, payload.bytes);
        }
        crate::buffers::give(scratch.bytes);
    }
    block[0] = 0;
    block[1..DATA_HEADER].copy_from_slice(&digest.to_le_bytes());
    // A full block goes as it is and the worker takes a fresh one; a small one (an idle
    // worker's flush) goes as a copy, and the worker keeps its buffer.
    let payload = if block.len() >= protocol::BLOCK_TARGET / 4 {
        std::mem::replace(block, crate::buffers::take(protocol::BLOCK_TARGET + BLOCK_SLACK))
    } else {
        let copy = block.clone();
        block.clear();
        copy
    };
    data_tx(s).send_bounded(frame_type::DATA, payload)
}

/// The attributes, xattrs and ACLs that close a WHOLE, END or DELTA_END record.
fn put_record_attrs(s: &Sending, e: &mut Encoder, attrs: &Attrs) -> io::Result<()> {
    protocol::put_file_attrs(e, attrs, s.features);
    if s.features & feature::XATTRS != 0 {
        s.streams.put(e, &attrs.xattrs, s.features, &s.tx)?;
    }
    if s.features & acls::NATIVE_ACL != 0 {
        acls::put_acls(e, &attrs.acls, s.opts.numeric_ids);
    }
    Ok(())
}

fn fail_record(id: u32, idx: u32) -> Encoder {
    let mut e = Encoder::new();
    e.var(id as u64).var(idx as u64).byte(rec::FAIL);
    e
}

/// One CHUNK record: the file's identity, its resume prefix (`Some` even when empty), and a
/// slice of its bytes.
fn chunk_record(e: &mut Encoder, id: u32, idx: u32, prefix: Option<i64>, offset: u64, planned: u64, bytes: &[u8]) {
    chunk_head(e, id, idx, prefix, offset, planned);
    e.str(bytes);
    crate::progress::sent(bytes.len() as u64);
}

/// A CHUNK record up to its bytes, which follow as a string.
fn chunk_head(e: &mut Encoder, id: u32, idx: u32, prefix: Option<i64>, offset: u64, planned: u64) {
    e.var(id as u64).var(idx as u64).byte(rec::CHUNK);
    e.var(0);
    if let Some(prefix) = prefix {
        e.var(prefix.max(0) as u64);
    }
    e.var(offset).var(planned);
}

/// Append up to `want` bytes of `file` to `bytes`, without clearing the room first. Fewer are
/// appended only at the file's end, or before an error.
fn read_append(file: &mut std::fs::File, bytes: &mut Vec<u8>, want: usize) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    bytes.reserve(want);
    let mut missing = want;
    while missing > 0 {
        let room = &mut bytes.spare_capacity_mut()[..missing];
        // SAFETY: the descriptor is open, and `room` is `missing` writable bytes.
        let read = unsafe { libc::read(file.as_raw_fd(), room.as_mut_ptr().cast(), missing) };
        match read {
            0 => break,
            1.. => {
                // SAFETY: read filled that many bytes past the old length, within the capacity.
                unsafe { bytes.set_len(bytes.len() + read as usize) };
                missing -= read as usize;
            }
            _ => {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            }
        }
    }
    Ok(())
}

/// Read a small file whose listing said `size` bytes. One read that asks for a byte more and
/// gets exactly `size` has seen the end; a file that changed is read to wherever it ends now, or
/// to where it is no small file any more (more than `SMALL_MAX` bytes then).
fn read_whole(file: &mut std::fs::File, size: usize, contents: &mut Vec<u8>) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    contents.reserve(size + 1);
    let room = contents.spare_capacity_mut();
    // SAFETY: the descriptor is open, and `room` has at least `size + 1` writable bytes.
    let read = unsafe { libc::read(file.as_raw_fd(), room.as_mut_ptr().cast(), size + 1) };
    if read > 0 {
        // SAFETY: read filled that many bytes past the old length, within the capacity.
        unsafe { contents.set_len(contents.len() + read as usize) };
    }
    if read == size as isize {
        return Ok(());
    }
    // An error is met again here, and reported.
    let room = (protocol::SMALL_MAX + 1).saturating_sub(contents.len() as u64);
    file.take(room).read_to_end(contents).map(|_| ())
}

/// Ask the receiver for a file's delta signature and wait for it; only this worker waits.
fn request_signature(s: &Sending, id: u32, idx: u32) -> io::Result<Option<DeltaSignature>> {
    let (reply, wait) = mpsc::channel();
    s.replies.lock().unwrap().insert((id, idx), reply);
    let mut request = Encoder::new();
    request.var(id as u64).var(idx as u64);
    s.tx.send_bounded(frame_type::DELTA_REQUEST, request.bytes)?;
    wait.recv().map_err(|_| io::Error::new(io::ErrorKind::UnexpectedEof, "receiver closed before its delta signature"))
}

#[allow(clippy::too_many_arguments)]
fn send_large(
    s: &Sending,
    id: u32,
    idx: u32,
    entry: &SourceEntry,
    compress: bool,
    block: &mut Vec<u8>,
    ranges: bool,
    offered: Option<&ResumePrefix>,
    eligible: bool,
) -> io::Result<()> {
    let (opts, resume) = (s.opts, s.resume);
    let planned = entry.meta.size.max(0) as u64;
    let mut prefix = if resume {
        let digest = ChecksumSuite::from_features(s.features).resume_prefix;
        offered
            .filter(|p| p.size <= planned as i64)
            // --append takes the receiver's prefix as it is; --append-verify and --partial
            // check it, and a prefix that differs is sent again.
            .and_then(|p| if opts.append == 1 { Some(*p) } else { crate::resume::source_prefix(&entry.path, p, digest) })
            .unwrap_or_default()
    } else {
        ResumePrefix::default()
    };
    if s.delta && eligible && prefix.is_empty() && planned > DELTA_THRESHOLD as u64 {
        flush_data(s, block, compress)?;
        if let Some(signature) = request_signature(s, id, idx)? {
            return send_delta(s, id, idx, entry, compress, block, &signature, planned);
        }
    }
    if ranges && prefix.is_empty() && planned >= crate::parallel::RANGE_MIN {
        if let Err(error) = crate::scan::open_source(&entry.path) {
            crate::errors::open_failed(&entry.path, &error, s.opts.delete_after);
            record(fail_record(id, idx), block);
            return flush_data(s, block, compress);
        }
        let jobs = crate::parallel::effective_jobs(opts.jobs);
        let complete = crate::parallel::read_ranges(
            &entry.path,
            planned,
            jobs,
            crate::parallel::RANGE_SPAN,
            |offset, bytes| {
                encode_into(block, |e| {
                    chunk_record(e, id, idx, resume.then_some(prefix.size), offset, planned, &bytes);
                    Ok(())
                })?;
                crate::buffers::give(bytes);
                if block.len() >= protocol::BLOCK_TARGET {
                    flush_data(s, block, compress)?;
                }
                Ok(())
            },
        )?;
        if !complete {
            crate::errors::report(
                crate::errors::PARTIAL,
                &format!("read errors mapping \"{}\": the file shrank or could not be read", entry.path.display()),
            );
        }
        flush_data(s, block, compress)?;
        let mut e = Encoder::new();
        e.var(id as u64).var(idx as u64).byte(rec::END);
        e.var(0);
        if resume {
            e.var(prefix.size.max(0) as u64);
        }
        e.var(planned).byte(if complete { 0 } else { 2 });
        put_record_attrs(s, &mut e, &entry.meta.attrs)?;
        record(e, block);
        return flush_data(s, block, compress);
    }
    let mut file = match crate::scan::open_source(&entry.path) {
        Ok(file) => file,
        Err(error) => {
            // The receiver is told, so it does not wait for the file.
            crate::errors::open_failed(&entry.path, &error, s.opts.delete_after);
            record(fail_record(id, idx), block);
            return flush_data(s, block, compress);
        }
    };
    let mut offset = prefix.size.max(0) as u64;
    if offset > 0 && file.seek(SeekFrom::Start(offset)).is_err() {
        prefix = ResumePrefix::default();
        offset = 0;
    }
    let mut failed = false;
    while offset < planned && !failed {
        // Read into the block itself: a whole target's worth, or what is left of a block that
        // already holds records, in steps that keep the file's offsets aligned.
        let room = (protocol::BLOCK_TARGET + BLOCK_SLACK).saturating_sub(block.len() + CHUNK_HEAD_MAX);
        let room = if room >= protocol::BLOCK_TARGET { protocol::BLOCK_TARGET } else { room & !(CHUNK_STEP - 1) };
        let want = (planned - offset).min(room as u64) as usize;
        if want == 0 || (want < CHUNK_STEP && (want as u64) < planned - offset) {
            flush_data(s, block, compress)?;
            continue;
        }
        if block.capacity() < protocol::BLOCK_TARGET + BLOCK_SLACK {
            let held = std::mem::replace(block, crate::buffers::take(protocol::BLOCK_TARGET + BLOCK_SLACK));
            block.extend_from_slice(&held);
        }
        let start = block.len();
        encode_into(block, |e| {
            chunk_head(e, id, idx, resume.then_some(prefix.size), offset, planned);
            e.var(want as u64);
            Ok(())
        })?;
        let body = block.len();
        if let Err(error) = read_append(&mut file, block, want) {
            crate::errors::read_failed(&entry.path, &error, s.opts.delete_after);
            failed = true;
        }
        let got = block.len() - body;
        if got < want {
            // The file shrank or could not be read: say again how much there is.
            failed = true;
            let bytes = block.split_off(body);
            block.truncate(start);
            if got == 0 {
                break;
            }
            encode_into(block, |e| {
                chunk_head(e, id, idx, resume.then_some(prefix.size), offset, planned);
                e.str(&bytes);
                Ok(())
            })?;
        }
        crate::progress::sent(got as u64);
        offset += got as u64;
        if block.len() >= protocol::BLOCK_TARGET {
            flush_data(s, block, compress)?;
        }
    }
    let mut e = Encoder::new();
    e.var(id as u64).var(idx as u64).byte(rec::END);
    e.var(0);
    if resume {
        e.var(prefix.size.max(0) as u64);
    }
    let complete = !failed && offset == planned;
    e.var(offset).byte(if complete { 0 } else { 2 });
    put_record_attrs(s, &mut e, &entry.meta.attrs)?;
    // Not flushed: the next file's records share the block, or the idle worker sends it.
    record(e, block);
    Ok(())
}

/// `Sender::read_one`'s delta branch: one LITERAL or COPY record per emitted op,
/// then DELTA_END with the source digest.
#[allow(clippy::too_many_arguments)]
fn send_delta(
    s: &Sending,
    id: u32,
    idx: u32,
    entry: &SourceEntry,
    compress: bool,
    block: &mut Vec<u8>,
    signature: &DeltaSignature,
    planned: u64,
) -> io::Result<()> {
    let checksums = ChecksumSuite::from_features(s.features).delta;
    let mut blocks = 0u64;
    let matched = match crate::scan::open_source(&entry.path) {
        Ok(file) => crate::delta::match_file(&file, planned as i64, signature, checksums, s.opts.delta_seed, |offset, first, count, literal| {
            let mut e = Encoder::new();
            e.var(id as u64).var(idx as u64).byte(if count != 0 { rec::COPY } else { rec::LITERAL });
            e.var(0).var(offset.max(0) as u64).var(planned);
            if count != 0 {
                e.var(first as u64).var(count as u64);
                blocks += u64::from(count);
                crate::progress::sent(signature.length(first, count).max(0) as u64);
            } else {
                e.str(literal);
                crate::progress::sent(literal.len() as u64);
            }
            record(e, block);
            if block.len() >= protocol::BLOCK_TARGET {
                flush_data(s, block, compress)?;
            }
            Ok(())
        }),
        Err(error) => Err(error),
    };
    if let Ok(result) = &matched {
        let reused = (result.processed - result.literal_bytes).max(0) as u64;
        crate::progress::stats().matched_bytes.fetch_add(reused, Ordering::Relaxed);
        crate::progress::stats().matched_blocks.fetch_add(blocks, Ordering::Relaxed);
    }
    let (processed, status, sum) = match matched {
        Ok(result) if result.ok => (result.processed, 0u8, result.sum),
        Ok(result) => (result.processed, 2u8, result.sum),
        Err(error) => {
            crate::errors::open_failed(&entry.path, &error, s.opts.delete_after);
            (0, 2u8, [0u64; 2])
        }
    };
    flush_data(s, block, compress)?;
    let mut e = Encoder::new();
    e.var(id as u64).var(idx as u64).byte(rec::DELTA_END);
    e.var(0).var(processed.max(0) as u64).byte(status);
    put_record_attrs(s, &mut e, &entry.meta.attrs)?;
    checksums.digest.put(&mut e, sum);
    record(e, block);
    flush_data(s, block, compress)
}

/// Read one task's files into DATA frames of about `BLOCK_TARGET`.
fn send_task(s: &Sending, task: &ReadTask, block: &mut Vec<u8>, contents: &mut Vec<u8>) -> io::Result<()> {
    let (opts, features, id) = (s.opts, s.features, task.id);
    let mut block_skip = false;
    for (position, &idx) in task.indices.iter().enumerate() {
        let entry = &task.dir.dest_entries[idx as usize];
        if entry.meta.kind != T_REG {
            continue;
        }
        // A skipped suffix gets a block of its own, as `RawFileBlock` isolates it.
        let skip = s.compress && s.suffixes.matches(&entry.meta.name);
        if skip || skip != block_skip {
            flush_data(s, block, s.compress && !block_skip)?;
        }
        block_skip = skip;
        if entry.meta.size <= protocol::SMALL_MAX as i64 {
            // Read into the worker's reused buffer, then once into the block (`read_one`).
            contents.clear();
            match crate::scan::open_source(&entry.path).and_then(|mut file| read_whole(&mut file, entry.meta.size as usize, contents)) {
                Ok(_) if contents.len() as u64 > protocol::SMALL_MAX => {
                    // It has grown since it was listed, too large for one record: sent as large
                    // files are, as long as it is now.
                    let mut grown = entry.clone();
                    grown.meta.size = std::fs::metadata(&entry.path).map_or(contents.len() as u64, |now| now.len()) as i64;
                    send_large(s, id, idx, &grown, s.compress && !skip, block, false, None, false)?;
                    crate::progress::stats().done_files.fetch_add(1, Ordering::Relaxed);
                }
                Ok(_) => {
                    encode_into(block, |e| {
                        e.var(id as u64).var(idx as u64).byte(rec::WHOLE);
                        protocol::put_file_attrs(e, &entry.meta.attrs, features);
                        if features & feature::XATTRS != 0 {
                            s.streams.put(e, &entry.meta.attrs.xattrs, features, &s.tx)?;
                        }
                        if features & acls::NATIVE_ACL != 0 {
                            acls::put_acls(e, &entry.meta.attrs.acls, opts.numeric_ids);
                        }
                        e.str(&contents[..]);
                        Ok(())
                    })?;
                    crate::progress::sent(contents.len() as u64);
                    crate::progress::stats().done_files.fetch_add(1, Ordering::Relaxed);
                    crate::progress::small_file_done();
                    if block.len() >= DATA_BATCH {
                        flush_data(s, block, s.compress && !block_skip)?;
                    }
                }
                Err(error) => {
                    crate::errors::open_failed(&entry.path, &error, s.opts.delete_after);
                    record(fail_record(id, idx), block)
                }
            }
        } else {
            let _row = crate::progress::sending(&scan::join_rel(&task.dir.rel, &entry.meta.name), entry.meta.size);
            send_large(
                s,
                id,
                idx,
                entry,
                s.compress && !skip,
                block,
                task.ranges,
                task.prefixes.get(&idx),
                task.eligible[position],
            )?;
            crate::progress::stats().done_files.fetch_add(1, Ordering::Relaxed);
        }
        if skip {
            flush_data(s, block, false)?;
        }
    }
    // The block stays with the worker: a NEED often asks for one file, and flushing
    // every task would send a tiny DATA frame per directory. It is flushed when it
    // reaches its batch limit or when the worker has no more reads.
    Ok(())
}

enum SendJob {
    Walk(WalkTask),
    Read(ReadTask),
}

/// A sending worker, as the C++ pool's: walks directories and reads what NEEDs ask for until
/// DATA_END is out or the transfer stops. Half prefer walking (`scan_workers`), but reads come
/// first for everyone once 64 are queued (`q1_soft_limit`).
fn send_worker(s: &Sending, prefers_walk: bool, worker: usize) {
    WORKER.with(|cell| cell.set(worker));
    NEXT_DATA_LANE.with(|cell| cell.set(worker));
    let mut block = Vec::new();
    let mut contents = Vec::new();
    loop {
        let mut idle = false;
        let job = {
            let mut state = s.work.lock().unwrap();
            loop {
                if state.aborted {
                    return;
                }
                let walk_first = prefers_walk && state.tasks.len() < 64;
                let walk = |state: &mut WorkState| if state.walk_open() { state.walks.pop() } else { None };
                let job = if walk_first {
                    walk(&mut state).map(SendJob::Walk).or_else(|| state.tasks.pop_front().map(SendJob::Read))
                } else {
                    state.tasks.pop_front().map(SendJob::Read).or_else(|| walk(&mut state).map(SendJob::Walk))
                };
                if let Some(job) = job {
                    if matches!(job, SendJob::Read(_)) {
                        state.active += 1;
                    }
                    break Some(job);
                }
                if state.ended {
                    break None;
                }
                // As the C++ pool's `on_idle`: a worker with a partial DATA block and
                // nothing to do puts it on the wire instead of letting the receiver wait.
                if !block.is_empty() {
                    idle = true;
                    break None;
                }
                state = s.work_changed.wait(state).unwrap();
            }
        };
        if idle {
            if let Err(error) = flush_data(s, &mut block, s.compress) {
                s.fail(&error);
                return;
            }
            continue;
        }
        let Some(job) = job else {
            // No more reads: put this worker's partial block on the wire before the
            // last worker sends DATA_END, so DATA never follows the end marker.
            if let Err(error) = flush_data(s, &mut block, s.compress) {
                s.fail(&error);
                return;
            }
            let last = {
                let mut state = s.work.lock().unwrap();
                state.flushed += 1;
                state.flushed == state.workers
            };
            if last {
                // The worst per-file error, which the receiver returns in DONE.
                let mut end = Encoder::new();
                let code = crate::errors::code() as u64;
                let soft =
                    code != 0 && s.opts.soft_errors && s.features & feature::OPTIONS != 0 && !crate::errors::listing_unsure();
                end.var(code | if soft { xs_wire::consts::option_tag::SOFT_ERROR } else { 0 });
                if let Err(error) = s.finish_data().and_then(|()| s.tx.send_bounded(frame_type::DATA_END, end.bytes)) {
                    s.fail(&error);
                }
            }
            return;
        };
        let result = match job {
            SendJob::Walk(task) => walk_dir(s, task).and_then(|()| s.walked()),
            SendJob::Read(task) => {
                let result = send_task(s, &task, &mut block, &mut contents);
                // The listing's last task finishes it, and dropping the task frees it.
                let finished =
                    if task.dir.reading.fetch_sub(1, Ordering::Relaxed) == 1 { task.dir.dest_entries.len() } else { 0 };
                drop(task);
                result.and_then(|()| {
                    s.update_work(|state| {
                        state.active -= 1;
                        state.listed -= finished;
                    })
                })
            }
        };
        if let Err(error) = result {
            s.fail(&error);
            return;
        }
    }
}

/// Decode one NEED and queue its reads.
fn queue_need(s: &Sending, payload: &[u8]) -> io::Result<()> {
    let mut d = Decoder::new(payload);
    let id = u32::try_from(d.var().map_err(decode_err)?).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad NEED id"))?;
    let pruned = if s.features & feature::PRUNE_EMPTY != 0 { d.var().map_err(decode_err)? } else { 0 };
    let count = usize::try_from(d.var().map_err(decode_err)?)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad NEED count"))?;
    let dir = s
        .dirs
        .lock()
        .unwrap()
        .get_mut(id as usize)
        .and_then(Option::take)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "protocol error: bad NEED directory"))?;
    if pruned != 0 {
        let dirs = dir.dest_entries.iter().filter(|entry| entry.meta.kind == T_DIR).count();
        if pruned > dirs as u64 {
            return bad("protocol error: bad pruned directory count");
        }
        crate::progress::stats().dirs_seen.fetch_sub(pruned, Ordering::Relaxed);
    }
    let mut indices = Vec::with_capacity(count.min(dir.dest_entries.len()));
    let mut eligible = Vec::with_capacity(indices.capacity());
    let mut prefixes = HashMap::new();
    let mut previous = 0u32;
    for i in 0..count {
        let difference =
            u32::try_from(d.var().map_err(decode_err)?).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad NEED index"))?;
        if i > 0 && difference == 0 {
            return bad("protocol error: bad NEED index");
        }
        previous = previous.checked_add(difference).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "bad NEED index"))?;
        let entry = dir
            .dest_entries
            .get(previous as usize)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "protocol error: bad NEED index"))?;
        let prefix = if s.resume { ResumePrefix::get(&mut d).map_err(decode_err)? } else { ResumePrefix::default() };
        let candidate = if s.delta {
            let value = d.byte().map_err(decode_err)?;
            if value > 1 {
                return bad("protocol error: bad delta candidate");
            }
            value != 0
        } else {
            false
        };
        if prefix.size > entry.meta.size {
            return bad("protocol error: bad resume prefix");
        }
        if candidate && entry.meta.kind != T_REG {
            return bad("protocol error: bad delta candidate");
        }
        if entry.meta.kind == T_REG {
            crate::progress::planned(entry.meta.size.saturating_sub(prefix.size).max(0) as u64);
        }
        if !prefix.is_empty() {
            prefixes.insert(previous, prefix);
        }
        indices.push(previous);
        eligible.push(candidate);
    }
    if !d.is_empty() {
        return bad("protocol error: trailing NEED payload");
    }
    if s.features & feature::REMOVE_SOURCE != 0 {
        s.removable.lock().unwrap().insert(id, dir.clone());
    }
    // `parallel_file_ranges`: split only when an explicit -jN asked for it and
    // the NEED does not already offer several large files as parallel work.
    let large = indices
        .iter()
        .filter(|&&idx| {
            let entry = &dir.dest_entries[idx as usize];
            entry.meta.kind == T_REG && entry.meta.size >= crate::parallel::RANGE_MIN as i64
        })
        .count();
    let ranges = crate::parallel::explicit_ranges(s.opts.jobs) && large <= 1;
    let mut tasks = Vec::new();
    let (mut start, mut bytes) = (0usize, 0i64);
    for i in 0..indices.len() {
        bytes += dir.dest_entries[indices[i] as usize].meta.size.max(0);
        if i + 1 - start >= 64 || bytes >= 8 << 20 || i + 1 == indices.len() {
            let task_prefixes =
                indices[start..=i].iter().filter_map(|idx| prefixes.get(idx).map(|prefix| (*idx, *prefix))).collect();
            tasks.push(ReadTask {
                id,
                dir: dir.clone(),
                indices: indices[start..=i].to_vec(),
                eligible: eligible[start..=i].to_vec(),
                prefixes: task_prefixes,
                ranges,
            });
            (start, bytes) = (i + 1, 0);
        }
    }
    // A NEED that asks for nothing finishes its listing now.
    dir.reading.store(tasks.len(), Ordering::Relaxed);
    let finished = if tasks.is_empty() { dir.dest_entries.len() } else { 0 };
    drop(dir);
    s.update_work(|state| {
        state.tasks.extend(tasks);
        state.needs += 1;
        state.listed -= finished;
    })
}

/// Sender: wait for the receiver's F_DEST, then walk and send listings on one thread while
/// `-j` workers read what each NEED asks for and this thread reads the receiver's frames.
/// DATA_END follows the last read; the receiver's DONE ends it.
#[allow(clippy::too_many_arguments)]
pub fn run_sender<R: Read, W: Write + Send + 'static>(
    input: &mut R,
    output: W,
    opts: &Options,
    features: u64,
    sources: &[OsString],
    control: Arc<IoControl>,
    local_output: Option<&mut Output>,
    data_out: DataOutputs,
) -> io::Result<i32> {
    crate::context::with(|ctx| ctx.open_noatime.store(opts.open_noatime, std::sync::atomic::Ordering::Relaxed));
    let link = Arc::new(CompressionLink::new());
    let output = FrameOut::new(output, Some(link.clone()), control.clone());
    output.route_diagnostics();
    // Data streams have independent writer activity and one shared rate limit.
    // Keep-alives belong to the control stream.
    let queue_bytes = if data_out.limit.is_some() {
        ADAPTIVE_QUEUE_BYTES
    } else {
        (DATA_QUEUES / data_out.writers.len().max(1)).max(DATA_QUEUE_MIN)
    };
    let data_outs: Vec<FrameOut<DataOut>> = if features & (feature::DATA_STREAMS | feature::DIRECT_TCP) != 0 {
        data_out.writers.into_iter().map(|file| {
            FrameOut::with_budget(file, Some(link.clone()), Arc::new(control.data_lane()), queue_bytes)
        }).collect()
    } else {
        Vec::new()
    };
    let keepalive = features & feature::IO_CONTROL != 0;
    let mut mark: Option<Vec<u8>> = None;
    let destination = loop {
        let Some(frame) = protocol::read_checked(input, keepalive, features)? else {
            return Ok(12);
        };
        match frame.kind {
            frame_type::DEST => break frame.payload,
            frame_type::JOURNAL if features & feature::JOURNAL != 0 && frame.payload.len() <= crate::journal::MARK_MAX => {
                mark = Some(frame.payload);
            }
            frame_type::MSG => {
                if let Some(code) = msg_code(&frame)? {
                    return Ok(code);
                }
            }
            frame_type::IDMAP => {}
            _ => return bad(format!("protocol error: unexpected frame {} before F_DEST", frame.kind)),
        }
    };
    let guarded = crate::source_guard::SourceGuard::from_payload(&destination, sources)?.map(|guard| {
        let mut options = opts.clone();
        options.source_guard = Some(guard);
        options
    });
    let opts = guarded.as_ref().unwrap_or(opts);
    let (sources, skipped) = scan::skip_directories(sources, opts);
    for text in skipped {
        // Said here on a local copy or a push; a server's goes to the client to say.
        if local_output.is_some() {
            crate::output::info(&text);
        } else {
            let message = xs_wire::Message { kind: protocol::msg_kind::OUT, code: 0, text };
            output.tx().send(frame_type::MSG, message.encode())?;
        }
    }
    let sources = &sources[..];
    // Only the client's own run asks for a journal (`--journal`, on a local copy or a push).
    let journal = if opts.journal && local_output.is_some() {
        crate::journal::Run::start(opts, features, sources, mark.as_deref())
    } else {
        None
    };
    let root = if opts.relative || opts.files_from_set {
        let names = if opts.files_from_set { Some(opts.file_names.as_slice()) } else { None };
        scan::build_selection(sources, names, opts, &opts.filters)?
    } else if let Some(changes) = journal.as_ref().and_then(|run| run.changes()).filter(|_| !opts.prune_empty) {
        scan::build_partial(std::path::Path::new(&sources[0]), &changes.complete, &changes.walk, opts, &opts.filters)?
    } else if let Some(batch) = opts.watch_changes.as_ref().filter(|_| local_output.is_some() && !opts.prune_empty) {
        scan::build_partial(std::path::Path::new(&sources[0]), &batch.complete, &batch.walk, opts, &opts.filters)?
    } else {
        scan::build_root(sources, opts)?
    };
    if let Some(begin) = journal.as_ref().and_then(|run| run.begin()) {
        output.tx().send(frame_type::JOURNAL_BEGIN, begin.to_vec())?;
    }
    let root_filters = if root.selection.is_some() {
        crate::filter::FilterList::default()
    } else {
        opts.filters.in_directory(&root.base, b"", false)
    };
    let attrs = root.attrs.clone().unwrap_or_default();
    // Named sources (no trailing slash) do not own the rest of the destination.
    let mut flags = if root.attrs.is_some() { protocol::DF_ATTRS } else { protocol::DF_NODELETE };
    if root.single {
        flags |= protocol::DF_SINGLE;
    }
    let prune_empty = features & feature::PRUNE_EMPTY != 0;
    let s = Sending {
        tx: output.tx(),
        opts,
        features,
        compress: opts.compress || (opts.auto_compress && features & feature::ZSTD != 0),
        link: &link,
        suffixes: crate::compression::suffixes(&opts.skip_compress),
        resume: (opts.partial || opts.append != 0) && features & feature::RESUME != 0,
        delta: features & feature::DELTA != 0,
        streams: SharedStreams(Mutex::new(xattr::Streams::new())),
        dirs: Mutex::new(Vec::new()),
        prune_budget: prune_empty.then(Arc::default),
        work: Mutex::new(WorkState { prune_empty, ..WorkState::default() }),
        work_changed: Condvar::new(),
        replies: Mutex::new(HashMap::new()),
        failed: Mutex::new(false),
        held: Mutex::new(None),
        control,
        selection: root.selection.as_ref(),
        next_dir: AtomicU32::new(0),
        ids: Mutex::new(idmap::Sender::default()),
        data: data_outs.iter().map(FrameOut::tx).collect(),
        data_limit: data_out.limit,
        data_outs: Mutex::new(data_outs),
        removable: Mutex::new(HashMap::new()),
    };
    let jobs = crate::parallel::sender_jobs(opts.jobs);
    s.work.lock().unwrap().workers = jobs;
    link.set_workers(jobs);
    s.push_walks(vec![WalkTask {
        parent_plus1: 0,
        pidx: 0,
        rel: Vec::new(),
        path: root.base.clone(),
        also: Vec::new(),
        attrs,
        flags,
        walking: root.selection.is_none(),
        entries: Some(root.entries),
        filters: Arc::new(root_filters),
    }]);
    let code = std::thread::scope(|scope| {
        let s = &s;
        for worker in 0..jobs {
            // Half of them, at least one, prefer walking (`scan_workers`).
            let prefers_walk = worker < (jobs / 2).max(1);
            crate::context::spawn_scoped(scope, move || send_worker(s, prefers_walk, worker));
        }
        let code = read_replies(s, input, keepalive, local_output);
        // Whatever ended it, the walk and the workers stop now; frames already queued still go out.
        s.abort();
        s.tx.close();
        for data in &s.data {
            data.close();
        }
        code
    });
    let finished = output.finish();
    // A receiver that stopped the transfer has said why and gone; the pipe it broke on its
    // way out is not news.
    if !matches!(code, Ok(code) if code != 0) {
        finished?;
    }
    if let Some(journal) = journal {
        journal.finish(*code.as_ref().unwrap_or(&12));
    }
    code
}

/// `--remove-source-files`: remove the sources of entries the receiver has in place. Only
/// entries of this side's own listings, never a directory, and, as rsync's, not a file that
/// changed since it was listed.
fn remove_sources(s: &Sending, payload: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let mut d = Decoder::new(payload);
    let count = d.var().map_err(decode_err)?;
    let listings = s.removable.lock().unwrap();
    for _ in 0..count {
        let (id, index) = (d.var().map_err(decode_err)?, d.var().map_err(decode_err)?);
        let entry = u32::try_from(id)
            .ok()
            .and_then(|id| listings.get(&id))
            .and_then(|dir| dir.dest_entries.get(usize::try_from(index).ok()?))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "protocol error: bad REMOVE entry"))?;
        let meta = &entry.meta;
        if meta.kind == T_DIR {
            return bad("protocol error: REMOVE names a directory");
        }
        let name = scan::join_rel(&listings[&(id as u32)].rel, &meta.name);
        let shown = String::from_utf8_lossy(&crate::output::escape_name(&name, s.opts.raw_names)).into_owned();
        // -L sent what the name leads to, by which it is known; the name itself goes.
        let looked = if s.opts.copy_links { std::fs::metadata(&entry.path) } else { std::fs::symlink_metadata(&entry.path) };
        let now = match looked {
            Ok(now) => now,
            Err(error) => {
                if error.kind() == io::ErrorKind::NotFound {
                    crate::output::from_sender(format!("sender file already removed: {shown}"));
                }
                continue;
            }
        };
        let unchanged = crate::scan::kind_of(&now) == meta.kind
            && (meta.kind != T_REG
                || (now.len() == u64::try_from(meta.size).unwrap_or(u64::MAX)
                    && now.mtime() == meta.attrs.mtime
                    && now.mtime_nsec() == i64::from(meta.attrs.mtime_ns)));
        if !unchanged {
            let text = format!("ERROR: Skipping sender remove for changed file: {}", entry.path.display());
            crate::errors::report_soft(crate::errors::PARTIAL, &text);
            continue;
        }
        let removed = std::fs::remove_file(&entry.path);
        if removed.is_ok() && s.opts.info.shows(crate::rsync_options::Topic::Remove, 1) {
            crate::output::from_sender(format!("{}{shown}", crate::output::REMOVED));
        }
        if let Err(error) = removed {
            if error.kind() != io::ErrorKind::NotFound {
                crate::errors::report_soft(
                    crate::errors::PARTIAL,
                    &format!("sender failed to remove {}: {}", entry.path.display(), crate::errors::describe(&error)),
                );
            }
        }
    }
    if !d.is_empty() {
        return bad("protocol error: trailing REMOVE payload");
    }
    pass_on_notes(&s.tx, s.opts)
}

/// The sender's reading side: NEEDs become read tasks, delta signatures go to the worker
/// waiting for them, and the receiver's DONE (or failure) ends the transfer.
fn read_replies<R: Read>(s: &Sending, input: &mut R, keepalive: bool, mut local_output: Option<&mut Output>) -> io::Result<i32> {
    let features = s.features;
    loop {
        let frame = match protocol::read_checked(input, keepalive, features) {
            Ok(Some(frame)) => frame,
            Ok(None) if s.has_failed() => return Ok(2),
            Ok(None) => {
                s.report_held();
                return Ok(12);
            }
            // A worker's failure has been sent already; this read only stopped for it.
            Err(_) if s.has_failed() => return Ok(2),
            Err(error) => return Err(error),
        };
        let action: io::Result<Option<i32>> = match frame.kind {
            frame_type::OUTPUT => {
                if features & feature::OUTPUT == 0 {
                    bad("file output without negotiated support")
                } else {
                    OutputEvent::decode(&frame.payload, features).map_err(decode_err).map(|event| {
                        if let Some(local) = local_output.as_deref_mut() {
                            local.push(crate::charset::event_from_wire(s.opts, event));
                        }
                        None
                    })
                }
            }
            frame_type::PROGRESS => ProgressAck::decode(&frame.payload, features)
                .map(|ack| {
                    super::record_totals(ack.bytes, ack.files);
                    None
                })
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "protocol error: malformed progress acknowledgment")),
            frame_type::NEED => queue_need(s, &frame.payload).map(|()| None),
            frame_type::DELTA_SIGNATURE => crate::delta::decode_signature(&frame.payload, features).and_then(|(id, idx, signature)| {
                match s.replies.lock().unwrap().remove(&(id, idx)) {
                    Some(reply) => {
                        let _ = reply.send(signature);
                        Ok(None)
                    }
                    None => bad("protocol error: unsolicited delta reply"),
                }
            }),
            frame_type::DONE => {
                // code, then files, directories, links and specials created, then deleted.
                let mut d = Decoder::new(&frame.payload);
                d.var().map_err(decode_err).map(|code| {
                    let counts: Vec<u64> = (0..5).map_while(|_| d.var().ok()).collect();
                    if let Some(&deleted) = counts.get(4) {
                        super::record_deleted(deleted);
                    }
                    if counts.len() >= 4 {
                        crate::progress::created(counts[0], counts[1], counts[2], counts[3]);
                    }
                    // A receiver that does not echo DATA_END's code (the C++ xs) leaves
                    // this side's own read errors to report.
                    Some(match i32::try_from(code).unwrap_or(0) {
                        0 => crate::errors::code(),
                        code => code,
                    })
                })
            }
            frame_type::MSG => msg_code(&frame),
            frame_type::IDMAP => Ok(None),
            frame_type::REMOVE if features & feature::REMOVE_SOURCE != 0 => remove_sources(s, &frame.payload).map(|()| None),
            other => bad(format!("protocol error: unexpected frame {other} from receiver")),
        };
        match action {
            Ok(Some(code)) => return Ok(if s.has_failed() { 2 } else { code }),
            Ok(None) => {}
            Err(error) => {
                s.fail(&error);
                return Ok(2);
            }
        }
    }
}

#[cfg(test)]
mod read_tests {
    use super::*;

    #[test]
    fn a_small_file_is_read_to_its_end_whatever_the_listing_said() {
        let mut file = tempfile::tempfile().unwrap();
        let text: Vec<u8> = (0..50_000u32).map(|n| n as u8).collect();
        file.write_all(&text).unwrap();
        for listed in [0, 1, text.len() - 1, text.len(), text.len() + 1, text.len() * 2] {
            file.rewind().unwrap();
            let mut contents = Vec::new();
            read_whole(&mut file, listed, &mut contents).unwrap();
            assert!(contents == text, "listed as {listed} bytes");
        }
    }

    #[test]
    fn a_block_gets_what_the_file_still_has() {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"abcdef").unwrap();
        file.rewind().unwrap();
        let mut block = b"head".to_vec();
        read_append(&mut file, &mut block, 4).unwrap();
        read_append(&mut file, &mut block, 4).unwrap();
        assert_eq!(block, b"headabcdef");
    }
}
